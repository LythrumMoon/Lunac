use super::control::{
    begin_speak, register_player, spawn_child, superseded, unregister_player, wait_child, PREEMPTED,
};
use super::*;

/// 局部更新（只改 patch 里出现的键，其余保留）。返回 `{ok, error, status}`。
///
/// **必须保持非阻塞**（P2）：这个函数由 UI 线程直接调用。`status_json` 里有
/// `server_reachable`（一次 TCP 探测，最多等 300 ms × 每个解析出的地址）。
/// 配置一保存、面板一开就探一次，服务没起时就是每次 300 ms 的卡顿。
/// 这里改成「探测结果带缓存、过期就后台刷新」：
///   · 缓存新鲜（[`PROBE_TTL`] 内）⇒ 直接用，零阻塞；
///   · 缓存过期 ⇒ **本次**用旧值、后台线程去探（不阻塞调用方）；
///   · 从没探过 ⇒ 同样先用「未连通」这个保守值，后台立刻探一次。
/// 这样「保存配置」永远是毫秒级的，按钮状态最多晚一个 TTL 才更新。
pub fn set_json(root: &Path, patch: &str) -> String {
    let mut current = load(root);
    let value: serde_json::Value = match serde_json::from_str(patch) {
        Ok(value) => value,
        Err(e) => {
            return serde_json::json!({ "ok": false, "error": format!("语音配置不是合法 JSON：{e}") })
                .to_string()
        }
    };
    if let Some(object) = value.as_object() {
        if let Some(enabled) = object.get("enabled").and_then(|v| v.as_bool()) {
            current.enabled = enabled;
        }
        if let Some(text) = object.get("engine").and_then(|v| v.as_str()) {
            current.engine = text.to_string();
        }
        if let Some(text) = object.get("serverUrl").and_then(|v| v.as_str()) {
            current.server_url = text.to_string();
        }
        if let Some(steps) = object.get("sampleSteps").and_then(|v| v.as_i64()) {
            current.sample_steps = steps as i32;
        }
        if let Some(text) = object.get("textLang").and_then(|v| v.as_str()) {
            current.text_lang = text.to_string();
        }
        if let Some(text) = object.get("referenceAudio").and_then(|v| v.as_str()) {
            current.reference_audio = text.to_string();
        }
        if let Some(text) = object.get("referenceText").and_then(|v| v.as_str()) {
            current.reference_text = text.to_string();
        }
        if let Some(text) = object.get("modelDir").and_then(|v| v.as_str()) {
            current.model_dir = text.to_string();
        }
        if let Some(text) = object.get("device").and_then(|v| v.as_str()) {
            current.device = text.to_string();
        }
        if let Some(on) = object.get("autoStart").and_then(|v| v.as_bool()) {
            current.auto_start = on;
        }
        if let Some(text) = object.get("githubUrl").and_then(|v| v.as_str()) {
            current.github_url = text.to_string();
        }
        if let Some(text) = object.get("hfUrl").and_then(|v| v.as_str()) {
            current.hf_url = text.to_string();
        }
        if let Some(steps) = object.get("numSteps").and_then(|v| v.as_i64()) {
            current.num_steps = steps as i32;
        }
        if let Some(threads) = object.get("numThreads").and_then(|v| v.as_i64()) {
            current.num_threads = threads as i32;
        }
        if let Some(speed) = object.get("speed").and_then(|v| v.as_f64()) {
            current.speed = speed as f32;
        }
        if let Some(volume) = object.get("volume").and_then(|v| v.as_f64()) {
            current.volume = volume as f32;
        }
    }
    // 归一化（夹区间 / 去空白）在落盘前做一次，读回来的状态就是生效值。
    let normalized = parse(&serde_json::to_string(&current).unwrap_or_default());
    if let Err(reason) = save(root, &normalized) {
        return serde_json::json!({ "ok": false, "error": reason }).to_string();
    }
    let status: serde_json::Value =
        serde_json::from_str(&status_json(root)).unwrap_or_else(|_| serde_json::json!({}));
    serde_json::json!({ "ok": true, "error": "", "status": status }).to_string()
}

/// 「选择参考音频」：复用宿主已有的音频文件选择器（单选，取第一条）。
pub fn pick_audio_json() -> String {
    let path = crate::convert::pick_inputs("audio")
        .into_iter()
        .next()
        .unwrap_or_default();
    serde_json::json!({
        "ok": !path.is_empty(),
        "canceled": path.is_empty(),
        "path": path,
    })
    .to_string()
}

