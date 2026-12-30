//! 语音路由：语音配置读写、GPT-SoVITS 服务启停与试听、模型下载/导入、
//! 以及桌宠气泡朗读。

use super::*;

/// `POST /api/pet/voice/speak` — 桌宠气泡「念出来」（Slice H1a）。
///
/// 走 `pet_voice::speak_json` 这个唯一入口（合成 + 播放都在后台线程，立即返回）。
/// 总开关关着时不当作错误：回 `{ ok: false, skipped: true, error: "语音朗读已关闭" }`，
/// 让调用方安静跳过，不在控制台弹红字。
pub(super) fn voice_speak(root: &Path, body: &[u8]) -> Response {
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let text = payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return Response::ok(json!({ "ok": false, "error": "没有要朗读的文本" }));
    }
    if !pet_voice::load(root).enabled {
        return Response::ok(json!({ "ok": false, "skipped": true, "error": "语音朗读已关闭" }));
    }
    let raw = pet_voice::speak_json(root, &text);
    Response::ok(
        serde_json::from_str::<Value>(&raw)
            .unwrap_or_else(|_| json!({ "ok": false, "error": "语音服务没有返回有效结果" })),
    )
}

/// `POST /api/pet/voice/stop` — 立刻闭麦（块 ⑤）。
///
/// 掐掉当前正在播放的桌宠语音（rodio 播放句柄 `stop()` + 外部语音子进程 kill），
/// 并推进播放代际号，让还在合成的那一句在出声前自愿放弃。幂等、非阻塞：没在播时
/// 就是一次空操作，调用方（被打断的桌宠 / 新一轮发言）不必先问状态。
pub(super) fn voice_stop() -> Response {
    pet_voice::stop_speaking();
    Response::ok(json!({ "ok": true }))
}

/// `POST /api/pet/voice/service` — start / stop / preview for the GPT-SoVITS
/// speech service. ZipVoice / Edge 没有常驻服务，试听直接合成。
///
/// 控制台把语音页的字段一并送上来（`endpoint` / `refAudio` / `refText` / …）：
/// 先落到 `config/pet/voice.json`（`pet_voice` 的唯一配置源），再用它拉起 / 试听。
pub(super) fn voice_service(root: &Path, body: &[u8]) -> Response {
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "status".to_string());
    let patch = voice_config_patch(&payload);
    if patch.as_object().map(|map| !map.is_empty()).unwrap_or(false) {
        let _ = pet_voice::set_json(root, &patch.to_string());
    }
    let parse = |raw: String| serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    let status = parse(pet_voice::status_json(root));
    match action.as_str() {
        "start" | "preview" => {
            // ZipVoice-Distill 是按需无头 CLI、Edge 走系统语音：两者都没有常驻服务，
            // 试听不该被「先拉起 gsv_server」这一步挡死。
            let engine = status
                .get("engine")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let headless = engine == pet_voice::ENGINE_ZIPVOICE || engine == "edge-tts";
            let started = if headless {
                json!({ "ok": true, "already": true })
            } else {
                parse(pet_voice::start_service_json(root))
            };
            let ok = started.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let already = started.get("already").and_then(Value::as_bool).unwrap_or(false);
            let queued = started.get("queued").and_then(Value::as_bool).unwrap_or(false);
            let message = if !ok {
                "语音服务启动失败，请检查 GPT-SoVITS 运行包与端口配置"
            } else if action == "preview" {
                "正在试听语音"
            } else if already {
                "语音服务已在运行"
            } else {
                "正在启动语音服务"
            };
            let mut response = json!({
                "ok": ok,
                "running": ok && (already || queued),
                "message": message,
                "error": started.get("error").cloned().unwrap_or(Value::Null),
                "status": status,
            });
            if ok && action == "preview" {
                // Slice S4a：试听走 `speak_preview_json`（绕过 `enabled` 总开关），
                // 并把真实失败原因透给用户 —— 旧实现固定回「正在试听语音」，
                // 把「参考音频未导入 / 语音包未就绪 / 服务未连通」全盖掉了。
                let spoke = parse(pet_voice::speak_preview_json(root, "你好，我是你的桌宠。"));
                if spoke.get("ok") == Some(&Value::Bool(false)) {
                    response["ok"] = json!(false);
                    response["message"] = spoke["error"].clone();
                }
                response["speak"] = spoke;
            }
            Response::ok(response)
        }
        "stop" => {
            let stopped = parse(pet_voice::stop_service_json());
            let ok = stopped.get("ok").and_then(Value::as_bool).unwrap_or(false);
            Response::ok(json!({
                "ok": ok,
                "running": false,
                "message": if ok { "已停止语音服务" } else { "语音服务未能停止" },
                "status": status,
            }))
        }
        // `status` (and anything unknown) degrades to a read-only report.
        _ => {
            let running = status
                .get("serverReady")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let message = match status.get("reason").and_then(Value::as_str).unwrap_or("") {
                "ready" => "GPT-SoVITS 已就绪",
                "model_missing" => "缺少语音运行包，请先下载 GPT-SoVITS",
                "gsv_server_unreachable" => "语音服务未连通，可点「启动」重试",
                "no_reference" | "reference_missing" | "no_reference_text" => {
                    "请先导入参考音色与对应文本"
                }
                _ => "",
            };
            Response::ok(json!({
                "ok": true,
                "running": running,
                "message": message,
                "status": status,
            }))
        }
    }
}

