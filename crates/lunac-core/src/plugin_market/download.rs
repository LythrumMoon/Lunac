//! 下载层：断点续传、缓存优先与按 url 安装入口。

use super::*;

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use sha2::{Digest, Sha256};

/// 下载缓存目录：`<root>/extensions/downloads`（由插件安装目录反推 `<root>`）。
///
/// R2 把它从 `cache/` 迁出：GitHub / 上游 zip / 7z 安装包是可重下但不在安装目录内
/// 再生的上游资产，与纯缓存分开，避免清理 `cache/` 时误删正在续传的安装包。仍然
/// 不放插件目录，理由同前：插件升级会整体替换目录，断点必须在「插件还没装好」时活着。
pub fn downloads_dir(plugins_root: &Path) -> PathBuf {
    crate::paths::downloads_cache_dir(&exe_root_of(plugins_root))
}

/// 磁盘上还剩哪些断点。`downloaded` 取 `.part` 的**实际长度**（不信 json 里的旧值）。
pub fn pending_downloads(plugins_root: &Path) -> Vec<PendingDownload> {
    let Ok(entries) = fs::read_dir(downloads_dir(plugins_root)) else {
        return Vec::new();
    };
    let mut out: Vec<PendingDownload> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("json") {
                return None;
            }
            let meta = read_part_meta(&p)?;
            let part = p.with_extension("");
            let n = fs::metadata(&part).ok()?.len();
            (n > 0).then_some(PendingDownload {
                url: meta.url,
                id: meta.id,
                downloaded: n,
                total: meta.total,
            })
        })
        .collect();
    out.sort_by(|a, b| a.url.cmp(&b.url));
    out
}

pub(super) fn part_meta_path(part: &Path) -> PathBuf {
    PathBuf::from(format!("{}.json", part.display()))
}

pub(super) fn read_part_meta(p: &Path) -> Option<PartMeta> {
    serde_json::from_str(&fs::read_to_string(p).ok()?).ok()
}

pub(super) fn write_part_meta(p: &Path, m: &PartMeta) {
    if let Ok(s) = serde_json::to_string(m) {
        let _ = fs::write(p, s);
    }
}

pub(super) fn checkpoint_part(part: &Path, meta: &mut PartMeta, offset: u64) {
    meta.offset = offset;
    write_part_meta(&part_meta_path(part), meta);
}

pub(super) fn remove_part(part: &Path) {
    let _ = fs::remove_file(part);
    let _ = fs::remove_file(part_meta_path(part));
}

pub(super) fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 下载标识：`sha256(url + 清单 sha256)` 前 16 位。
///
/// 把清单里的 sha256 也算进去：作者换版本时（url 不变、哈希变）旧文件自动作废，
/// 不会把上一版的前半段和这一版的后半段拼在一起。
pub(super) fn download_tag(url: &str, sha256_want: &str) -> String {
    let mut h = Sha256::new();
    h.update(url.as_bytes());
    h.update(b"\n");
    h.update(sha256_want.trim().to_ascii_lowercase().as_bytes());
    hex_digest(h.finalize().as_slice())[..16].to_string()
}

/// 断点文件名：`cache/downloads/<tag>.part`。
pub(super) fn part_path_for(downloads: &Path, url: &str, sha256_want: &str) -> PathBuf {
    downloads.join(format!("{}.part", download_tag(url, sha256_want)))
}

/// **完成品**缓存文件名：`cache/downloads/<tag>.download`。
///
/// 与 `.part`（未下完）分开：只有完整下载并通过校验的文件才会改名到这里，
/// 下次重试可以直接复用，不必重新走网络。
pub(super) fn cached_path_for(downloads: &Path, url: &str, sha256_want: &str) -> PathBuf {
    downloads.join(format!("{}.download", download_tag(url, sha256_want)))
}

