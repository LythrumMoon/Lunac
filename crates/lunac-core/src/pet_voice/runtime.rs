use super::*;

/// GPT-SoVITS 运行包 / 模型目录：用户可整目录替换（配置里的 `modelDir`）。
///
/// 未配置时按顺序找：`extensions/market/pet/gsv`（新布局）→ `Modules/pet/gsv`
/// （旧安装）→ `plugins/pet/gsv`；三处都不存在时返回新布局路径（报错信息才指向对的地方）。
pub fn model_dir(root: &Path, config: &PetVoiceConfig) -> PathBuf {
    let configured = config.model_dir.trim();
    if !configured.is_empty() {
        return PathBuf::from(configured);
    }
    let primary = crate::paths::plugin_asset(root, "pet", "gsv");
    if primary.exists() {
        return primary;
    }
    let legacy_plugins = root.join("plugins").join("pet").join("gsv");
    if legacy_plugins.exists() {
        return legacy_plugins;
    }
    primary
}

/// ZipVoice-Distill (INT8) 语音包目录：`extensions/market/pet/zipvoice`。
///
/// 配置里的 `modelDir` 是**共用字段**：如果它指向的是 gsv 目录（最后一节是 `gsv`），
/// 说明用户配的是 GPT-SoVITS 的目录，ZipVoice 仍然走自己的默认目录；
/// 只有显式指向别的目录（例如单独放的 ZipVoice 语音包）才使用配置值。
pub fn zipvoice_dir(root: &Path, config: &PetVoiceConfig) -> PathBuf {
    let configured = config.model_dir.trim();
    let points_at_gsv = Path::new(configured)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("gsv"));
    if !configured.is_empty() && !points_at_gsv {
        return PathBuf::from(configured);
    }
    root.join("extensions")
        .join("market")
        .join("pet")
        .join("zipvoice")
}

/// 取路径最后一节的小写形式（模型文件名比对统一大小写）。
pub(super) fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// ZipVoice（sherpa-onnx）运行包 / 模型资产探测结果。
///
/// 与 gsv 不同：ZipVoice 是**无头 CLI 按需合成**，没有常驻服务、也没有 `.gguf`。
#[derive(Clone, Debug, Default)]
pub struct ZipVoiceAssets {
    /// `sherpa-onnx-offline-tts.exe`（或同名的无后缀可执行文件）。
    pub exe: Option<PathBuf>,
    /// 文本编码器：`*encoder*int8*.onnx` 优先，其次 `*encoder*.onnx`。
    pub encoder: Option<PathBuf>,
    /// 流匹配解码器：`*decoder*int8*.onnx` 优先，其次 `*decoder*.onnx`。
    pub decoder: Option<PathBuf>,
    /// 声码器：`*vocos*.onnx` 或 `*vocoder*.onnx`。
    pub vocoder: Option<PathBuf>,
    /// `tokens.txt`。
    pub tokens: Option<PathBuf>,
    /// `lexicon.txt`（可选）。
    pub lexicon: Option<PathBuf>,
    /// `pinyin.raw`（ZipVoice-Distill 自带的就是这个，不是 `lexicon.txt`）。
    #[allow(dead_code)]
    pub pinyin: Option<PathBuf>,
    /// `espeak-ng-data` 目录（可选）。
    pub data_dir: Option<PathBuf>,
    /// `sherpa-onnx-c-api.dll`（Slice S4a）：在就优先走进程内 C API 合成。
    pub c_api_dll: Option<PathBuf>,
}

impl ZipVoiceAssets {
    /// 五个必需资产（exe + encoder + decoder + vocoder + tokens）全部就位才算齐。
    pub fn is_ready(&self) -> bool {
        self.exe.is_some()
            && self.encoder.is_some()
            && self.decoder.is_some()
            && self.vocoder.is_some()
            && self.tokens.is_some()
    }
}

/// 探测 ZipVoice 语音包资产（递归最多 4 层）。
///
/// sherpa-onnx 的 releases 解压后自带一层 `sherpa-onnx-zipvoice-distill-…/` 目录，
/// 所以必须往下找，不能只看根目录。
pub fn detect_zipvoice_assets(dir: &Path) -> ZipVoiceAssets {
    let mut assets = ZipVoiceAssets::default();
    // 每个槽位的当前优先级：0 = 最优（int8 量化权重 / 精确文件名），数值越小越好。
    // 顺序：exe / encoder / decoder / vocoder / tokens。
    let mut ranks = [u8::MAX; 5];
    scan_zipvoice(dir, 4, &mut assets, &mut ranks);
    bind_lexicon_dir(&mut assets);
    assets
}