/// 朗读一段文本（GPT-SoVITS / gsv.cpp HTTP）。
///
/// **立即返回**：合成 + 播放整段丢到后台线程（单条可能要几百毫秒到几秒）。
/// 参数不完整 / 服务未连通时返回可读错误，供「试听」按钮当场提示。
pub fn speak_json(root: &Path, text: &str) -> String {
    speak_impl(root, text, false)
}

/// 试听专用（Slice S4a）：**绕过 `config.enabled` 总开关**。
///
/// 面板里的「试听」必须在「语音朗读」还关着的时候也能出声 —— 否则用户没法先听效果
/// 再决定要不要打开总开关，而那正是试听按钮的唯一用途。
pub fn speak_preview_json(root: &Path, text: &str) -> String {
    speak_impl(root, text, true)
}

/// 前端打字机用的轻量时长估算（Slice H1b）：按字符数与语速折算，
/// 夹在 `800..=30000` 毫秒 —— 合成还在排队时就能先把唇形节奏告诉你。
pub(super) fn estimated_duration_ms(text: &str, speed: f32) -> u64 {
    let raw = (text.chars().count() as f32 * 220.0) / speed.max(0.5);
    (raw as u64).clamp(800, 30_000)
}

pub(super) fn speak_impl(root: &Path, text: &str, force_enabled: bool) -> String {
    // 块 ⑤：新一轮朗读先顶掉旧播放（新语音顶掉旧语音），并领走本轮代际 token ——
    // 合成完成后、真正出声前再比对一次，被抢占就直接放弃播放。
    let token = begin_speak();
    let config = load(root);
    let text = text.trim();
    if !config.enabled && !force_enabled {
        return serde_json::json!({ "ok": false, "error": "语音朗读已关闭" }).to_string();
    }
    if text.is_empty() {
        return serde_json::json!({ "ok": false, "error": "没有要朗读的文本" }).to_string();
    }
    // 排队即返回的 `durationMs`：前端拿它立刻对齐打字机语速（真实时长后面只记日志）。
    let duration_ms = estimated_duration_ms(text, config.speed);
    if config.engine == "edge-tts" {
        let spoken = text.to_string();
        let rate = ((config.speed - 1.0) * 6.0).round().clamp(-6.0, 6.0) as i32;
        let volume = (config.volume * 100.0).round().clamp(0.0, 100.0) as i32;
        std::thread::spawn(move || {
            if superseded(token) {
                return;
            }
            let safe = spoken.replace('\'', "''");
            let script = format!(
                "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Rate = {rate}; $s.Volume = {volume}; $s.Speak('{safe}'); $s.Dispose()"
            );
            // 子进程登记进全局槽：`/api/pet/voice/stop` 与新语音都能当场把它掐掉。
            let mut command = Command::new("powershell");
            command
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let status = match spawn_child(&mut command) {
                Ok(slot) => wait_child(&slot),
                Err(e) => Err(format!("无法调用系统语音：{e}")),
            };
            // 被抢占（代际已变）是正常流程（新一句顶掉旧一句），静默收手、不当故障报错。
            if superseded(token) {
                crate::log::info("[pet-tts] 系统语音朗读被新语音抢占，已中止".to_string());
                return;
            }
            match status {
                Ok(s) if s.success() => crate::pet::tts_done(true, ""),
                Ok(s) => crate::pet::tts_done(false, &format!("Edge/系统语音退出码 {}", s)),
                Err(e) => crate::pet::tts_done(false, &e),
            };
        });
        return serde_json::json!({
            "ok": true,
            "queued": true,
            "engine": "edge-tts",
            "durationMs": duration_ms,
        })
        .to_string();
    }
    if config.engine == ENGINE_ZIPVOICE {
        if config.reference_audio.is_empty() || !Path::new(&config.reference_audio).is_file() {
            return serde_json::json!({ "ok": false, "error": "参考音频未导入或文件不存在" })
                .to_string();
        }
        if config.reference_text.is_empty() {
            return serde_json::json!({ "ok": false, "error": "请填写参考音频对应的文本" })
                .to_string();
        }
        let zv_dir = zipvoice_dir(root, &config);
        let assets = detect_zipvoice_assets(&zv_dir);
        if !assets.is_ready() {
            return serde_json::json!({
                "ok": false,
                "error": format!(
                    "ZipVoice 语音包未就绪：{}（点「一键下载」获取约 130 MB 语音包）",
                    zv_dir.display()
                ),
            })
            .to_string();
        }
        let root = root.to_path_buf();
        let text = text.to_string();
        std::thread::spawn(move || {
            match synthesize_and_play_zipvoice(&root, &assets, &config, &text, token) {
                Ok(path) => {
                    if superseded(token) {
                        crate::log::info("[pet-tts] ZipVoice 朗读被新语音抢占，已放弃收尾".to_string());
                        return;
                    }
                    crate::log::info(format!("[pet-tts] ZipVoice 已播放：{}", path.display()));
                    crate::pet::tts_done(true, "");
                }
                // 块 ⑤：被抢占是正常流程（新一句顶掉旧一句），不当作失败去报错。
                Err(_) if superseded(token) => {
                    crate::log::info("[pet-tts] ZipVoice 朗读被新语音抢占，已放弃播放".to_string());
                }
                Err(reason) => {
                    crate::log::warn(format!("[pet-tts] ZipVoice 合成/播放失败：{reason}"));
                    crate::pet::tts_done(false, &reason);
                }
            }
        });
        return serde_json::json!({
            "ok": true,
            "queued": true,
            "engine": ENGINE_ZIPVOICE,
            "durationMs": duration_ms,
        })
        .to_string();
    }
    if config.reference_audio.is_empty() || !Path::new(&config.reference_audio).is_file() {
        return serde_json::json!({ "ok": false, "error": "参考音频未导入或文件不存在" })
            .to_string();
    }
    if config.reference_text.is_empty() {
        return serde_json::json!({ "ok": false, "error": "请填写参考音频对应的文本" })
            .to_string();
    }
    if !server_reachable(&config.server_url) {
        return serde_json::json!({
            "ok": false,
            "error": format!("GPT-SoVITS 服务未连通：{}（先启动 Start GAG.bat / gsv_server）", config.server_url),
        })
        .to_string();
    }
    let root = root.to_path_buf();
    let text = text.to_string();
    std::thread::spawn(
        move || match synthesize_and_play(&root, &config, &text, token) {
            Ok(path) => {
                if superseded(token) {
                    crate::log::info("[pet-tts] 朗读被新语音抢占，已放弃收尾".to_string());
                    return;
                }
                crate::log::info(format!("[pet-tts] 已播放：{}", path.display()));
                crate::pet::tts_done(true, "");
            }
            // 块 ⑤：被抢占是正常流程（新一句顶掉旧一句），不当作失败去报错。
            Err(_) if superseded(token) => {
                crate::log::info("[pet-tts] 朗读被新语音抢占，已放弃播放".to_string());
            }
            Err(reason) => {
                crate::log::warn(format!("[pet-tts] 合成/播放失败：{reason}"));
                crate::pet::tts_done(false, &reason);
            }
        },
    );
    serde_json::json!({ "ok": true, "queued": true, "durationMs": duration_ms }).to_string()
}