/// 缓存文件的元数据（成功落盘时写入，记录总字节数用于「大小校验」）。
///
/// 扩展名刻意用 `.meta` 而不是 `.json`：`pending_downloads` 扫的是 `.part.json`，
/// 完成品缓存不该被误认成断点。
pub(super) fn cache_meta_path(cached: &Path) -> PathBuf {
    PathBuf::from(format!("{}.meta", cached.display()))
}

pub(super) fn write_cache_meta(cached: &Path) {
    let total = fs::metadata(cached).map(|m| m.len()).unwrap_or(0);
    let text = format!("{{\"total\":{total}}}");
    let _ = fs::write(cache_meta_path(cached), text);
}

pub(super) fn cache_expected_total(cached: &Path) -> u64 {
    fs::read_to_string(cache_meta_path(cached))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| value.get("total").and_then(|v| v.as_u64()))
        .unwrap_or(0)
}

/// 缓存命中判据：存在、非空、大小与记录一致、（清单给了 sha256 时）哈希一致。
///
/// 清单没写 sha256 的迁移期依赖只能靠「大小 + zip/可执行文件头」自证，
/// 所以至少要过非空与记录大小这两道；有 sha256 的一律按哈希算。
pub(super) fn cache_valid(cached: &Path, sha256_want: &str) -> bool {
    let Ok(meta) = fs::metadata(cached) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    let expected_total = cache_expected_total(cached);
    if expected_total > 0 && meta.len() != expected_total {
        return false;
    }
    let want = sha256_want.trim();
    if want.is_empty() {
        return true;
    }
    sha256_file(cached)
        .map(|got| got.eq_ignore_ascii_case(want))
        .unwrap_or(false)
}

/// 把已完整的 `.part` 提升为缓存文件（同一目录 rename；跨卷时才退化复制）。
pub(super) fn promote_to_cache(part: &Path, cached: &Path) -> Result<(), String> {
    if fs::rename(part, cached).is_ok() {
        let _ = fs::remove_file(part_meta_path(part));
    } else {
        fs::copy(part, cached).map_err(|e| format!("落盘下载缓存失败：{e}"))?;
        remove_part(part);
    }
    write_cache_meta(cached);
    Ok(())
}

/// **缓存优先**下载：命中 `<downloads>/<tag>.download` 就直接返回，否则走可续传下载。
///
/// 下载成功后文件**留在缓存里**（不再随安装删掉）：安装失败 / 用户点重试 / 升级回滚
/// 都不必再把同样的几十 MB / 几 GB 重下一遍。
pub(super) fn download_to_cache(
    downloads: &Path,
    url: &str,
    limit: u64,
    sha256_want: &str,
) -> Result<PathBuf, String> {
    let want = sha256_want.trim();
    let cached = cached_path_for(downloads, url, want);
    if cache_valid(&cached, want) {
        return Ok(cached);
    }
    let part = part_path_for(downloads, url, want);
    // 上次已经下完、只差改名（例如解压阶段失败）的 `.part` 也直接复用。
    let part_complete = !want.is_empty()
        && fs::metadata(&part).map(|m| m.len() > 0).unwrap_or(false)
        && sha256_file(&part)
            .map(|got| got.eq_ignore_ascii_case(want))
            .unwrap_or(false);
    if part_complete {
        promote_to_cache(&part, &cached)?;
        return Ok(cached);
    }
    fetch_resumable(url, &part, limit, want)?;
    if !want.is_empty() {
        let got = sha256_file(&part)?;
        if !got.eq_ignore_ascii_case(want) {
            remove_part(&part);
            return Err(format!("sha256 不匹配（期望 {want}，实得 {got}）"));
        }
    }
    if cached.exists() {
        let _ = fs::remove_file(&cached);
        let _ = fs::remove_file(cache_meta_path(&cached));
    }
    promote_to_cache(&part, &cached)?;
    Ok(cached)
}