/// 控制台语音页字段 → `pet_voice` 配置键（单一来源：`config/pet/voice.json`）。
pub(super) fn voice_config_patch(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return json!({});
    };
    let mut patch = Map::new();
    let copy = |patch: &mut Map<String, Value>, targets: &[&str], key: &str| {
        if let Some(found) = targets.iter().find_map(|name| obj.get(*name)) {
            if !found.is_null() {
                patch.insert(key.to_string(), found.clone());
            }
        }
    };
    copy(&mut patch, &["enabled"], "enabled");
    copy(&mut patch, &["engine"], "engine");
    copy(&mut patch, &["endpoint", "serverUrl"], "serverUrl");
    copy(&mut patch, &["refAudio", "referenceAudio"], "referenceAudio");
    copy(&mut patch, &["refText", "referenceText"], "referenceText");
    copy(&mut patch, &["steps", "sampleSteps"], "sampleSteps");
    copy(&mut patch, &["language", "textLang"], "textLang");
    copy(&mut patch, &["device"], "device");
    copy(&mut patch, &["autostart", "autoStart"], "autoStart");
    copy(&mut patch, &["rate", "speed"], "speed");
    copy(&mut patch, &["volume"], "volume");
    Value::Object(patch)
}

pub(super) fn voice_status(root: &Path) -> Value {
    serde_json::from_str::<Value>(&pet_voice::status_json(root)).unwrap_or(Value::Null)
}

pub(super) fn voice_get(root: &Path) -> Response {
    let state = load_state(root);
    Response::ok(json!({
        "ok": true,
        "voice": state["voice"].clone(),
        "status": voice_status(root),
    }))
}

/// 保存语音页设置：写 `pet_voice` 唯一配置源，同时同步旧 `pet-state.json` 的 voice 段。
pub(super) fn voice_post(root: &Path, body: &[u8]) -> Response {
    let patch = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let mapped = voice_config_patch(&patch);
    let saved = if mapped.as_object().map(|map| !map.is_empty()).unwrap_or(false) {
        let parsed: Value = serde_json::from_str(&pet_voice::set_json(root, &mapped.to_string()))
            .unwrap_or(Value::Null);
        if parsed.get("ok") == Some(&Value::Bool(false)) {
            return Response::ok(json!({ "ok": false, "error": parsed["error"] }));
        }
        true
    } else {
        false
    };
    let legacy = patch_state_section(root, "voice", body);
    if legacy.status != "200 OK" {
        return legacy;
    }
    Response::ok(json!({
        "ok": true,
        "saved": saved,
        "status": voice_status(root),
    }))
}

/// ZipVoice-Distill (INT8) 语音包（sherpa-onnx releases，约 104 MB，自带 `lexicon.txt`，纯 CPU · 0 显存）。
pub(super) const ZIPVOICE_ARCHIVE_NAME: &str = "sherpa-onnx-zipvoice-distill-int8-zh-en-emilia.tar.bz2";
pub(super) const ZIPVOICE_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/sherpa-onnx-zipvoice-distill-int8-zh-en-emilia.tar.bz2";
pub(super) const ZIPVOICE_URL_MIRROR: &str = "https://gh-proxy.com/https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/sherpa-onnx-zipvoice-distill-int8-zh-en-emilia.tar.bz2";
/// 声码器 `vocos_24khz.onnx`（模型包里若没带就单独补一份）。
pub(super) const ZIPVOICE_VOCODER_ARCHIVE_NAME: &str = "vocos_24khz.onnx";
pub(super) const ZIPVOICE_VOCODER_URL: &str =
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/vocoder-models/vocos_24khz.onnx";
pub(super) const ZIPVOICE_VOCODER_URL_MIRROR: &str =
    "https://gh-proxy.com/https://github.com/k2-fsa/sherpa-onnx/releases/download/vocoder-models/vocos_24khz.onnx";