pub(super) fn synthesize_and_play(
    root: &Path,
    config: &PetVoiceConfig,
    text: &str,
    token: u64,
) -> Result<PathBuf, String> {
    let bytes = synthesize_wav(config, text)?;
    let dir = crate::paths::media_cache_dir(root).join("pet-tts");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建朗读临时目录失败：{e}"))?;
    let path = dir.join(format!("pet-{}.wav", crate::cron::now_ms()));
    std::fs::write(&path, bytes).map_err(|e| format!("写朗读音频失败：{e}"))?;
    // 播放结束后**删掉临时 wav**（P2）：旧实现只写不删，`temp/pet-tts` 一天能攒
    // 几百 MB（每次朗读一条）。播放失败也要删 —— 那条文件再也不会被用到。
    let played = play_wav_with_mouth(&path, config.volume, token);
    let _ = std::fs::remove_file(&path);
    played?;
    Ok(path)
}

/// ZipVoice-Distill (INT8) 合成 + 播放。
///
/// 双通道（Slice S4a）：有 `sherpa-onnx-c-api.dll` 时优先走**进程内 C API**
/// （免起 CLI 进程、参数由 Rust 侧强类型传，不再依赖可执行文件的参数名）；
/// DLL 缺失或 C API 失败才回退到无头 CLI `sherpa-onnx-offline-tts`（`CREATE_NO_WINDOW`）。
pub(super) fn synthesize_and_play_zipvoice(
    root: &Path,
    assets: &ZipVoiceAssets,
    config: &PetVoiceConfig,
    text: &str,
    token: u64,
) -> Result<PathBuf, String> {
    if superseded(token) {
        return Err(PREEMPTED.to_string());
    }
    // 蒸馏版 4 步就够：配置里没改过（还是默认 8 步）时优先 4 步，改过就按配置夹到 1..=16。
    let steps = if config.num_steps == STEPS_DEFAULT {
        ZIPVOICE_STEPS_DEFAULT
    } else {
        config.num_steps.clamp(1, 16)
    };
    if assets.c_api_dll.is_some() {
        match synthesize_zipvoice_via_capi(root, assets, config, text, steps, token) {
            Ok(path) => return Ok(path),
            Err(reason) => crate::log::warn(format!(
                "[pet-tts] ZipVoice C API 合成失败，回退无头 CLI：{reason}"
            )),
        }
    }
    if superseded(token) {
        return Err(PREEMPTED.to_string());
    }
    let exe = assets
        .exe
        .as_ref()
        .ok_or_else(|| "缺少 sherpa-onnx-offline-tts 可执行文件".to_string())?;
    // 下面把工作目录切到 exe 所在目录（同目录的 `onnxruntime.dll` /
    // `sherpa-onnx-c-api.dll` 才加载得到），所以 exe 自身必须先变成绝对路径。
    let exe = exe.canonicalize().unwrap_or_else(|_| exe.clone());
    let exe_dir = exe.parent().map(Path::to_path_buf);
    let encoder = assets
        .encoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice encoder 模型".to_string())?;
    let decoder = assets
        .decoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice decoder 模型".to_string())?;
    let vocoder = assets
        .vocoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice vocoder 模型".to_string())?;
    let tokens = assets
        .tokens
        .as_ref()
        .ok_or_else(|| "缺少 tokens.txt".to_string())?;
    let dir = crate::paths::media_cache_dir(root).join("pet-tts");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建朗读临时目录失败：{e}"))?;
    let path = dir.join(format!("pet-{}.wav", crate::cron::now_ms()));
    let mut command = Command::new(&exe);
    // 工作目录 = 运行库目录：`onnxruntime.dll` / `sherpa-onnx-c-api.dll` 在 exe 旁边，
    // 不切过去的话 Windows 直接报 0xC0000135（找不到 DLL）。
    if let Some(dir) = exe_dir.as_ref() {
        command.current_dir(dir);
    }
    command
        .arg("--zipvoice-tokens")
        .arg(tokens)
        .arg("--zipvoice-encoder")
        .arg(encoder)
        .arg("--zipvoice-decoder")
        .arg(decoder)
        .arg("--zipvoice-vocoder")
        .arg(vocoder);
    if let Some(data_dir) = assets.data_dir.as_ref() {
        command.arg("--zipvoice-data-dir").arg(data_dir);
    }
    if let Some(lexicon) = assets.lexicon.as_ref() {
        command.arg("--zipvoice-lexicon").arg(lexicon);
    }
    command
        .arg("--reference-audio")
        .arg(&config.reference_audio)
        .arg("--reference-text")
        .arg(&config.reference_text)
        .arg("--num-steps")
        .arg(steps.to_string())
        .arg("--num-threads")
        .arg(config.num_threads.to_string())
        .arg("--speed")
        .arg(format!("{:.2}", config.speed))
        .arg("--output-filename")
        .arg(&path)
        .arg(text)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // 块 ⑤：CLI 子进程登记进全局槽 —— 被新语音 / `/api/pet/voice/stop` 抢占时
    // 会被当场 kill 掉，这一句直接作废（没必要再把它合成完）。
    let slot = spawn_child(&mut command).map_err(|e| format!("启动 ZipVoice 合成失败：{e}"))?;
    let status = wait_child(&slot)?;
    if !status.success() {
        let _ = std::fs::remove_file(&path);
        return Err(format!("ZipVoice 合成失败（退出码 {status}）"));
    }
    if !path.is_file() {
        return Err("ZipVoice 没有产出音频文件".to_string());
    }
    // 与 gsv 同口径：播完（成功或失败）都删临时 wav，不留一地几百 MB 的残片。
    let played = play_wav_with_mouth(&path, config.volume, token);
    let _ = std::fs::remove_file(&path);
    played?;
    Ok(path)
}