/// `Content-Range: bytes 100-999/1000` → `1000`（取不到就给 None）。
pub(super) fn content_range_total(resp: &reqwest::blocking::Response) -> Option<u64> {
    let v = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)?
        .to_str()
        .ok()?;
    v.rsplit('/').next()?.trim().parse().ok()
}

/// 发一个 https GET（`offset > 0` 时带 `Range` + 可选 `If-Range`）。
///
/// 与普通下载的区别只在这里：**416 单独给一个可识别的错误**，好让调用方丢掉断点重来，
/// 而不是把整个安装判死。
pub(super) fn open_https_range(
    url: &str,
    offset: u64,
    etag: &str,
) -> Result<reqwest::blocking::Response, String> {
    validate_public_https_url(url)?;
    let mut req = http()?.get(url);
    if offset > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        if !etag.is_empty() {
            req = req.header(reqwest::header::IF_RANGE, etag);
        }
    }
    let resp = req.send().map_err(|e| format!("下载失败：{e}"))?;
    let st = resp.status();
    if st.is_success() {
        return Ok(resp);
    }
    if st == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        return Err("HTTP 416：断点无效".into());
    }
    Err(format!("HTTP {}：下载失败", st.as_u16()))
}

/// 整个文件的 sha256（小写十六进制）。**不能增量算**：断点续传跨进程，没有可接的哈希状态。
pub(super) fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("读下载文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("读下载文件失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_digest(hasher.finalize().as_slice()))
}

