//! `download_hub` 的网络实现：8 线程 HTTP Range 并发分片 + 单流降级。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use super::{current_speed, set_progress, update_entry};

pub(super) const CANCEL_MARK: &str = "__lunac_cancelled__";
const THREADS: u64 = 8;
const CHUNK: usize = 32 * 1024;

/// 暂停时把条目状态切到 `paused`、速度清零，并按 150ms 轻量休眠等到继续或取消。
fn wait_if_paused(
    id: &str,
    pause: &Arc<AtomicBool>,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    if !pause.load(Ordering::SeqCst) {
        return Ok(());
    }
    update_entry(id, |entry| {
        entry.state = "paused".to_string();
        entry.speed_bytes_per_sec = 0;
    });
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(CANCEL_MARK.to_string());
        }
        if !pause.load(Ordering::SeqCst) {
            update_entry(id, |entry| {
                entry.state = "downloading".to_string();
            });
            return Ok(());
        }
        thread::sleep(Duration::from_millis(150));
    }
}

fn content_range_total(resp: &reqwest::blocking::Response) -> Option<u64> {
    let raw = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())?;
    raw.rsplit('/').next()?.trim().parse::<u64>().ok()
}

fn build_client(url: &str) -> Result<reqwest::blocking::Client, String> {
    let loopback = url::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| {
                h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "::1"
            })
        })
        .unwrap_or(false);
    let mut builder = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .user_agent("lunac-download/2.0")
        .redirect(reqwest::redirect::Policy::limited(10));
    // 不调用 no_proxy()：默认继承系统 / 环境代理；回环地址单独直连。
    if loopback {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| format!("创建下载客户端失败：{e}"))
}

/// 针对中国大陆 / 弱网环境的透明多源镜像候选链：
/// - `huggingface.co` 失败时自动切换 `hf-mirror.com`；
/// - `github.com` / `raw.githubusercontent.com` / `objects.githubusercontent.com` 失败时依次尝试国内多镜像池。
pub(super) fn mirror_candidate_urls(url: &str) -> Vec<String> {
    let mut list = vec![url.to_string()];
    if url.starts_with("https://huggingface.co/") {
        list.push(url.replacen("https://huggingface.co/", "https://hf-mirror.com/", 1));
    } else if url.starts_with("https://github.com/")
        || url.starts_with("https://raw.githubusercontent.com/")
        || url.starts_with("https://objects.githubusercontent.com/")
    {
        list.push(format!("https://ghfast.top/{url}"));
        list.push(format!("https://gh-proxy.com/{url}"));
        list.push(format!("https://mirror.ghproxy.com/{url}"));
    }
    list
}

fn run_single_candidate(
    id: &str,
    url: &str,
    part: &Path,
    save: &Path,
    cancel: &Arc<AtomicBool>,
    pause: &Arc<AtomicBool>,
) -> Result<(), String> {
    let client = build_client(url)?;
    let mut ranges = false;
    let mut total = 0u64;
    if let Ok(head) = client.head(url).send() {
        if head.status().is_success() {
            ranges = head
                .headers()
                .get(reqwest::header::ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.to_ascii_lowercase().contains("bytes"))
                .unwrap_or(false);
            total = head.content_length().unwrap_or(0);
        }
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(CANCEL_MARK.to_string());
    }
    if ranges && total > 0 {
        download_ranged(&client, id, url, part, total, cancel, pause)?;
    } else {
        download_single(&client, id, url, part, cancel, pause)?;
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(CANCEL_MARK.to_string());
    }
    if save.exists() {
        let _ = fs::remove_file(save);
    }
    fs::rename(part, save).map_err(|e| format!("收尾下载文件失败：{e}"))
}

pub(super) fn run_download(
    id: &str,
    url: &str,
    part: &Path,
    save: &Path,
    cancel: &Arc<AtomicBool>,
    pause: &Arc<AtomicBool>,
) -> Result<(), String> {
    let candidates = mirror_candidate_urls(url);
    let mut last_err = String::new();
    for (idx, candidate) in candidates.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            return Err(CANCEL_MARK.to_string());
        }
        match run_single_candidate(id, candidate, part, save, cancel, pause) {
            Ok(()) => return Ok(()),
            Err(err) if err == CANCEL_MARK => return Err(err),
            Err(err) => {
                last_err = if idx == 0 {
                    err
                } else {
                    format!("{last_err} | 镜像#{idx}: {err}")
                };
            }
        }
    }
    Err(last_err)
}