/// 发现 `lexicon.txt` 后，把 encoder / decoder / vocoder / tokens / espeak-ng-data
/// 绑到 **lexicon.txt 同目录** 的那一份（有就用它）。
///
/// 语音包目录里常年躺着两套资产：新的 INT8 含 lexicon 目录 + 旧的 634 MB 无 lexicon
/// 目录。混着取（lexicon 来自新目录、模型来自旧目录）会让词表与模型对不上，合成出来
/// 是乱码 / 直接失败，所以 lexicon 一旦命中就必须成套绑定。
pub(super) fn bind_lexicon_dir(assets: &mut ZipVoiceAssets) {
    let Some(dir) = assets
        .lexicon
        .as_ref()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
    else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    // encoder / decoder 认 int8 优先；vocoder 认精确文件名 `vocos_24khz.onnx` 优先。
    let mut encoder: Option<(u8, PathBuf)> = None;
    let mut decoder: Option<(u8, PathBuf)> = None;
    let mut vocoder: Option<(u8, PathBuf)> = None;
    let mut tokens: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = file_name_lower(&path);
        if path.is_dir() {
            if name == "espeak-ng-data" {
                data_dir = Some(path);
            }
            continue;
        }
        if name == "tokens.txt" {
            tokens = Some(path);
            continue;
        }
        if !name.ends_with(".onnx") {
            continue;
        }
        if name.contains("encoder") {
            let rank = if name.contains("int8") { 0 } else { 1 };
            offer_ranked(&mut encoder, rank, path);
        } else if name.contains("decoder") {
            let rank = if name.contains("int8") { 0 } else { 1 };
            offer_ranked(&mut decoder, rank, path);
        } else if name == "vocos_24khz.onnx" {
            offer_ranked(&mut vocoder, 0, path);
        } else if name.contains("vocos") || name.contains("vocoder") {
            offer_ranked(&mut vocoder, 1, path);
        }
    }
    if let Some((_, path)) = encoder {
        assets.encoder = Some(path);
    }
    if let Some((_, path)) = decoder {
        assets.decoder = Some(path);
    }
    if let Some((_, path)) = vocoder {
        assets.vocoder = Some(path);
    }
    if let Some(path) = tokens {
        assets.tokens = Some(path);
    }
    if let Some(path) = data_dir {
        assets.data_dir = Some(path);
    }
}

/// 带权重的候选替换：rank 更小（更优）才覆盖。
pub(super) fn offer_ranked(slot: &mut Option<(u8, PathBuf)>, rank: u8, path: PathBuf) {
    let better = match slot {
        Some((best, _)) => rank < *best,
        None => true,
    };
    if better {
        *slot = Some((rank, path));
    }
}

pub(super) fn scan_zipvoice(dir: &Path, depth: u8, assets: &mut ZipVoiceAssets, ranks: &mut [u8; 5]) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = file_name_lower(&path);
        if path.is_dir() {
            if name == "espeak-ng-data" && assets.data_dir.is_none() {
                assets.data_dir = Some(path.clone());
            }
            scan_zipvoice(&path, depth - 1, assets, ranks);
            continue;
        }
        if name == "sherpa-onnx-offline-tts.exe" || name == "sherpa-onnx-offline-tts" {
            offer_asset(&mut assets.exe, &mut ranks[0], path, 0);
            continue;
        }
        if name == "tokens.txt" {
            offer_asset(&mut assets.tokens, &mut ranks[4], path, 0);
            continue;
        }
        if name == "sherpa-onnx-c-api.dll" {
            if assets.c_api_dll.is_none() {
                assets.c_api_dll = Some(path);
            }
            continue;
        }
        if name == "lexicon.txt" {
            if assets.lexicon.is_none() {
                assets.lexicon = Some(path);
            }
            continue;
        }
        if name == "pinyin.raw" {
            if assets.pinyin.is_none() {
                assets.pinyin = Some(path);
            }
            continue;
        }
        if !name.ends_with(".onnx") {
            continue;
        }
        if name.contains("encoder") {
            let rank = if name.contains("int8") { 0 } else { 1 };
            offer_asset(&mut assets.encoder, &mut ranks[1], path, rank);
        } else if name.contains("decoder") {
            let rank = if name.contains("int8") { 0 } else { 1 };
            offer_asset(&mut assets.decoder, &mut ranks[2], path, rank);
        } else if name.contains("vocos") || name.contains("vocoder") {
            offer_asset(&mut assets.vocoder, &mut ranks[3], path, 0);
        }
    }
}