/// ZipVoice 无头 CLI 的 Windows 运行库（`sherpa-onnx-offline-tts.exe` + `onnxruntime.dll`，
/// 约 20 MB）。模型包里**没有** exe —— 缺它就得单独下这一包。
pub(super) const ZIPVOICE_RUNTIME_ARCHIVE_NAME: &str =
    "sherpa-onnx-v1.13.8-win-x64-shared-MD-Release.tar.bz2";
pub(super) const ZIPVOICE_RUNTIME_URL: &str =
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-win-x64-shared-MD-Release.tar.bz2";
pub(super) const ZIPVOICE_RUNTIME_URL_MIRROR: &str =
    "https://gh-proxy.com/https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-win-x64-shared-MD-Release.tar.bz2";
/// ZipVoice 模型包缺哪一块（encoder / decoder / tokens / vocoder）+ 是否缺运行库。
///
/// 两者是两个独立发布物：已经下过模型的用户只需要补运行库（反之亦然）。
pub(super) fn zipvoice_download(
    root: &Path,
    target_dir: &Path,
    mirror: &str,
) -> Response {
    let assets = pet_voice::detect_zipvoice_assets(target_dir);
    let need_runtime = assets.exe.is_none();
    let need_model =
        assets.encoder.is_none() || assets.decoder.is_none() || assets.tokens.is_none();
    let need_vocoder = assets.vocoder.is_none();
    if !need_runtime && !need_model && !need_vocoder {
        return Response::ok(json!({
            "ok": false,
            "error": "ZipVoice 模型与 sherpa-onnx 运行库都已就绪，无需下载",
        }));
    }
    let model_url = if mirror == "hf-mirror" {
        ZIPVOICE_URL_MIRROR
    } else {
        ZIPVOICE_URL
    };
    let runtime_url = if mirror == "hf-mirror" {
        ZIPVOICE_RUNTIME_URL_MIRROR
    } else {
        ZIPVOICE_RUNTIME_URL
    };
    let vocoder_url = if mirror == "hf-mirror" {
        ZIPVOICE_VOCODER_URL_MIRROR
    } else {
        ZIPVOICE_VOCODER_URL
    };
    let mut jobs: Vec<(&str, &str, &str)> = Vec::new();
    if need_runtime {
        jobs.push(("runtime", runtime_url, ZIPVOICE_RUNTIME_ARCHIVE_NAME));
    }
    if need_model {
        jobs.push(("model", model_url, ZIPVOICE_ARCHIVE_NAME));
    }
    if need_vocoder {
        jobs.push(("vocoder", vocoder_url, ZIPVOICE_VOCODER_ARCHIVE_NAME));
    }
    let dir_str = target_dir.to_string_lossy().to_string();
    let mut started: Vec<(String, String)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for (kind, url, name) in &jobs {
        match lunac_core::download_hub::start_download(
            root,
            url,
            Some(name),
            Some(&dir_str),
            "pet",
        ) {
            Ok(id) => started.push(((*kind).to_string(), id)),
            Err(err) => errors.push(format!("{name}：{err}")),
        }
    }
    if started.is_empty() {
        return Response::ok(json!({ "ok": false, "error": errors.join("；") }));
    }
    // 主任务：模型包优先（两个都入队时它排在后但更重要），没有模型包就用运行库的 id。
    let primary = started
        .iter()
        .find(|(kind, _)| kind == "model")
        .or_else(|| started.first())
        .map(|(_, id)| id.clone())
        .unwrap_or_default();
    let primary_url = if need_model {
        model_url
    } else if need_runtime {
        runtime_url
    } else {
        vocoder_url
    };
    Response::ok(json!({
        "ok": true,
        "id": primary,
        "ids": started.iter().map(|(_, id)| id.clone()).collect::<Vec<_>>(),
        "url": primary_url,
        "saveDir": dir_str,
        "modelQueued": need_model,
        "runtimeQueued": need_runtime,
        "vocoderQueued": need_vocoder,
    }))
}