/// 进程内 C API 合成 + 播放（Slice S4a）。
///
/// 参考音频在 Rust 侧解成单声道 `f32` 再喂给 `zipvoice_capi`（sherpa-onnx 的 C API 只
/// 吃采样数组，不认 wav 路径）；产出的 WAV 落到临时目录、播完即删，与 CLI 分支同口径。
pub(super) fn synthesize_zipvoice_via_capi(
    root: &Path,
    assets: &ZipVoiceAssets,
    config: &PetVoiceConfig,
    text: &str,
    steps: i32,
    token: u64,
) -> Result<PathBuf, String> {
    if superseded(token) {
        return Err(PREEMPTED.to_string());
    }
    let dll = assets
        .c_api_dll
        .as_ref()
        .ok_or_else(|| "缺少 sherpa-onnx-c-api.dll".to_string())?;
    let encoder = assets
        .encoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice encoder 模型".to_string())?;
    let decoder = assets
        .decoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice decoder 模型".to_string())?;
    let vocoder = assets
        .vocoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice vocoder 模型".to_string())?;
    let tokens = assets
        .tokens
        .as_ref()
        .ok_or_else(|| "缺少 tokens.txt".to_string())?;
    let ref_bytes = std::fs::read(&config.reference_audio)
        .map_err(|e| format!("读取参考音频失败（{}）：{e}", config.reference_audio))?;
    let (ref_samples, ref_sr) = decode_reference_pcm(&ref_bytes)?;
    let wav = crate::zipvoice_capi::synthesize_wav(
        dll,
        encoder,
        decoder,
        vocoder,
        tokens,
        assets.data_dir.as_deref(),
        assets.lexicon.as_deref(),
        &ref_samples,
        ref_sr,
        &config.reference_text,
        text,
        config.speed,
        steps,
        config.num_threads,
    )?;
    let dir = crate::paths::media_cache_dir(root).join("pet-tts");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建朗读临时目录失败：{e}"))?;
    let path = dir.join(format!("pet-{}.wav", crate::cron::now_ms()));
    std::fs::write(&path, wav).map_err(|e| format!("写朗读音频失败：{e}"))?;
    let played = play_wav_with_mouth(&path, config.volume, token);
    let _ = std::fs::remove_file(&path);
    played?;
    Ok(path)
}

