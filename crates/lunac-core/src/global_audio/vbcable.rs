//! VB-Cable 驱动包下载 / 缓存 / 解压 / UAC 提权安装。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

/// VB-Cable 的依赖缓存目录：Lunac 安装目录下的 `<root>/cache/vbcable`。
pub(super) fn vbcable_cache_dir(root: &Path) -> PathBuf {
    root.join("cache").join("vbcable")
}

pub(super) fn vbcable_zip_path(dir: &Path) -> PathBuf {
    dir.join(VBCABLE_ZIP)
}

pub(super) fn vbcable_extract_dir(dir: &Path) -> PathBuf {
    dir.join("extracted")
}

/// 解压目录里的安装器（缓存命中的判据就是这个文件非空）。
pub(super) fn vbcable_cached_installer(dir: &Path) -> PathBuf {
    vbcable_extract_dir(dir).join("VBCABLE_Setup_x64.exe")
}

/// 缓存状态：先看解压好的安装器，再看驱动包，最后才需要下载。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VbCableCacheState {
    /// 解压好的安装器已在：跳过下载与解压，直接安装。
    ReadyToInstall,
    /// 驱动包已在且是有效 zip：跳过下载，直接解压。
    ReadyToExtract,
    /// 缓存里没有可用文件：正常下载。
    NeedDownload,
}