/// `POST /api/pet/voice/download` — 8 线程并发下载语音运行包，直接进入统一下载中心
/// （支持镜像源 + 系统代理）。`engine` 决定下哪一个：ZipVoice-Distill (INT8) 或
/// GPT-SoVITS (GSV.CPP) 一体包；`url` 覆盖一切（自定义地址）。
pub(super) fn voice_download(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let mirror = payload
        .get("mirror")
        .and_then(Value::as_str)
        .unwrap_or("hf")
        .trim();
    let custom_url = payload
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cfg = pet_voice::load(root);
    let engine = payload
        .get("engine")
        .and_then(Value::as_str)
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| cfg.engine.to_ascii_lowercase());
    let is_zipvoice = matches!(
        engine.as_str(),
        pet_voice::ENGINE_ZIPVOICE | "zipvoice-distill" | "zipvoice_distill"
    );
    // ZipVoice 没有自定义地址时走「缺什么补什么」：模型包和运行库可以分两次下。
    if is_zipvoice && custom_url.is_none() {
        let target_dir = pet_voice::zipvoice_dir(root, &cfg);
        return zipvoice_download(root, &target_dir, mirror);
    }
    let (url, filename, target_dir) = if is_zipvoice {
        let url = if let Some(u) = custom_url {
            u.to_string()
        } else if mirror == "hf-mirror" {
            ZIPVOICE_URL_MIRROR.to_string()
        } else {
            ZIPVOICE_URL.to_string()
        };
        (
            url,
            ZIPVOICE_ARCHIVE_NAME.to_string(),
            pet_voice::zipvoice_dir(root, &cfg),
        )
    } else {
        let url = if let Some(u) = custom_url {
            u.to_string()
        } else if mirror == "hf-mirror" {
            "https://hf-mirror.com/KakaruHayate/GSV.CPP/resolve/main/windows/GSV.CPP-win64-0.1.0.zip"
                .to_string()
        } else {
            "https://huggingface.co/KakaruHayate/GSV.CPP/resolve/main/windows/GSV.CPP-win64-0.1.0.zip"
                .to_string()
        };
        (
            url,
            "GSV.CPP-win64-0.1.0.zip".to_string(),
            root.join("extensions").join("market").join("pet").join("gsv"),
        )
    };
    let dir_str = target_dir.to_string_lossy().to_string();
    match lunac_core::download_hub::start_download(
        root,
        &url,
        Some(&filename),
        Some(&dir_str),
        "pet",
    ) {
        Ok(id) => Response::ok(json!({
            "ok": true,
            "id": id,
            "url": url,
            "saveDir": dir_str,
        })),
        Err(err) => Response::ok(json!({ "ok": false, "error": err })),
    }
}

/// `POST /api/pet/voice/download/pause` — 暂停桌宠语音引擎下载（保持连接可续传）。
pub(super) fn voice_download_pause() -> Response {
    let count = lunac_core::download_hub::pause_download();
    Response::ok(json!({ "ok": true, "paused": count }))
}

/// `POST /api/pet/voice/download/resume` — 继续已暂停的桌宠语音引擎下载。
pub(super) fn voice_download_resume() -> Response {
    let count = lunac_core::download_hub::resume_download();
    Response::ok(json!({ "ok": true, "resumed": count }))
}