/// 把参考音频（WAV，8bit / 16bit PCM）解成**单声道 `f32`**（-1.0..1.0）+ 采样率。
///
/// 多声道按均值混成单声道：ZipVoice 的参考音频只需要音色，双声道取左声道会丢一半信息。
pub(super) fn decode_reference_pcm(wav: &[u8]) -> Result<(Vec<f32>, i32), String> {
    let Some(pcm) = PcmInfo::parse(wav) else {
        return Err("参考音频不是可解析的 WAV".to_string());
    };
    if pcm.channels == 0 || pcm.sample_rate == 0 {
        return Err("参考音频缺少声道 / 采样率信息".to_string());
    }
    if pcm.bits != 16 && pcm.bits != 8 {
        return Err(format!("参考音频位深不受支持：{} bit", pcm.bits));
    }
    let channels = pcm.channels as usize;
    let bytes_per_sample = (pcm.bits / 8) as usize;
    let frame_bytes = bytes_per_sample * channels;
    let frames = pcm.data.len() / frame_bytes;
    if frames == 0 {
        return Err("参考音频里没有采样数据".to_string());
    }
    let mut out = Vec::with_capacity(frames);
    for frame in pcm.data.chunks_exact(frame_bytes) {
        let mut sum = 0.0f32;
        for ch in 0..channels {
            let at = ch * bytes_per_sample;
            let sample = if pcm.bits == 16 {
                i16::from_le_bytes([frame[at], frame[at + 1]]) as f32 / 32768.0
            } else {
                (frame[at] as f32 - 128.0) / 128.0
            };
            sum += sample;
        }
        out.push(sum / channels as f32);
    }
    Ok((out, pcm.sample_rate as i32))
}