fn download_ranged(
    client: &reqwest::blocking::Client,
    id: &str,
    url: &str,
    part: &Path,
    total: u64,
    cancel: &Arc<AtomicBool>,
    pause: &Arc<AtomicBool>,
) -> Result<(), String> {
    if let Some(parent) = part.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建下载目录失败：{e}"))?;
    }
    let _ = fs::remove_file(part);
    let file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(part)
        .map_err(|e| format!("创建临时文件失败：{e}"))?;
    file.set_len(total)
        .map_err(|e| format!("预分配文件失败：{e}"))?;
    drop(file);
    let received = Arc::new(AtomicU64::new(0));
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let workers = THREADS.min(total.max(1)) as usize;
    let base = total / workers as u64;
    let rem = total % workers as u64;
    for index in 0..workers {
        let start = index as u64 * base + (index as u64).min(rem);
        let len = base + if (index as u64) < rem { 1 } else { 0 };
        if len == 0 {
            let _ = tx.send(Ok(()));
            continue;
        }
        let end = start + len - 1;
        let client = client.clone();
        let url = url.to_string();
        let part = part.to_path_buf();
        let cancel = Arc::clone(cancel);
        let pause = Arc::clone(pause);
        let id = id.to_string();
        let received = Arc::clone(&received);
        let tx = tx.clone();
        thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let mut file = OpenOptions::new()
                    .write(true)
                    .open(&part)
                    .map_err(|e| format!("打开临时文件失败：{e}"))?;
                let mut buffer = vec![0u8; CHUNK];
                let mut position = start;
                let mut response: Option<reqwest::blocking::Response> = None;
                let mut retries = 0u32;
                while position <= end {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(CANCEL_MARK.to_string());
                    }
                    wait_if_paused(&id, &pause, &cancel)?;
                    if response.is_none() {
                        let resp = client
                            .get(&url)
                            .header(reqwest::header::RANGE, format!("bytes={position}-{end}"))
                            .header(reqwest::header::ACCEPT_ENCODING, "identity")
                            .send()
                            .map_err(|e| format!("分片下载失败：{e}"))?;
                        if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                            return Err(format!(
                                "服务器拒绝范围请求（HTTP {}）",
                                resp.status().as_u16()
                            ));
                        }
                        response = Some(resp);
                    }
                    let want = ((end - position + 1) as usize).min(buffer.len());
                    let read_result = response
                        .as_mut()
                        .expect("response")
                        .read(&mut buffer[..want]);
                    let read = match read_result {
                        Ok(0) => {
                            response = None;
                            retries += 1;
                            if retries > 5 {
                                return Err("分片提前结束".to_string());
                            }
                            continue;
                        }
                        Ok(n) => n,
                        Err(e) => {
                            // 连接断开（含暂停期间被对端超时断开）：恢复后按已落盘位置
                            // 重新发 Range 续传。
                            response = None;
                            retries += 1;
                            if retries > 5 {
                                return Err(format!("读取分片失败：{e}"));
                            }
                            continue;
                        }
                    };
                    if read == 0 {
                        return Err("分片提前结束".to_string());
                    }
                    write_at(&mut file, &buffer[..read], position)
                        .map_err(|e| format!("写入分片失败：{e}"))?;
                    position += read as u64;
                    retries = 0;
                    received.fetch_add(read as u64, Ordering::Relaxed);
                }
                Ok(())
            })();
            let _ = tx.send(result);
        });
    }
    drop(tx);
    let mut remaining = workers;
    let mut first_error: Option<String> = None;
    let mut started = Instant::now();
    let mut last_bytes = 0u64;
    while remaining > 0 {
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(Ok(())) => remaining -= 1,
            Ok(Err(message)) => {
                if message != CANCEL_MARK && first_error.is_none() {
                    first_error = Some(message);
                }
                remaining -= 1;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        let bytes = received.load(Ordering::Relaxed);
        let elapsed = started.elapsed().as_secs_f64();
        let speed = if pause.load(Ordering::SeqCst) {
            started = Instant::now();
            last_bytes = bytes;
            0
        } else if elapsed >= 0.2 {
            let instant = ((bytes.saturating_sub(last_bytes)) as f64 / elapsed).round() as u64;
            started = Instant::now();
            last_bytes = bytes;
            instant
        } else {
            current_speed(id)
        };
        set_progress(id, bytes, total, speed);
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(CANCEL_MARK.to_string());
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    Ok(())
}

fn download_single(
    client: &reqwest::blocking::Client,
    id: &str,
    url: &str,
    part: &Path,
    cancel: &Arc<AtomicBool>,
    pause: &Arc<AtomicBool>,
) -> Result<(), String> {
    if let Some(parent) = part.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建下载目录失败：{e}"))?;
    }
    let _ = fs::remove_file(part);
    let mut file = File::create(part).map_err(|e| format!("创建临时文件失败：{e}"))?;
    let mut buffer = vec![0u8; CHUNK];
    let mut received = 0u64;
    let mut total = 0u64;
    let mut response: Option<reqwest::blocking::Response> = None;
    let mut retries = 0u32;
    let mut speed = 0u64;
    let mut started = Instant::now();
    let mut last_bytes = 0u64;
    set_progress(id, 0, 0, 0);
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(CANCEL_MARK.to_string());
        }
        wait_if_paused(id, pause, cancel)?;
        if response.is_none() {
            let mut request = client
                .get(url)
                .header(reqwest::header::ACCEPT_ENCODING, "identity");
            if received > 0 {
                request = request.header(reqwest::header::RANGE, format!("bytes={received}-"));
            }
            let resp = request
                .send()
                .and_then(|response| response.error_for_status())
                .map_err(|e| format!("下载失败：{e}"))?;
            if received > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
                if let Some(value) = content_range_total(&resp) {
                    total = value;
                }
            } else {
                if received > 0 {
                    // 服务端不支持 Range：丢弃已下内容从头重来。
                    received = 0;
                    last_bytes = 0;
                    file = File::create(part)
                        .map_err(|e| format!("创建临时文件失败：{e}"))?;
                }
                total = resp.content_length().unwrap_or(0);
            }
            response = Some(resp);
        }
        let read_result = response.as_mut().expect("response").read(&mut buffer);
        let read = match read_result {
            Ok(0) => {
                response = None;
                if total > 0 && received < total {
                    retries += 1;
                    if retries > 5 {
                        return Err(format!("下载提前结束（{received}/{total} 字节）"));
                    }
                    continue;
                }
                break;
            }
            Ok(n) => n,
            Err(e) => {
                // 连接断开（含暂停期间被对端超时断开）：恢复后按已落盘字节 Range 续传。
                response = None;
                retries += 1;
                if retries > 5 {
                    return Err(format!("读取下载流失败：{e}"));
                }
                continue;
            }
        };
        file.write_all(&buffer[..read])
            .map_err(|e| format!("写入下载文件失败：{e}"))?;
        received += read as u64;
        retries = 0;
        let elapsed = started.elapsed().as_secs_f64();
        if elapsed >= 0.25 {
            speed = ((received.saturating_sub(last_bytes)) as f64 / elapsed).round() as u64;
            started = Instant::now();
            last_bytes = received;
        }
        set_progress(id, received, total, speed);
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(CANCEL_MARK.to_string());
    }
    if total > 0 && received < total {
        return Err(format!("下载提前结束（{received}/{total} 字节）"));
    }
    file.flush().map_err(|e| format!("刷新下载文件失败：{e}"))?;
    update_entry(id, |entry| {
        entry.received_bytes = received;
        entry.total_bytes = if total > 0 { total } else { entry.total_bytes };
        entry.speed_bytes_per_sec = 0;
    });
    Ok(())
}

#[cfg(windows)]
fn write_at(file: &mut File, buf: &[u8], offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut written = 0usize;
    while written < buf.len() {
        let n = file.seek_write(&buf[written..], offset + written as u64)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short write"));
        }
        written += n;
    }
    Ok(())
}

#[cfg(unix)]
fn write_at(file: &mut File, buf: &[u8], offset: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    let mut written = 0usize;
    while written < buf.len() {
        let n = file.write_at(&buf[written..], offset + written as u64)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short write"));
        }
        written += n;
    }
    Ok(())
}
