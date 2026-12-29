use super::*;

/// 有效运行包的最小体积：低于 100 MB 的 `.zip` 基本都是中断下载的残片。
pub(super) const ARCHIVE_MIN_BYTES: u64 = 100 * 1024 * 1024;
/// ZipVoice 的阈值比 GSV 低很多：`sherpa-onnx` 的 Windows 运行库
/// （`sherpa-onnx-v1.13.8-win-x64-shared-MD-Release.tar.bz2`）只有 ~20 MB，
/// 用 100 MB 的阈值会把它当成残片过滤掉。
pub(super) const ZIPVOICE_ARCHIVE_MIN_BYTES: u64 = 10 * 1024 * 1024;
/// ZIP 中央目录尾标记（EOCD）。
pub(super) const EOCD_SIGNATURE: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
/// 从文件尾回溯的窗口：ZIP 注释最长 64 KB，EOCD 必落在这段里。
pub(super) const EOCD_WINDOW: u64 = 64 * 1024;

/// 目录里扫到的完整 `.zip`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceArchive {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

/// 末尾 64 KB 内是否有 EOCD 尾标记（`u64` 偏移，> 2 GB 的大包也能定位）。
pub(super) fn has_eocd(path: &Path, size: u64) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let window = EOCD_WINDOW.min(size);
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if file.seek(SeekFrom::Start(size - window)).is_err() {
        return false;
    }
    let mut buf = vec![0u8; window as usize];
    let mut read = 0usize;
    while read < buf.len() {
        match file.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(_) => return false,
        }
    }
    buf[..read]
        .windows(EOCD_SIGNATURE.len())
        .any(|w| w == EOCD_SIGNATURE)
}

/// 扫描 `dir` 下的 `*.zip`：体积 > 100 MB 且带 EOCD 尾标记才算完整包，多个候选取最大。
pub fn find_archive(dir: &Path) -> Option<VoiceArchive> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<VoiceArchive> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_zip = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
        if !is_zip {
            continue;
        }
        let Ok(meta) = path.metadata() else {
            continue;
        };
        let bytes = meta.len();
        if bytes <= ARCHIVE_MIN_BYTES || !has_eocd(&path, bytes) {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let candidate = VoiceArchive { path, name, bytes };
        let larger = best.as_ref().is_none_or(|cur| candidate.bytes > cur.bytes);
        if larger {
            best = Some(candidate);
        }
    }
    best
}

/// 扫描 `dir` 下的本地 ZipVoice 语音包：`.zip` 要带 EOCD 尾标记，`.tar.bz2`
/// （sherpa-onnx releases 的原始格式）要带 `BZh` 魔数；两者都要求体积 > 10 MB（残片不算）。
pub fn find_zipvoice_archive(dir: &Path) -> Option<VoiceArchive> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<VoiceArchive> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let lower = file_name_lower(&path);
        let is_zip = lower.ends_with(".zip");
        let is_tar_bz2 = lower.ends_with(".tar.bz2")
            || lower.ends_with(".tbz2")
            || lower.ends_with(".tbz");
        if !is_zip && !is_tar_bz2 {
            continue;
        }
        let Ok(meta) = path.metadata() else {
            continue;
        };
        let bytes = meta.len();
        if bytes <= ZIPVOICE_ARCHIVE_MIN_BYTES {
            continue;
        }
        let complete = if is_zip {
            has_eocd(&path, bytes)
        } else {
            has_bz2_magic(&path)
        };
        if !complete {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let candidate = VoiceArchive { path, name, bytes };
        let larger = best.as_ref().is_none_or(|cur| candidate.bytes > cur.bytes);
        if larger {
            best = Some(candidate);
        }
    }
    best
}

/// bzip2 文件头魔数 `BZh`（`BZh9` = 900k block size）。
pub(super) fn has_bz2_magic(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 3];
    file.read_exact(&mut head).is_ok() && &head == b"BZh"
}

/// `.tar.bz2` / `.tbz2` / `.tbz`：ZipVoice 语音包的格式。
pub(super) fn is_tar_bz2(path: &Path) -> bool {
    let lower = file_name_lower(path);
    lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") || lower.ends_with(".tbz")
}