/// 把一个 https 文件下到 `part`（可续传、可暂停），成功后**保留** `part` 交给调用方处置。
///
/// 调用方负责：校验 sha256（`sha256_file`）、搬到自己要的位置、`remove_part(part)`。
pub(super) fn fetch_resumable(
    url: &str,
    part: &Path,
    limit: u64,
    sha256_want: &str,
) -> Result<(), String> {
    if let Some(parent) = part.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建下载目录失败：{e}"))?;
    }
    let meta_path = part_meta_path(part);
    let want = sha256_want.trim().to_ascii_lowercase();
    // 归属（供重启后把「继续下载」挂回市场里对应的那一行）：包本体阶段为空
    let owner = install_state().id;
    let mut meta =
        read_part_meta(&meta_path).filter(|m| m.url == url && m.sha256.eq_ignore_ascii_case(&want));
    let mut offset = match &meta {
        Some(m) if m.offset > 0 => fs::metadata(part).map(|x| x.len()).unwrap_or(0),
        _ => 0,
    };
    if offset == 0 {
        remove_part(part);
        meta = None;
    }
    let over = || format!("超过上限（{} MB）", limit / 1024 / 1024);
    let mut retried = false;
    // 「连接提前结束」的重试次数（防死循环：对端一直只给前面一截时不能无限续）
    let mut short_reads = 0u32;

    loop {
        wait_while_paused()?;
        if dep_install_cancelled() {
            remove_part(part);
            return Err("已取消下载".into());
        }
        let etag = meta.as_ref().map(|m| m.etag.clone()).unwrap_or_default();
        let mut resp = match open_https_range(url, offset, &etag) {
            Ok(r) => r,
            Err(e) if e.contains("416") && !retried => {
                retried = true;
                offset = 0;
                remove_part(part);
                meta = None;
                continue;
            }
            Err(e) => return Err(e),
        };

        let mut total = meta.as_ref().map(|m| m.total).unwrap_or(0);
        if offset > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            if let Some(t) = content_range_total(&resp) {
                total = t;
            }
        } else if offset > 0 {
            // 服务端不认 Range / If-Range 不匹配 ⇒ 从头来（不能往后拼，否则文件是坏的）
            offset = 0;
            remove_part(part);
            total = resp.content_length().unwrap_or(0);
        } else {
            total = resp.content_length().unwrap_or(0);
        }
        if total > limit {
            remove_part(part);
            return Err(over());
        }
        let etag_now = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let mut response_meta = PartMeta {
            url: url.to_string(),
            id: owner.clone(),
            etag: etag_now,
            total,
            offset,
            sha256: want.clone(),
        };
        checkpoint_part(part, &mut response_meta, offset);
        // Bug 10：把这次响应的元数据（ETag / total）写回 `meta`，否则暂停后继续时
        // `etag` 与 `total` 丢失 ⇒ 服务端回 200 从头来，续传静默失效。
        meta = Some(PartMeta {
            url: url.to_string(),
            id: owner.clone(),
            etag: response_meta.etag.clone(),
            total: response_meta.total,
            offset,
            sha256: want.clone(),
        });
        mutate_state(|s| {
            s.phase = "download".into();
            s.downloaded = offset;
            s.total = total;
            s.resumable = offset > 0;
            s.paused = false;
        });

        let mut file = if offset > 0 {
            fs::OpenOptions::new()
                .append(true)
                .open(part)
                .map_err(|e| format!("打开断点文件失败：{e}"))?
        } else {
            fs::File::create(part).map_err(|e| format!("建临时文件失败：{e}"))?
        };
        let mut buf = [0u8; 64 * 1024];
        let mut paused = false;
        loop {
            if dep_install_cancelled() {
                drop(file);
                remove_part(part);
                return Err("已取消下载".into());
            }
            // 暂停 = **断开这条连接**（不读流），外层重新发 Range 接上
            if INSTALL_PAUSED.load(Ordering::Relaxed) {
                paused = true;
                break;
            }
            let n = match resp.read(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    drop(file);
                    // 连接断了：断点留着，下次（或用户点继续）从 offset 接
                    checkpoint_part(part, &mut response_meta, offset);
                    return Err(format!("读取出错：{e}"));
                }
            };
            if n == 0 {
                break;
            }
            offset += n as u64;
            if offset > limit {
                drop(file);
                remove_part(part);
                return Err(over());
            }
            if let Err(e) = file.write_all(&buf[..n]) {
                drop(file);
                remove_part(part);
                return Err(format!("写下载文件失败：{e}"));
            }
            mutate_state(|s| {
                s.downloaded = offset;
                s.total = total;
                s.resumable = offset > 0;
            });
        }
        if let Err(e) = file.flush() {
            remove_part(part);
            return Err(format!("写下载文件失败：{e}"));
        }
        drop(file);
        checkpoint_part(part, &mut response_meta, offset);
        mutate_state(|s| s.resumable = offset > 0);
        if paused {
            mutate_state(|s| s.paused = true);
            continue;
        }
        // 正常读完：total 未知时以「读到 EOF」为准；**已知总数就必须一字节不差**
        //（少一截绝不能当成功 —— 那会表现为「秒更新完毕、其实没下完」）
        if total == 0 || offset == total {
            return Ok(());
        }
        if offset > total {
            remove_part(part);
            return Err(format!(
                "下载出现多余字节（{offset} / {total}），已丢弃断点重来"
            ));
        }
        // total 有值却没读够（连接被提前关）⇒ 续一次；连续 5 次仍不够就如实失败
        short_reads += 1;
        if short_reads > 5 {
            remove_part(part);
            return Err(format!(
                "下载反复中断（已重试 5 次，只拿到 {offset} / {total} 字节）"
            ));
        }
    }
}