/// 启动时清一遍朗读临时目录里**上一次会话留下的** `pet-*.wav`。
///
/// 只按文件名前缀匹配（`pet-<毫秒>.wav`），不碰目录里的其它东西；
/// 单条读取失败一律忽略（可能正被别的实例占着）。
pub(super) fn purge_temp_wavs(root: &Path) -> usize {
    let dir = crate::paths::media_cache_dir(root).join("pet-tts");
    let Ok(read) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("pet-") && name.ends_with(".wav")
            && std::fs::remove_file(entry.path()).is_ok() {
                removed += 1;
            }
    }
    removed
}

pub(super) fn synthesize_wav(config: &PetVoiceConfig, text: &str) -> Result<Vec<u8>, String> {
    // 这个客户端只打本机 GPT-SoVITS 服务（默认 `http://127.0.0.1:9880`），所以
    // 保留 `.no_proxy()` —— 回环推理不该被系统代理劫持。
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(180))
        .no_proxy()
        .build()
        .map_err(|e| format!("创建 TTS 客户端失败：{e}"))?;
    let url = format!("{}/tts", config.server_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "text": text,
        "text_lang": config.text_lang,
        "ref_audio_path": config.reference_audio,
        "prompt_text": config.reference_text,
        "prompt_lang": config.text_lang,
        "sample_steps": config.sample_steps,
    });
    let response = client
        .post(url)
        .json(&body)
        .send()
        .map_err(|e| format!("请求 GPT-SoVITS 失败：{e}"))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .map_err(|e| format!("读取 GPT-SoVITS 响应失败：{e}"))?;
    if !status.is_success() {
        let snippet = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
        return Err(format!("GPT-SoVITS 返回 {}：{}", status.as_u16(), snippet));
    }
    if !bytes.starts_with(b"RIFF") || bytes.len() < 44 {
        return Err("GPT-SoVITS 返回的不是 WAV（检查 gsv_server 是否正常）".to_string());
    }
    Ok(bytes.to_vec())
}

/// 口型同步的窗口长度（毫秒）：**~30ms 一格**，与引擎侧 `setMouthOpen` 的改写节拍对上。
pub const MOUTH_STEP_MS: u64 = 30;

/// 一段 WAV 里 PCM 声道的「响度包络」（CMD-035 口型同步）。
///
/// 返回**归一化到 0..1** 的 RMS 序列，每格 [`MOUTH_STEP_MS`]；解析不了（非 PCM / 损坏 /
/// 空数据）⇒ 空 Vec（调用方据此静默跳过，不影响出声）。
///
/// 单声道 / 双声道都吃，8bit 与 16bit PCM 都吃（GPT-SoVITS 的默认输出是 16bit 单声道，
/// 但 gsv.cpp 换过几次头部，宁可多认两种也不要在用户那儿静默没口型）。
pub fn mouth_envelope(wav: &[u8]) -> Vec<f32> {
    let Some(pcm) = PcmInfo::parse(wav) else {
        return Vec::new();
    };
    if pcm.data.is_empty() || pcm.sample_rate == 0 || pcm.channels == 0 {
        return Vec::new();
    }
    let frame_bytes = (pcm.bits / 8) as usize * pcm.channels as usize;
    if frame_bytes == 0 {
        return Vec::new();
    }
    let frames_per_step = (pcm.sample_rate as u64 * MOUTH_STEP_MS / 1000).max(1) as usize;
    let frame_count = pcm.data.len() / frame_bytes;
    if frame_count == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(frame_count / frames_per_step + 1);
    let mut peak: f32 = 0.0;
    for chunk in pcm.data.chunks(frames_per_step * frame_bytes) {
        out.push(rms_of(chunk, pcm.bits, &mut peak));
    }
    // 归一化到这一段音频自己的峰值：TTS 的音量因人而异，用绝对刻度会让不同参考音频
    // 一个满口型、一个几乎不动。峰值 0（纯静音）⇒ 全 0。
    if peak > 0.0 {
        for value in out.iter_mut() {
            *value = (*value / peak).clamp(0.0, 1.0);
        }
    }
    out
}