/// 只有候选比已命中的更优（rank 更小）时才替换槽位。
pub(super) fn offer_asset(slot: &mut Option<PathBuf>, best_rank: &mut u8, path: PathBuf, rank: u8) {
    if rank < *best_rank {
        *best_rank = rank;
        *slot = Some(path);
    }
}

/// 递归数 `.gguf` 模型文件（最多 4 层，避免扫整个磁盘）。
pub(super) fn count_gguf(dir: &Path, depth: u8) -> usize {
    if depth == 0 {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            total += count_gguf(&path, depth - 1);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
        {
            total += 1;
        }
    }
    total
}

/// Slice X1：无头可执行文件探测 —— `<dir>/runtime/gsv/gsv_server.exe` 最优先，
/// 其次 `<dir>/gsv_server.exe`（含同名子目录递归，最多 4 层）。
///
/// 只认 exe：`Start GAG.bat` / `gsv_api_gui.py` 那套会弹第三方蓝白 GUI，只有
/// 整棵目录里一个 exe 都没有时才由 [`find_script`] 兜底。
pub(super) fn find_headless(dir: &Path, depth: u8) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let nested = dir.join("runtime").join("gsv").join("gsv_server.exe");
    if nested.is_file() {
        return Some(nested);
    }
    let direct = dir.join("gsv_server.exe");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_headless(&path, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// 兜底脚本探测：只有目录里完全没有 `gsv_server.exe` 时才会走到这里。
pub(super) fn find_script(dir: &Path, depth: u8) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    for name in [
        "start_server.bat",
        "StartServer.bat",
        "start.bat",
        "start.cmd",
        "start-gsv.bat",
        "gsv-server.exe",
        "Start GAG.bat",
        "Start-GAG.bat",
    ] {
        let path = dir.join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_script(&path, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// 找到可启动 gsv 服务的可执行文件 / 脚本：无头 exe 优先，脚本仅作兜底。
pub(super) fn find_launcher(dir: &Path, depth: u8) -> Option<PathBuf> {
    find_headless(dir, depth).or_else(|| find_script(dir, depth))
}

pub(super) fn find_models_dir(dir: &Path, depth: u8) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let models = dir.join("models");
    if models.is_dir() && count_gguf(&models, 2) > 0 {
        return Some(models);
    }
    // 有些整合包把模型放在 `GPT_weights` / `SoVITS_weights` 这一层，不在 `models/`。
    if count_gguf(dir, 2) > 0 {
        return Some(dir.to_path_buf());
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_models_dir(&path, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

// ── 本地完整压缩包检测 ─────────────────────────────────────────────


pub(super) fn url_port(url: &str) -> u16 {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.port_or_known_default())
        .unwrap_or(GSV_PORT_DEFAULT)
}

/// 文本 sidecar 端口（`runtime/frontend/text_sidecar.py`，g2pw / bert）。
pub(super) const GSV_SIDECAR_PORT: u16 = 9881;

/// sidecar 资产子目录：`<dir>/runtime/models/<sub>` 优先，其次 `<dir>/runtime/<sub>`。
pub(super) fn sidecar_asset(dir: &Path, sub: &str) -> PathBuf {
    let runtime = dir.join("runtime");
    let under_models = runtime.join("models").join(sub);
    if under_models.exists() {
        return under_models;
    }
    let direct = runtime.join(sub);
    if direct.exists() {
        return direct;
    }
    under_models
}

/// 无头拉起文本 sidecar（`CREATE_NO_WINDOW`，端口 9881）：`pythonw.exe` 优先。
///
/// 资产缺失 / 拉起失败一律返回 `None` —— sidecar 缺席时 gsv 服务自己会回落，
/// 绝不能因为它把整个语音启动路径拖死。
pub(super) fn spawn_sidecar(dir: &Path) -> Option<Child> {
    let runtime = dir.join("runtime");
    let script = runtime.join("frontend").join("text_sidecar.py");
    if !script.is_file() {
        return None;
    }
    let python = ["pythonw.exe", "python.exe"]
        .iter()
        .map(|name| runtime.join("python").join(name))
        .find(|path| path.is_file())?;
    let mut command = Command::new(python);
    command
        .arg(&script)
        .arg("--port")
        .arg(GSV_SIDECAR_PORT.to_string())
        .env("GSV_G2PW_MODEL", sidecar_asset(dir, "G2PWModel"))
        .env("GSV_BERT_DIR", sidecar_asset(dir, "bert"))
        .env("NLTK_DATA", sidecar_asset(dir, "nltk_data"))
        .env("GSV_FAST_LANGDETECT", "1")
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let child = command.spawn().ok()?;
    crate::child_job::assign(&child);
    Some(child)
}

/// 一组由本进程拉起的 gsv 子进程（无头 `gsv_server.exe` + 可选文本 sidecar）。
pub(super) struct RunningService {
    dir: PathBuf,
    children: Vec<Child>,
}

/// 进程内唯一的 gsv 服务子进程（脚本启动时子进程树由 Job Object 兜底回收）。
pub(super) fn service_slot() -> &'static Mutex<Option<RunningService>> {
    static SLOT: OnceLock<Mutex<Option<RunningService>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 打开桌宠 / 点「启动服务」时调用：已有服务直接复用，否则后台拉起并等端口。
///
/// 立即返回 `{ok, queued|already, error}`；真正的等待在后台线程里，避免堵 UI。
pub fn start_service_json(root: &Path) -> String {
    let config = load(root);
    let dir = model_dir(root, &config);
    // 顺手清掉上次会话遗留的朗读 wav（这里一定会被「打开桌宠」路径走到）。
    let _ = purge_temp_wavs(root);
    if server_reachable(&config.server_url) {
        return serde_json::json!({ "ok": true, "already": true }).to_string();
    }
    if !dir.is_dir() {
        return serde_json::json!({
            "ok": false,
            "error": format!("资产目录不存在：{}（先点 GitHub / HuggingFace 下载并解压）", dir.display()),
        })
        .to_string();
    }
    let Some(launcher) = find_launcher(&dir, 4) else {
        return serde_json::json!({
            "ok": false,
            "error": format!("目录里没找到 Start GAG.bat / gsv_server.exe：{}", dir.display()),
        })
        .to_string();
    };
    let mut slot = match service_slot().lock() {
        Ok(slot) => slot,
        Err(_) => {
            return serde_json::json!({ "ok": false, "error": "服务进程锁不可用" }).to_string()
        }
    };
    if let Some(running) = slot.as_mut() {
        let alive = running
            .children
            .iter_mut()
            .any(|child| child.try_wait().ok().flatten().is_none());
        if alive && running.dir == dir {
            return serde_json::json!({ "ok": true, "already": true }).to_string();
        }
        for child in running.children.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
        *slot = None;
    }

    let is_bat = launcher
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"));
    // X1：命中无头 `gsv_server.exe`（尤其是 `<dir>/runtime/gsv/gsv_server.exe`）时
    // 直接自己拉起服务 + 文本 sidecar —— 不再借道 `Start GAG.bat` / `gsv_api_gui.py`
    // 那套第三方蓝白 GUI（会弹别人的窗口）。
    let headless = !is_bat
        && launcher
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("gsv_server.exe"));
    let port = url_port(&config.server_url);
    let mut children: Vec<Child> = Vec::new();
    if headless {
        if let Some(sidecar) = spawn_sidecar(&dir) {
            children.push(sidecar);
        }
    }
    let mut command = if is_bat {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(&launcher);
        cmd
    } else {
        let mut cmd = Command::new(&launcher);
        let models = find_models_dir(&dir, 4).or_else(|| {
            let runtime_models = dir.join("runtime").join("models");
            runtime_models.is_dir().then_some(runtime_models)
        });
        if let Some(models) = models {
            cmd.arg("--models").arg(models);
        }
        cmd.arg("--device").arg(&config.device);
        cmd.arg("--port").arg(port.to_string());
        if headless {
            cmd.arg("--sidecar")
                .arg(format!("127.0.0.1:{GSV_SIDECAR_PORT}"));
            cmd.arg("--parent-pid").arg(std::process::id().to_string());
            let ref_audio = config.reference_audio.trim();
            if !ref_audio.is_empty() {
                if let Some(parent) = Path::new(ref_audio).parent() {
                    if !parent.as_os_str().is_empty() {
                        cmd.arg("--allow-path").arg(parent);
                    }
                }
            }
        }
        cmd
    };
    command
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let child = match command.spawn() {
        Ok(child) => child,
        Err(reason) => {
            for mut spawned in children {
                let _ = spawned.kill();
                let _ = spawned.wait();
            }
            return serde_json::json!({
                "ok": false,
                "error": format!("启动 gsv 服务失败：{reason}"),
            })
            .to_string()
        }
    };
    crate::child_job::assign(&child);
    children.push(child);
    *slot = Some(RunningService {
        dir: dir.clone(),
        children,
    });

    let url = config.server_url.clone();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        while std::time::Instant::now() < deadline {
            if server_reachable(&url) {
                crate::log::info(format!("[pet-tts] gsv 服务已启动：{url}"));
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        crate::log::warn(format!("[pet-tts] gsv 服务 45 秒内未就绪：{url}"));
    });
    serde_json::json!({ "ok": true, "queued": true }).to_string()
}

/// 停掉由本进程启动的 gsv 服务（换模型目录时调用；外部启动的服务不受影响）。
pub fn stop_service_json() -> String {
    let Ok(mut slot) = service_slot().lock() else {
        return serde_json::json!({ "ok": false, "error": "服务进程锁不可用" }).to_string();
    };
    if let Some(mut running) = slot.take() {
        // 逆序收：先停 gsv_server，再停它拉起的文本 sidecar。
        for child in running.children.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    serde_json::json!({ "ok": true }).to_string()
}

/// Edge / 系统语音的状态：免下载、免服务，永远「就绪」。
pub(super) fn edge_status_json(root: &Path, config: &PetVoiceConfig) -> String {
    let asset_dir = model_dir(root, config);
    serde_json::json!({
        "enabled": config.enabled,
        "engine": config.engine,
        "serverUrl": config.server_url,
        "sampleSteps": config.sample_steps,
        "textLang": config.text_lang,
        "modelDir": asset_dir.display().to_string(),
        "modelFiles": 0,
        "device": config.device,
        "autoStart": config.auto_start,
        "githubUrl": config.github_url,
        "hfUrl": config.hf_url,
        "referenceAudio": config.reference_audio,
        "referenceText": config.reference_text,
        "numSteps": config.num_steps,
        "numThreads": config.num_threads,
        "speed": round2(config.speed),
        "volume": round2(config.volume),
        "assetsReady": true,
        "serverReady": true,
        "assetDir": asset_dir.display().to_string(),
        "archiveReady": false,
        "archivePath": "",
        "archiveName": "",
        "archiveBytes": 0,
        "extractRunning": false,
        "extractName": "",
        "extractTotalBytes": 0,
        "extractBytes": 0,
        "extractError": "",
        "missingAssets": Vec::<String>::new(),
        "speedMin": SPEED_MIN,
        "speedMax": SPEED_MAX,
        "volumeMin": VOLUME_MIN,
        "volumeMax": VOLUME_MAX,
        "reason": "ready",
        "reasonText": "Edge / 系统语音免下载，开箱即用。",
        "canSpeak": config.enabled,
        "path": config_path(root).display().to_string(),
    })
    .to_string()
}

/// ZipVoice-Distill (INT8) 的状态：资产 = exe + encoder + decoder + vocoder + tokens。
///
/// 无头 CLI 按需合成，**没有常驻服务** ⇒ `serverReady` 直接跟 `assetsReady` 走。
pub(super) fn zipvoice_status_json(root: &Path, config: &PetVoiceConfig) -> String {
    let zv_dir = zipvoice_dir(root, config);
    let assets = detect_zipvoice_assets(&zv_dir);
    let assets_ready = assets.is_ready();
    let server_ready = assets_ready;
    let reference_file_ready =
        !config.reference_audio.is_empty() && Path::new(&config.reference_audio).is_file();
    let archive = if assets_ready {
        None
    } else {
        find_zipvoice_archive(&zv_dir)
    };
    let (extracting, extract_name, extract_total, extract_done, extract_error) = extract_snapshot();
    // 模型四个文件已齐、只差 `sherpa-onnx-offline-tts.exe` ⇒ 单独一句提示，
    // 不然用户会以为 130 MB 模型白下了。
    let only_runtime_missing = assets.exe.is_none()
        && assets.encoder.is_some()
        && assets.decoder.is_some()
        && assets.vocoder.is_some()
        && assets.tokens.is_some();
    let (reason, reason_text) = if !assets_ready && only_runtime_missing {
        (
            "model_missing",
            "模型已就绪，缺少 sherpa-onnx 运行库（约 20 MB），点一键下载即可自动补齐。".to_string(),
        )
    } else if !assets_ready {
        (
            "model_missing",
            format!(
                "ZipVoice 语音包还没就绪：{}。点「一键下载」获取约 130 MB 的 ZipVoice-Distill INT8 语音包（0 显存 · 纯 CPU）。",
                zv_dir.display()
            ),
        )
    } else if config.reference_audio.is_empty() {
        (
            "no_reference",
            "语音包已就绪，还没导入参考音色（3~10 秒录音 + 对应的那句话）。".to_string(),
        )
    } else if !reference_file_ready {
        (
            "reference_missing",
            format!("参考音频文件不存在：{}", config.reference_audio),
        )
    } else if config.reference_text.is_empty() {
        (
            "no_reference_text",
            "请填写参考录音里说的那句话（prompt_text，ZipVoice 零样本克隆必需）。".to_string(),
        )
    } else {
        (
            "ready",
            "ZipVoice-Distill 已就绪，纯 CPU 合成，可以试听。".to_string(),
        )
    };
    let can_speak = config.enabled
        && assets_ready
        && reference_file_ready
        && !config.reference_text.is_empty();
    let mut missing: Vec<String> = Vec::new();
    if !assets_ready {
        if assets.exe.is_none() {
            missing.push("sherpa-onnx-offline-tts 可执行文件".to_string());
        }
        if assets.encoder.is_none() {
            missing.push("encoder 模型（*encoder*.onnx）".to_string());
        }
        if assets.decoder.is_none() {
            missing.push("decoder 模型（*decoder*.onnx）".to_string());
        }
        if assets.vocoder.is_none() {
            missing.push("vocoder 模型（*vocos*.onnx）".to_string());
        }
        if assets.tokens.is_none() {
            missing.push("tokens.txt".to_string());
        }
    }
    serde_json::json!({
        "enabled": config.enabled,
        "engine": config.engine,
        "serverUrl": config.server_url,
        "sampleSteps": config.sample_steps,
        "textLang": config.text_lang,
        "modelDir": zv_dir.display().to_string(),
        "modelFiles": 0,
        "device": config.device,
        "autoStart": config.auto_start,
        "githubUrl": config.github_url,
        "hfUrl": config.hf_url,
        "referenceAudio": config.reference_audio,
        "referenceText": config.reference_text,
        "numSteps": config.num_steps,
        "numThreads": config.num_threads,
        "speed": round2(config.speed),
        "volume": round2(config.volume),
        "assetsReady": assets_ready,
        "serverReady": server_ready,
        "assetDir": zv_dir.display().to_string(),
        "archiveReady": archive.is_some(),
        "archivePath": archive
            .as_ref()
            .map(|a| a.path.display().to_string())
            .unwrap_or_default(),
        "archiveName": archive.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
        "archiveBytes": archive.as_ref().map(|a| a.bytes).unwrap_or(0),
        "extractRunning": extracting,
        "extractName": extract_name,
        "extractTotalBytes": extract_total,
        "extractBytes": extract_done,
        "extractError": extract_error.unwrap_or_default(),
        "missingAssets": missing,
        "speedMin": SPEED_MIN,
        "speedMax": SPEED_MAX,
        "volumeMin": VOLUME_MIN,
        "volumeMax": VOLUME_MAX,
        "reason": reason,
        "reasonText": reason_text,
        "canSpeak": can_speak,
        "path": config_path(root).display().to_string(),
    })
    .to_string()
}

/// 给面板的状态：配置 + 运行包/模型体检 + **一句人话的原因**。
///
/// 三个引擎各走一条腿：ZipVoice（无头 CLI）/ Edge（免下载）/ GPT-SoVITS（HTTP 服务）。
pub fn status_json(root: &Path) -> String {
    let config = load(root);
    if config.engine == ENGINE_ZIPVOICE {
        return zipvoice_status_json(root, &config);
    }
    if config.engine == "edge-tts" {
        return edge_status_json(root, &config);
    }
    let gsv_dir = model_dir(root, &config);
    let model_files = count_gguf(&gsv_dir, 4);
    let model_ready = find_launcher(&gsv_dir, 4).is_some() && model_files > 0;
    // 非阻塞（P2）：UI 线程每次读状态都会走到这里，不能同步做 TCP 探测。
    // 缓存过期时由后台线程刷新，本次先用上一次的结论（见 `server_ready_cached`）。
    let server_ready = server_ready_cached(&config.server_url);
    let reference_file_ready =
        !config.reference_audio.is_empty() && Path::new(&config.reference_audio).is_file();
    // 运行包还没就绪时，扫一遍 gsv 目录下的本地完整 `.zip`（体积 + EOCD 尾标记）。
    let archive = if model_ready {
        None
    } else {
        find_archive(&gsv_dir)
    };
    let (extracting, extract_name, extract_total, extract_done, extract_error) = extract_snapshot();
    let (reason, reason_text) = if !model_ready {
        (
            "model_missing",
            format!(
                "资产目录里没找到运行包或模型：{}。点 GitHub / HuggingFace 下载并解压到这里。",
                gsv_dir.display()
            ),
        )
    } else if !server_ready {
        (
            "gsv_server_unreachable",
            format!(
                "GPT-SoVITS 服务未连通（{}）。打开桌宠会自动启动；也可点「启动服务」重试。",
                config.server_url
            ),
        )
    } else if config.reference_audio.is_empty() {
        (
            "no_reference",
            "服务已连通，但还没导入参考音色（3~10 秒录音 + 对应的那句话）。".to_string(),
        )
    } else if !reference_file_ready {
        (
            "reference_missing",
            format!("参考音频文件不存在：{}", config.reference_audio),
        )
    } else if config.reference_text.is_empty() {
        (
            "no_reference_text",
            "请填写参考录音里说的那句话（prompt_text，GPT-SoVITS 必需）。".to_string(),
        )
    } else {
        ("ready", "GPT-SoVITS 已就绪，可以试听。".to_string())
    };
    let can_speak = config.enabled
        && model_ready
        && server_ready
        && reference_file_ready
        && !config.reference_text.is_empty();
    serde_json::json!({
        "enabled": config.enabled,
        "engine": config.engine,
        "serverUrl": config.server_url,
        "sampleSteps": config.sample_steps,
        "textLang": config.text_lang,
        "modelDir": gsv_dir.display().to_string(),
        "modelFiles": model_files,
        "device": config.device,
        "autoStart": config.auto_start,
        "githubUrl": config.github_url,
        "hfUrl": config.hf_url,
        "referenceAudio": config.reference_audio,
        "referenceText": config.reference_text,
        "numSteps": config.num_steps,
        "numThreads": config.num_threads,
        "speed": round2(config.speed),
        "volume": round2(config.volume),
        "assetsReady": model_ready,
        "serverReady": server_ready,
        "assetDir": gsv_dir.display().to_string(),
        "archiveReady": archive.is_some(),
        "archivePath": archive
            .as_ref()
            .map(|a| a.path.display().to_string())
            .unwrap_or_default(),
        "archiveName": archive.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
        "archiveBytes": archive.as_ref().map(|a| a.bytes).unwrap_or(0),
        "extractRunning": extracting,
        "extractName": extract_name,
        "extractTotalBytes": extract_total,
        "extractBytes": extract_done,
        "extractError": extract_error.unwrap_or_default(),
        "missingAssets": if !model_ready {
            vec![format!(
                "{} 下缺少 gsv_server/Start 脚本或 .gguf 模型",
                gsv_dir.display()
            )]
        } else if !server_ready {
            vec!["gsv_server (HTTP 未连通)".to_string()]
        } else {
            Vec::<String>::new()
        },
        "speedMin": SPEED_MIN,
        "speedMax": SPEED_MAX,
        "volumeMin": VOLUME_MIN,
        "volumeMax": VOLUME_MAX,
        "reason": reason,
        "reasonText": reason_text,
        "canSpeak": can_speak,
        "path": config_path(root).display().to_string(),
    })
    .to_string()
}