/// 下载插件包本体（可续传、可暂停，按候选地址逐个试）。上限沿用 `MAX_ARCHIVE_BYTES`。
///
/// 第 2 节：`mirrors` 是索引条目里作者声明的国内直连地址；走镜像**必须有 sha256**。
pub(super) fn fetch_package_bytes(
    plugins_root: &Path,
    url: &str,
    mirrors: &[String],
    sha256_want: &str,
) -> Result<Vec<u8>, String> {
    let prefixes = active_prefixes(plugins_root);
    let urls = candidate_urls(url, mirrors, &prefixes);
    if urls.is_empty() {
        return Err("没有可用的 https 下载地址".to_string());
    }
    let downloads = downloads_dir(plugins_root);
    let mut last = String::from("下载失败");
    for candidate in &urls {
        require_sha_for_mirror(url, candidate, sha256_want)?;
        match download_to_cache(&downloads, candidate, MAX_ARCHIVE_BYTES, sha256_want) {
            Ok(cached) => {
                let bytes = fs::read(&cached).map_err(|e| format!("读下载文件失败：{e}"))?;
                if candidate != url.trim() {
                    eprintln!("[lunac-market] 插件包经镜像下载成功：{candidate}");
                }
                return Ok(bytes);
            }
            Err(e) => last = format!("{candidate}：{e}"),
        }
    }
    Err(format!("所有下载地址都失败了（{}）：{last}", urls.len()))
}

/// 流式下载单个依赖到 `dest`（缓存优先 + 可续传 + 可选 sha256 校验；缓存在 `cache/downloads`）。
pub(super) fn download_file(downloads: &Path, url: &str, dest: &Path, sha256: &str) -> Result<(), String> {
    let want = sha256.trim();
    if !want.is_empty() && !is_sha256_hex(want) {
        return Err(format!("sha256 必须是 64 位十六进制：{want}"));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建依赖目录失败：{e}"))?;
    }
    // 命中缓存就不发请求；文件本身留在缓存里供下次重试复用。
    let cached = download_to_cache(downloads, url, MAX_DEP_BYTES, want)?;
    fs::copy(&cached, dest).map_err(|e| format!("落盘依赖失败：{e}"))?;
    Ok(())
}

/// 从 https zip URL 安装：下载（可续传 / 可暂停）→ sha256 → 解压 → 落盘（返回插件 id）。
///
/// 这是界面唯一入口，所以**单飞闸**在这里占：同一次安装（包本体 + 它自己的依赖）算一次；
/// 暂停中的那次仍然占着闸 —— 恢复必须走 `set_install_paused(false)`，不能再发一次安装。
pub fn install_from_url(url: &str, sha256: &str, plugins_root: &Path) -> Result<String, String> {
    let _gate = try_begin_install("插件包")?;
    // Bug 1：新的一次安装必须从「未取消」起步。
    reset_cancel_flags();
    validate_public_https_url(url)?;
    let expected = sha256.trim();
    if !expected.is_empty() && !is_sha256_hex(expected) {
        return Err(format!("sha256 必须是 64 位十六进制：{expected}"));
    }
    begin_install_state("package", "", url, 0, 0);
    let result = (|| -> Result<String, String> {
        let bytes = fetch_package_bytes(plugins_root, url, &[], expected)?;
        verify_package_sha256(&bytes, expected)?;
        install_from_bytes_with_progress(&bytes, plugins_root)
    })();
    finish_install_state();
    result
}

/// 给**已经装好**的插件补装清单里的依赖（v1 `install_plugin_dependencies` 的等价物）。
///
/// 用途：插件升级后依赖没跟着装、或者上次依赖下载被取消。返回装了几条。
pub fn install_dependencies_for(id: &str, plugins_root: &Path) -> Result<usize, String> {
    let _gate = try_begin_install("插件依赖")?;
    let dir = resolve_plugin_dir(plugins_root, id)
        .ok_or_else(|| format!("插件不存在：{id}"))?;
    let text = fs::read_to_string(dir.join(MANIFEST_FILE))
        .map_err(|e| format!("读清单失败：{e}"))?;
    let manifest = parse_manifest(&text)?;
    if manifest.dependencies.is_empty() {
        return Err("这个插件的清单里没有声明依赖".into());
    }
    install_dependencies(
        &dir,
        &manifest.id,
        &manifest.dependencies,
        &downloads_dir(plugins_root),
    )?;
    Ok(manifest.dependencies.len())
}