pub(super) fn file_non_empty(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

/// 驱动包是否像一份完整的 zip（体积 + `PK\x03\x04` 魔数双判据）。
///
/// 只看存在性不够：上次下载中断留下的半截文件、代理返回的错误页都能是「非空文件」，
/// 直接当缓存复用会让解压稳定失败、且用户永远走不到重新下载。
pub(super) fn is_valid_cached_zip(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() <= MIN_CACHED_ZIP_BYTES {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && magic == [0x50, 0x4b, 0x03, 0x04]
}

/// 纯函数式规划：命中缓存就跳过对应的网络 / 解压步骤（便于单测）。
pub(super) fn plan_cached_install(dir: &Path) -> VbCableCacheState {
    if file_non_empty(&vbcable_cached_installer(dir)) {
        VbCableCacheState::ReadyToInstall
    } else if is_valid_cached_zip(&vbcable_zip_path(dir)) {
        VbCableCacheState::ReadyToExtract
    } else {
        VbCableCacheState::NeedDownload
    }
}

/// 跳过下载时把进度条直接顶到 100%，避免界面停在 0% 让人以为卡住。
pub(super) fn mark_cached_bytes(path: &Path, stage: &str) {
    let bytes = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    with_progress(|progress| {
        progress.active = true;
        progress.stage = stage.to_string();
        progress.file_name = VBCABLE_ZIP.to_string();
        progress.downloaded_bytes = bytes;
        progress.total_bytes = bytes;
        progress.percent = 100.0;
        progress.speed_bytes_per_sec = 0;
        progress.error = None;
    });
}

pub(super) struct DownloadState {
    pub(super) progress: VbCableDownloadProgress,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) handle: Option<std::thread::JoinHandle<()>>,
}

impl Default for DownloadState {
    fn default() -> Self {
        Self {
            progress: VbCableDownloadProgress::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }
}

pub(super) static DOWNLOAD: Mutex<Option<DownloadState>> = Mutex::new(None);

pub(super) fn with_progress(update: impl FnOnce(&mut VbCableDownloadProgress)) {
    if let Ok(mut guard) = DOWNLOAD.lock() {
        let state = guard.get_or_insert_with(DownloadState::default);
        update(&mut state.progress);
    }
}

pub(super) fn set_stage(stage: &str) {
    with_progress(|progress| {
        progress.stage = stage.to_string();
    });
}

pub(super) enum DownloadError {
    Cancelled,
    Failed(String),
}

/// 启动流式下载（幂等：已在下载就返回 `false`，不起第二条线程）。
pub fn start_vbcable_download(root: &Path) -> bool {
    let Ok(mut guard) = DOWNLOAD.lock() else {
        return false;
    };
    if let Some(previous) = guard.take() {
        if previous.progress.active {
            *guard = Some(previous);
            return false;
        }
        if let Some(handle) = previous.handle {
            let _ = handle.join();
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    // 缓存命中时一开始就显示真实的下一阶段（安装 / 解压），而不是假装从 downloading 起步。
    let stage = match plan_cached_install(&vbcable_cache_dir(root)) {
        VbCableCacheState::ReadyToInstall => STAGE_INSTALLING,
        VbCableCacheState::ReadyToExtract => STAGE_EXTRACTING,
        VbCableCacheState::NeedDownload => STAGE_DOWNLOADING,
    };
    let progress = VbCableDownloadProgress {
        active: true,
        stage: stage.to_string(),
        file_name: VBCABLE_ZIP.to_string(),
        ..VbCableDownloadProgress::default()
    };
    let root = root.to_path_buf();
    let thread_cancel = cancel.clone();
    let spawned = std::thread::Builder::new()
        .name("lunac-vbcable-download".to_string())
        .spawn(move || run_download(&root, thread_cancel));
    match spawned {
        Ok(handle) => {
            *guard = Some(DownloadState {
                progress,
                cancel,
                handle: Some(handle),
            });
            true
        }
        Err(e) => {
            *guard = Some(DownloadState {
                progress: VbCableDownloadProgress {
                    active: false,
                    stage: STAGE_ERROR.to_string(),
                    file_name: VBCABLE_ZIP.to_string(),
                    error: Some(format!("起下载线程失败：{e}")),
                    ..VbCableDownloadProgress::default()
                },
                cancel,
                handle: None,
            });
            false
        }
    }
}

/// 当前下载进度（附带一次现场 VB-Cable 探测结果）。
pub fn download_progress(_root: &Path) -> VbCableDownloadProgress {
    let mut progress = DOWNLOAD
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|state| state.progress.clone()))
        .unwrap_or_default();
    progress.vbcable_installed = vbcable_installed();
    progress
}

/// 立即取消：只置位（线程每个 chunk 都会看），不阻塞调用方。
pub fn cancel_vbcable_download() -> bool {
    if let Ok(mut guard) = DOWNLOAD.lock() {
        let state = guard.get_or_insert_with(DownloadState::default);
        state.cancel.store(true, Ordering::SeqCst);
        if !state.progress.active
            && state.progress.stage != STAGE_COMPLETED
            && state.progress.stage != STAGE_ERROR
        {
            state.progress.stage = STAGE_CANCELLED.to_string();
            state.progress.error = None;
        }
    }
    true
}

pub(super) fn run_download(root: &Path, cancel: Arc<AtomicBool>) {
    let dir = vbcable_cache_dir(root);
    let _ = std::fs::create_dir_all(&dir);
    let part_path = dir.join(format!("{VBCABLE_ZIP}.part"));

    match download_and_install(&dir, &cancel) {
        Ok(()) => {
            // 安装器跑完再探测一次：用户取消 UAC / 需要重启时界面必须看到真实状态。
            let installed = vbcable_installed();
            with_progress(|progress| {
                progress.active = false;
                progress.stage = STAGE_COMPLETED.to_string();
                progress.percent = 100.0;
                progress.speed_bytes_per_sec = 0;
                progress.vbcable_installed = installed;
                progress.error = if installed {
                    None
                } else {
                    Some(
                        "安装程序已结束，但仍未检测到 VB-Cable 设备：请重启后再试；\
                         如果刚才取消了 UAC 授权，请重新安装并在弹窗里选择“是”"
                            .to_string(),
                    )
                };
            });
        }
        Err(DownloadError::Cancelled) => {
            let _ = std::fs::remove_file(&part_path);
            let installed = vbcable_installed();
            with_progress(|progress| {
                progress.active = false;
                progress.stage = STAGE_CANCELLED.to_string();
                progress.speed_bytes_per_sec = 0;
                progress.vbcable_installed = installed;
                progress.error = None;
            });
        }
        Err(DownloadError::Failed(message)) => {
            let _ = std::fs::remove_file(&part_path);
            with_progress(|progress| {
                progress.active = false;
                progress.stage = STAGE_ERROR.to_string();
                progress.speed_bytes_per_sec = 0;
                progress.error = Some(message);
            });
        }
    }
}

pub(super) fn download_and_install(dir: &Path, cancel: &Arc<AtomicBool>) -> Result<(), DownloadError> {
    let final_path = vbcable_zip_path(dir);
    let part_path = dir.join(format!("{VBCABLE_ZIP}.part"));
    let extracted = vbcable_extract_dir(dir);
    let plan = plan_cached_install(dir);

    match plan {
        VbCableCacheState::ReadyToInstall => {
            // 解压结果已复用：不下载、不解压，直接进 installing。
            mark_cached_bytes(&vbcable_cached_installer(dir), STAGE_INSTALLING);
        }
        VbCableCacheState::ReadyToExtract => {
            // 驱动包已复用：不下载，直接进 extracting。
            mark_cached_bytes(&final_path, STAGE_EXTRACTING);
        }
        VbCableCacheState::NeedDownload => {
            download_zip(&final_path, &part_path, cancel)?;
        }
    }

    if plan != VbCableCacheState::ReadyToInstall {
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadError::Cancelled);
        }
        set_stage(STAGE_EXTRACTING);
        extract_package(&final_path, &extracted)?;
    }

    if cancel.load(Ordering::SeqCst) {
        return Err(DownloadError::Cancelled);
    }

    set_stage(STAGE_INSTALLING);
    let installer = find_installer(&extracted).ok_or_else(|| {
        DownloadError::Failed(
            "解压后找不到 VBCABLE_Setup_x64.exe，请删除 cache/vbcable 后重试".to_string(),
        )
    })?;
    run_installer(&installer)?;

    if cancel.load(Ordering::SeqCst) {
        return Err(DownloadError::Cancelled);
    }
    Ok(())
}