/// 用系统 `tar.exe`（Windows 10 1803+ 自带 bsdtar，支持 bzip2）解压 `.tar.bz2`。
pub(super) fn extract_tar_bz2(archive: &Path, dest: &Path) -> Result<(), String> {
    let mut command = Command::new("tar");
    command
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let status = command
        .status()
        .map_err(|e| format!("启动 tar 解压失败：{e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("tar 解压失败（退出码 {status}）"))
    }
}

/// 后台解压任务（同一时间只跑一个）。
#[derive(Clone, Default)]
pub(super) struct ExtractJob {
    running: bool,
    name: String,
    total_bytes: u64,
    done_bytes: u64,
    error: Option<String>,
}

pub(super) fn extract_job() -> &'static Mutex<Option<ExtractJob>> {
    static JOB: OnceLock<Mutex<Option<ExtractJob>>> = OnceLock::new();
    JOB.get_or_init(|| Mutex::new(None))
}

/// 递归统计目录体积（解压进度用；只在任务运行期间调用）。
pub(super) fn dir_bytes(dir: &Path, depth: u8) -> u64 {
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
            total += dir_bytes(&path, depth - 1);
        } else if let Ok(meta) = path.metadata() {
            total += meta.len();
        }
    }
    total
}

/// 后台流式解压大包到 `dest`（16 GiB / 20000 条目上限，足够覆盖 GSV.CPP）。
///
/// 立即返回；进度由 [`status_json`] 的 `extractRunning` / `extractBytes` 回传。
pub fn start_extract(archive: &Path, dest: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(archive).map_err(|e| format!("读取压缩包失败：{e}"))?;
    if !meta.is_file() {
        return Err("所选压缩包文件不存在".to_string());
    }
    {
        let mut guard = extract_job().lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|job| job.running) {
            return Err("已有解压任务在运行，请稍候".to_string());
        }
        *guard = Some(ExtractJob {
            running: true,
            name: archive
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            total_bytes: meta.len(),
            done_bytes: 0,
            error: None,
        });
    }
    let archive = archive.to_path_buf();
    let dest = dest.to_path_buf();
    std::thread::spawn(move || {
        let worker_dest = dest.clone();
        let worker = std::thread::spawn(move || -> Result<(), String> {
            // ZipVoice 语音包是 `.tar.bz2`（sherpa-onnx releases 原始格式），
            // zip 解压器吃不了：交给系统 `tar.exe`。
            if is_tar_bz2(&archive) {
                return extract_tar_bz2(&archive, &worker_dest);
            }
            let file = std::fs::File::open(&archive)
                .map_err(|e| format!("打开压缩包失败：{e}"))?;
            crate::plugin_market::extract_zip(
                std::io::BufReader::new(file),
                &worker_dest,
                crate::plugin_market::MAX_DEP_EXTRACT_BYTES,
                crate::plugin_market::MAX_DEP_EXTRACT_ENTRIES,
            )
        });
        // 解压期间每 500 ms 量一次目标目录体积，给状态端点报进度。
        while !worker.is_finished() {
            std::thread::sleep(Duration::from_millis(500));
            let done = dir_bytes(&dest, 6);
            if let Some(job) = extract_job()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
            {
                job.done_bytes = done;
            }
        }
        let result = worker
            .join()
            .unwrap_or_else(|_| Err("解压线程异常退出".to_string()));
        let mut guard = extract_job().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = guard.as_mut() {
            job.running = false;
            job.error = result.err();
        }
    });
    Ok(())
}

/// 当前解压任务快照 `(running, name, totalBytes, doneBytes, error)`。
pub(super) fn extract_snapshot() -> (bool, String, u64, u64, Option<String>) {
    let guard = extract_job().lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(job) => (
            job.running,
            job.name.clone(),
            job.total_bytes,
            job.done_bytes,
            job.error.clone(),
        ),
        None => (false, String::new(), 0, 0, None),
    }
}