/// 一小段 PCM 的 RMS（线性幅度，未归一化）。`peak` 顺带记录本段的最大绝对值。
pub(super) fn rms_of(data: &[u8], bits: u16, peak: &mut f32) -> f32 {
    let mut sum = 0.0f64;
    let mut count = 0u32;
    match bits {
        16 => {
            for pair in data.chunks_exact(2) {
                let sample = i16::from_le_bytes([pair[0], pair[1]]) as f64 / 32768.0;
                sum += sample * sample;
                let abs = sample.abs() as f32;
                if abs > *peak {
                    *peak = abs;
                }
                count += 1;
            }
        }
        8 => {
            for byte in data {
                let sample = (*byte as f64 - 128.0) / 128.0;
                sum += sample * sample;
                let abs = sample.abs() as f32;
                if abs > *peak {
                    *peak = abs;
                }
                count += 1;
            }
        }
        _ => {}
    }
    if count == 0 {
        return 0.0;
    }
    (sum / count as f64).sqrt() as f32
}

/// WAV 里定位 PCM 数据块所需的最小信息。
pub(super) struct PcmInfo<'a> {
    channels: u16,
    sample_rate: u32,
    bits: u16,
    data: &'a [u8],
}

impl<'a> PcmInfo<'a> {
    fn parse(wav: &'a [u8]) -> Option<Self> {
        if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
            return None;
        }
        let mut channels = 0u16;
        let mut sample_rate = 0u32;
        let mut bits = 0u16;
        let mut data: Option<&[u8]> = None;
        let mut at = 12usize;
        while at + 8 <= wav.len() {
            let id = &wav[at..at + 4];
            let len = u32::from_le_bytes([wav[at + 4], wav[at + 5], wav[at + 6], wav[at + 7]])
                as usize;
            let body_at = at + 8;
            let body_end = body_at.saturating_add(len).min(wav.len());
            if id == b"fmt " && len >= 16 && body_at + 16 <= wav.len() {
                channels = u16::from_le_bytes([wav[body_at + 2], wav[body_at + 3]]);
                sample_rate = u32::from_le_bytes([
                    wav[body_at + 4],
                    wav[body_at + 5],
                    wav[body_at + 6],
                    wav[body_at + 7],
                ]);
                bits = u16::from_le_bytes([wav[body_at + 14], wav[body_at + 15]]);
            } else if id == b"data" {
                data = Some(&wav[body_at..body_end]);
                break;
            }
            // 块长度是奇数时有一字节填充（RIFF 规范）；块头本身也随之前进 8 字节。
            at = body_at.saturating_add(len).saturating_add(len & 1);
        }
        Some(PcmInfo {
            channels,
            sample_rate,
            bits,
            data: data?,
        })
    }
}

/// 一段 WAV 的播放时长（毫秒，Slice H1b）。
///
/// 只看 `data` 块的字节数与 `fmt ` 里的声道 / 位深 / 采样率，不解码；
/// 头不合法或采样率为 0 时返回 0（宁可不报时长，也不能 panic）。
pub fn wav_duration_ms(wav: &[u8]) -> u64 {
    let Some(info) = PcmInfo::parse(wav) else {
        return 0;
    };
    let frame_bytes = info.channels as u64 * (info.bits / 8) as u64;
    if frame_bytes == 0 || info.sample_rate == 0 {
        return 0;
    }
    (info.data.len() as u64) / frame_bytes * 1000 / info.sample_rate as u64
}

/// 边播边推口型（CMD-035）：把 [`mouth_envelope`] 的每一格发给桌宠窗的模型。
///
/// 与播放**并行**跑（独立线程 + 截止时间），播完或超时都会补一条 `null` 把嘴合上；
/// 窗口没开 / 引擎不支持 ⇒ 全程静默失败。**不做逐样本回调**：rodio 的 sink 在
/// `sleep_until_end()` 期间拿不到播放位置，按墙钟推进与 `MOUTH_STEP_MS` 同精度。
pub(super) fn drive_mouth(envelope: &[f32], volume: f32, token: u64) {
    if envelope.is_empty() {
        return;
    }
    let value = volume.clamp(VOLUME_MIN, VOLUME_MAX);
    let step = Duration::from_millis(MOUTH_STEP_MS);
    let started = std::time::Instant::now();
    for (index, level) in envelope.iter().enumerate() {
        // 按墙钟对齐：合成 / 播放启动抖动不会让包络越跑越偏。
        let due = step * (index as u32 + 1);
        let now = started.elapsed();
        if due > now {
            std::thread::sleep(due - now);
        }
        // 被抢占（新语音 / `/api/pet/voice/stop`）⇒ 立刻收口型，别再演完旧那一句。
        if superseded(token) {
            break;
        }
        let _ = crate::pet::set_mouth_open(*level * value);
    }
    // 尾部必合：否则最后一口型会一直挂在模型上。
    let _ = crate::pet::set_mouth_open(-1.0);
}