/// 流式下载驱动包到 `<root>/cache/vbcable/VBCABLE_Driver_Pack45.zip`。
pub(super) fn download_zip(
    final_path: &Path,
    part_path: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), DownloadError> {
    let _ = std::fs::remove_file(part_path);
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(180))
        .user_agent("lunac-daemon/2.0")
        .build()
        .map_err(|e| DownloadError::Failed(format!("创建下载客户端失败：{e}")))?;
    let mut response = client
        .get(VBCABLE_URL)
        .send()
        .and_then(|response| response.error_for_status())
        .map_err(|e| DownloadError::Failed(format!("下载 VB-Cable 驱动包失败：{e}")))?;
    let total = response.content_length().unwrap_or(0);
    with_progress(|progress| {
        progress.active = true;
        progress.stage = STAGE_DOWNLOADING.to_string();
        progress.file_name = VBCABLE_ZIP.to_string();
        progress.downloaded_bytes = 0;
        progress.total_bytes = total;
        progress.percent = 0.0;
        progress.speed_bytes_per_sec = 0;
        progress.error = None;
    });

    let mut file = std::fs::File::create(part_path)
        .map_err(|e| DownloadError::Failed(format!("建不了临时文件：{e}")))?;
    let mut buffer = vec![0u8; DOWNLOAD_CHUNK];
    let mut downloaded: u64 = 0;
    let mut speed: u64 = 0;
    let mut last_time = Instant::now();
    let mut last_bytes: u64 = 0;

    loop {
        // 每个 chunk 都看一次取消位（包括读之前 —— 别再多等一个网络往返）。
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadError::Cancelled);
        }
        let read = match response.read(&mut buffer) {
            Ok(read) => read,
            Err(e) => return Err(DownloadError::Failed(format!("读取下载流失败：{e}"))),
        };
        if read == 0 {
            break;
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadError::Cancelled);
        }
        file.write_all(&buffer[..read])
            .map_err(|e| DownloadError::Failed(format!("写临时文件失败：{e}")))?;
        downloaded += read as u64;

        let now = Instant::now();
        let elapsed = now.duration_since(last_time).as_secs_f64();
        if elapsed >= 0.25 {
            speed = ((downloaded - last_bytes) as f64 / elapsed).round() as u64;
            last_time = now;
            last_bytes = downloaded;
        }
        let percent = if total > 0 {
            (downloaded.min(total) as f64 / total as f64 * 100.0) as f32
        } else {
            0.0
        };
        with_progress(|progress| {
            progress.downloaded_bytes = downloaded;
            progress.total_bytes = total;
            progress.percent = percent;
            progress.speed_bytes_per_sec = speed;
        });
    }

    if cancel.load(Ordering::SeqCst) {
        return Err(DownloadError::Cancelled);
    }
    if let Err(e) = file.flush() {
        return Err(DownloadError::Failed(format!("刷新临时文件失败：{e}")));
    }
    drop(file);
    if total > 0 && downloaded < total {
        return Err(DownloadError::Failed(format!(
            "下载提前结束（{downloaded}/{total} 字节）"
        )));
    }
    if final_path.exists() {
        let _ = std::fs::remove_file(final_path);
    }
    std::fs::rename(part_path, final_path)
        .map_err(|e| DownloadError::Failed(format!("收尾下载文件失败：{e}")))?;
    Ok(())
}