/// `POST /api/pet/voice/import-zip` — 后台流式解压本地语音包到当前引擎的资产目录
/// （gsv 或 zipvoice）。
///
/// 入参可用 `zipPath` 或 `archivePath` 指定包；两者都没有时自动选用目标目录下
/// 扫描到的完整包（与 `/api/pet/status` 的 `archivePath` 同一套判定）。
pub(super) fn voice_import_zip(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let requested = ["zipPath", "archivePath"]
        .iter()
        .find_map(|key| payload.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cfg = pet_voice::load(root);
    // ZipVoice 的资产在 `extensions/market/pet/zipvoice`，gsv 在 `.../gsv`：
    // 解压目标与「自动选包」都得跟着当前引擎走。
    let is_zipvoice = cfg.engine == pet_voice::ENGINE_ZIPVOICE;
    let target_dir = if is_zipvoice {
        pet_voice::zipvoice_dir(root, &cfg)
    } else {
        root.join("extensions").join("market").join("pet").join("gsv")
    };
    let zip_path = match requested {
        Some(path) => PathBuf::from(path),
        None => {
            let found = if is_zipvoice {
                pet_voice::find_zipvoice_archive(&target_dir)
            } else {
                pet_voice::find_archive(&target_dir)
            };
            match found {
                Some(archive) => archive.path,
                None => {
                    return Response::ok(
                        json!({ "ok": false, "error": "请先选择本地压缩包（.zip）" }),
                    )
                }
            }
        }
    };
    if !zip_path.is_file() {
        return Response::ok(json!({ "ok": false, "error": "所选压缩包文件不存在" }));
    }
    if let Err(err) = std::fs::create_dir_all(&target_dir) {
        return Response::ok(json!({ "ok": false, "error": format!("创建目标目录失败：{err}") }));
    }
    match pet_voice::start_extract(&zip_path, &target_dir) {
        Ok(()) => Response::ok(json!({
            "ok": true,
            "started": true,
            "saveDir": target_dir.to_string_lossy(),
            "archivePath": zip_path.to_string_lossy(),
            "status": voice_status(root),
        })),
        Err(err) => Response::ok(json!({ "ok": false, "error": err })),
    }
}

// ── Track A：`GET /api/pet/events` 桌宠事件流（SSE）──────────────────
//
// 为什么不能直接走 `dispatch`：HTTP 层（`main.rs`）的响应是「整块缓冲 + 写完即关
// 连接」，拿不到 `TcpStream`。所以长连接在 `handle_connection` 里就被接管（照
// `/ws/events` 那条分支的写法），交给 `serve_events`；`dispatch` 里的
// `("GET", "events")` 只做兜底（返回一帧，客户端自己重连）—— 两条路径共用同一
// 套帧格式与订阅者，客户端（`chat-bridge-a.js`）无需区分。

/// SSE 响应头：长连接、无 `Content-Length`、不缓存。
const SSE_HEAD: &str = "HTTP/1.1 200 OK\r\n\
     Content-Type: text/event-stream\r\n\
     Cache-Control: no-cache\r\n\
     Connection: close\r\n\
     Access-Control-Allow-Origin: *\r\n\
     Access-Control-Allow-Headers: Authorization, Content-Type\r\n\
     \r\n";

/// 空闲心跳间隔：15 秒一条注释帧（: keep-alive）。
const SSE_KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(15);

/// `GET /api/pet/events` 长连接：把 `send_page_message` 广播的页面消息
/// （`tts-start` / `tts-done` / `mouth` …）逐条以 `data: <json>\n\n` 推给客户端。
///
/// 鉴权已由连接层（Bearer 头）完成。客户端断开后写入会失败（或心跳后检测到），
/// 函数退出时 `Receiver` 被 drop；下一次广播就把这条订阅清出表。
pub fn serve_events(mut stream: std::net::TcpStream) -> std::io::Result<()> {
    use std::io::Write as _;
    stream.write_all(SSE_HEAD.as_bytes())?;
    stream.flush()?;
    let rx = lunac_core::pet::subscribe_page_messages();
    loop {
        match rx.recv_timeout(SSE_KEEPALIVE) {
            Ok(text) => {
                stream.write_all(format!("data: {text}\n\n").as_bytes())?;
                stream.flush()?;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                stream.write_all(b": keep-alive\n\n")?;
                stream.flush()?;
            }
            // 服务端自己 drop 了发送端（不可能）—— 安静收尾。
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    stream.shutdown(std::net::Shutdown::Both).ok();
    Ok(())
}

/// `GET /api/pet/events` 的缓冲兜底：订阅后等待第一条事件（或 15 秒心跳）并返回
/// 一帧 SSE 文本。主路径（`serve_events`）不可用时客户端仍能拿到事件。
pub(super) fn events_frame() -> Response {
    let rx = lunac_core::pet::subscribe_page_messages();
    let body = match rx.recv_timeout(SSE_KEEPALIVE) {
        Ok(text) => format!("data: {text}\n\n"),
        Err(_) => ": keep-alive\n\n".to_string(),
    };
    Response::bytes("200 OK", "text/event-stream", body.into_bytes())
}