/// 真正开口的瞬间广播 `tts-start`（与 `tts-done` 同一条页面消息通道）：
/// 前端据此按实测 WAV 时长对齐打字机、重算安全兜底并从此刻起算首尾句接力兜底。
fn broadcast_tts_start(duration_ms: u64) {
    let _ = crate::pet::send_page_message(serde_json::json!({
        "type": "tts-start",
        "durationMs": duration_ms,
    }));
}

/// 用 rodio 播一段 WAV（一次性 sink，播完即弃；与音乐播放互不干扰）。
///
/// 块 ⑤：`token` 是本轮朗读的代际号 —— 比对不过（已被新语音 / `stop_speaking` 抢占）
/// 就**一声不出**直接放弃；播放期间把句柄登记进全局槽，好让别人能当场把它停掉。
/// `duration_ms` = 这一段 WAV 的实测播放时长（[`wav_duration_ms`]），随 `tts-start` 下发。
pub(super) fn play_wav(
    path: &Path,
    volume: f32,
    token: u64,
    duration_ms: u64,
) -> Result<(), String> {
    if superseded(token) {
        return Err(PREEMPTED.to_string());
    }
    let file = std::fs::File::open(path).map_err(|e| format!("打开音频失败：{e}"))?;
    let decoder = rodio::Decoder::try_from(file).map_err(|e| format!("解码音频失败：{e}"))?;
    let mut device = rodio::DeviceSinkBuilder::open_default_sink()
        .map_err(|_| "没有可用的音频输出设备".to_string())?;
    device.log_on_drop(false);
    let player = std::sync::Arc::new(rodio::Player::connect_new(device.mixer()));
    register_player(&player);
    // 登记之后再比对一次：抢占可能刚好落在「比对」与「登记」之间，那样它停不到我们。
    if superseded(token) {
        unregister_player(&player);
        return Err(PREEMPTED.to_string());
    }
    player.set_volume(volume.clamp(VOLUME_MIN, VOLUME_MAX));
    player.append(decoder);
    // 音频已真正开始播放：此刻才广播 `tts-start`（被抢占则静默不发，免得旧句子
    // 给前端发去一个迟到的新句子开始信号）。
    if !superseded(token) {
        broadcast_tts_start(duration_ms);
    }
    player.sleep_until_end();
    unregister_player(&player);
    // 播到一半被掐掉（`stop()` 让 `sleep_until_end` 提前返回）同样算被抢占。
    if superseded(token) {
        return Err(PREEMPTED.to_string());
    }
    Ok(())
}

/// 播一段 WAV 并顺带驱动口型（CMD-035）。
///
/// 包络先从**文件字节**算出来（解码前，因为 `rodio::Decoder` 会吃掉 `File`），
/// 播放与口型互不阻塞：口型线程出错只丢口型，出声照旧。
pub(super) fn play_wav_with_mouth(path: &Path, volume: f32, token: u64) -> Result<(), String> {
    if superseded(token) {
        return Err(PREEMPTED.to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("读取音频失败：{e}"))?;
    // Slice H1b：真实 WAV 字节到手后再把实测时长记一笔日志（与排队时的估算对照）。
    let real_ms = wav_duration_ms(&bytes);
    if real_ms > 0 {
        crate::log::info(format!("[pet-tts] 实际音频时长 {real_ms} ms"));
    }
    let envelope = mouth_envelope(&bytes);
    let mouth = if envelope.is_empty() {
        None
    } else {
        let thread = std::thread::Builder::new()
            .name("lunac-pet-mouth".to_string())
            .spawn(move || drive_mouth(&envelope, volume, token));
        thread.ok()
    };
    let played = play_wav(path, volume, token, real_ms);
    // 播放已结束：口型线程按墙钟自然收尾；这里只兜底一次「合嘴」。
    let _ = crate::pet::set_mouth_open(-1.0);
    if let Some(thread) = mouth {
        // 播完后最多再等 1 格，绝不因为口型线程拖住删除临时文件。
        let _ = thread.join();
    }
    played
}