/// 解压驱动包到 `<root>/cache/vbcable/extracted/`（失败即清掉半截目录）。
pub(super) fn extract_package(zip: &Path, extracted: &Path) -> Result<(), DownloadError> {
    let _ = std::fs::remove_dir_all(extracted);
    std::fs::create_dir_all(extracted)
        .map_err(|e| DownloadError::Failed(format!("建解压目录失败：{e}")))?;
    let archive = std::fs::File::open(zip)
        .map_err(|e| DownloadError::Failed(format!("打开下载包失败：{e}")))?;
    crate::plugin_market::extract_zip(
        std::io::BufReader::new(archive),
        extracted,
        EXTRACT_MAX_BYTES,
        EXTRACT_MAX_ENTRIES,
    )
    .map_err(|e| DownloadError::Failed(format!("解压 VB-Cable 驱动包失败：{e}")))
}

/// 驱动包里的安装器（顶层优先，其次最多下探两层目录）。
pub(super) fn find_installer(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("VBCABLE_Setup_x64.exe");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let candidate = path.join("VBCABLE_Setup_x64.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
        if let Ok(children) = std::fs::read_dir(&path) {
            for child in children.flatten() {
                let child_path = child.path();
                if child_path.is_dir() {
                    let nested = child_path.join("VBCABLE_Setup_x64.exe");
                    if nested.is_file() {
                        return Some(nested);
                    }
                }
            }
        }
    }
    None
}

/// 以管理员权限跑安装器：`CREATE_NO_WINDOW` 保证不闪控制台；3010（需要重启）也算成功。
///
/// **不能**直接 `Command::new(path)`：VB-Cable 的安装器带 `requestedExecutionLevel`
/// 才能装驱动，未提权启动会立刻失败为 `os error 740`（`ERROR_ELEVATION_REQUIRED`）。
/// 这里交给 PowerShell 的 `Start-Process -Verb RunAs -Wait`：Windows 自己弹 UAC，
/// 提权后的安装器正常跑；宿主 powershell 进程仍带 `CREATE_NO_WINDOW`，不会闪黑框。
#[cfg(windows)]
pub(super) fn run_installer(path: &Path) -> Result<(), DownloadError> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    /// `ERROR_CANCELLED`：用户在 UAC 弹窗点了「否」。
    const ERROR_CANCELLED: i32 = 1223;

    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    // 路径经环境变量传入，避免把 Windows 路径拼进 PowerShell 字面量时的引号 / 转义问题。
    let script = concat!(
        "$ErrorActionPreference = 'Stop'\n",
        "try {\n",
        "  $proc = Start-Process -FilePath $env:LUNAC_VBCABLE_INSTALLER ",
        "-WorkingDirectory $env:LUNAC_VBCABLE_DIR -Verb RunAs -PassThru -Wait\n",
        "  exit $proc.ExitCode\n",
        "} catch {\n",
        "  [Console]::Error.WriteLine($_.Exception.Message)\n",
        "  exit 1223\n",
        "}\n",
    );
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .env("LUNAC_VBCABLE_INSTALLER", path.as_os_str())
        .env("LUNAC_VBCABLE_DIR", dir.as_os_str())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| {
            DownloadError::Failed(format!("启动 VB-Cable 安装程序（UAC 提权）失败：{e}"))
        })?;

    let code = output.status.code();
    if output.status.success() || code == Some(3010) {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let lower = stderr.to_ascii_lowercase();
    if code == Some(ERROR_CANCELLED)
        || lower.contains("cancel")
        || stderr.contains("取消")
        || stderr.contains("拒绝")
    {
        return Err(DownloadError::Failed(
            "已取消管理员授权：VB-Cable 驱动需要 UAC 提权，请重新安装并在弹窗里选择“是”"
                .to_string(),
        ));
    }
    Err(DownloadError::Failed(format!(
        "VB-Cable 安装程序退出码 {code:?}：{stderr}"
    )))
}

#[cfg(not(windows))]
pub(super) fn run_installer(path: &Path) -> Result<(), DownloadError> {
    let mut command = std::process::Command::new(path);
    if let Some(parent) = path.parent() {
        command.current_dir(parent);
    }
    let status = command
        .status()
        .map_err(|e| DownloadError::Failed(format!("启动 VB-Cable 安装程序失败：{e}")))?;
    if status.success() || status.code() == Some(3010) {
        return Ok(());
    }
    Err(DownloadError::Failed(format!(
        "VB-Cable 安装程序退出码 {:?}",
        status.code()
    )))
}
