//! 镜像 / 候选地址 / 注册表配置与索引拉取。

use super::*;

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 镜像配置文件名：`<exe 根>/config/plugins/registry.json`。
pub const REGISTRY_FILE: &str = "registry.json";
/// 内置的「前缀代理」型 GitHub 加速器（`<前缀><原始 https 地址>`）。
pub const BUILTIN_GH_PREFIXES: [&str; 1] = ["https://gh-proxy.com/"];

/// 市场注册表配置（`config/plugins/registry.json`）。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RegistryConfig {
    /// 索引地址；空 = 用内置 [`INDEX_URL`]。
    #[serde(default)]
    pub index_url: String,
    /// 自定义 GitHub 加速前缀（只对 `github.com/.../releases/download/...` 生效）。
    #[serde(default)]
    pub mirror_prefixes: Vec<String>,
    /// 是否启用内置 GitHub 加速器（默认开）。
    #[serde(default = "default_true")]
    pub builtin_prefixes: bool,
    /// 是否启用 jsDelivr 自动回退（只对 raw.githubusercontent.com 生效，默认开）。
    #[serde(default = "default_true")]
    pub jsdelivr_fallback: bool,
}

impl Default for RegistryConfig {
    /// **两个回退开关默认都开**：首次运行 / 文件坏掉时必须拿得到镜像回退。
    /// （不能用 `derive(Default)` —— 那会让两个 bool 变成 `false`。）
    fn default() -> Self {
        RegistryConfig {
            index_url: String::new(),
            mirror_prefixes: Vec::new(),
            builtin_prefixes: true,
            jsdelivr_fallback: true,
        }
    }
}

pub(super) fn default_true() -> bool {
    true
}

/// 注册表配置文件路径。
pub fn registry_path(root: &Path) -> PathBuf {
    crate::paths::plugins_config_dir(root).join(REGISTRY_FILE)
}

/// 读注册表配置（文件不存在 / 坏 JSON 一律回落默认值，不让市场变空）。
pub fn get_registry_config(root: &Path) -> RegistryConfig {
    let mut cfg = fs::read_to_string(registry_path(root))
        .ok()
        .and_then(|text| serde_json::from_str::<RegistryConfig>(&text).ok())
        .unwrap_or_default();
    if cfg.index_url.trim().is_empty() || validate_public_https_url(&cfg.index_url).is_err() {
        cfg.index_url = INDEX_URL.to_string();
    }
    cfg.mirror_prefixes.retain(|p| is_https_prefix(p));
    cfg
}

/// 写注册表配置（校验失败就不落盘）。返回实际生效的配置。
pub fn set_registry_config(root: &Path, json: &str) -> Result<RegistryConfig, String> {
    let mut cfg: RegistryConfig =
        serde_json::from_str(json.trim()).map_err(|e| format!("注册表配置不是合法 JSON：{e}"))?;
    if cfg.index_url.trim().is_empty() {
        cfg.index_url = INDEX_URL.to_string();
    }
    validate_public_https_url(&cfg.index_url)?;
    if cfg.mirror_prefixes.len() > 16 {
        return Err("mirrorPrefixes 过多（上限 16）".to_string());
    }
    for p in &cfg.mirror_prefixes {
        if !is_https_prefix(p) {
            return Err(format!("镜像前缀必须是 https 开头：{p}"));
        }
    }
    let path = registry_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建配置目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(&cfg).map_err(|e| format!("序列化失败：{e}"))?;
    write_atomic(&path, text.as_bytes())?;
    Ok(cfg)
}

/// 注册表配置的 JSON 形状（给 Dart）。
pub fn registry_config_json(root: &Path) -> String {
    serde_json::to_string(&get_registry_config(root)).unwrap_or_else(|_| "{}".to_string())
}

pub(super) fn is_https_prefix(p: &str) -> bool {
    p.trim().starts_with("https://") && p.trim().ends_with('/')
}

/// 候选地址表：`primary` → `explicit_mirrors` → 内置 GitHub 国内直连回退。
///
/// 纯函数（不碰网络、不碰磁盘），便于单测。结果**去重且顺序稳定**，每条都过
/// `validate_public_https_url`（不合法的直接丢弃，不抛错 —— 一条坏镜像不该毁掉整次下载）。
pub fn candidate_urls(
    primary: &str,
    explicit_mirrors: &[String],
    extra_prefixes: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |u: String| {
        let u = u.trim().to_string();
        if u.is_empty() || out.iter().any(|x| x == &u) {
            return;
        }
        if validate_public_https_url(&u).is_ok() {
            out.push(u);
        }
    };
    push(primary.to_string());
    for m in explicit_mirrors {
        push(m.clone());
    }
    for u in github_fallbacks(primary.trim(), extra_prefixes) {
        push(u);
    }
    // HuggingFace：直连 `huggingface.co` 永远排第 1 位，`hf-mirror.com` 只是
    // 直连失败时的回退（追加在候选末尾，不影响用户直连）。
    if let Some(rest) = primary.trim().strip_prefix("https://huggingface.co/") {
        push(format!("https://hf-mirror.com/{rest}"));
    }
    out
}

/// GitHub 地址的国内直连回退（jsDelivr 双端点 + 前缀代理）。
pub fn github_fallbacks(primary: &str, extra_prefixes: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // raw.githubusercontent.com/<owner>/<repo>/<branch>/<path>
    if let Some(rest) = primary.strip_prefix("https://raw.githubusercontent.com/") {
        let parts: Vec<&str> = rest.splitn(4, '/').collect();
        if parts.len() == 4 {
            let (owner, repo, branch, path) = (parts[0], parts[1], parts[2], parts[3]);
            for cdn in ["https://cdn.jsdelivr.net", "https://fastly.jsdelivr.net"] {
                out.push(format!("{cdn}/gh/{owner}/{repo}@{branch}/{path}"));
            }
        }
    }
    // github.com/<owner>/<repo>/releases/download/<rest>
    if primary.starts_with("https://github.com/") && primary.contains("/releases/download/") {
        for prefix in extra_prefixes.iter().map(|p| p.trim()) {
            if is_https_prefix(prefix) {
                out.push(format!("{prefix}{primary}"));
            }
        }
        for prefix in BUILTIN_GH_PREFIXES {
            out.push(format!("{prefix}{primary}"));
        }
    }
    out
}

/// 二进制 / 压缩包 / 工具链走镜像时**必须**有 sha256（否则拒绝安装）。
pub fn require_sha_for_mirror(primary: &str, used: &str, sha256: &str) -> Result<(), String> {
    if used.trim() == primary.trim() || !sha256.trim().is_empty() {
        return Ok(());
    }
    Err(format!(
        "镜像 {used} 没有 sha256，拒绝安装（作者必须为备用地址提供校验和）"
    ))
}

/// 原子写文件（临时文件 + rename）：断电不会留下半截 JSON。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&tmp, bytes).map_err(|e| format!("写文件失败：{e}"))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("落盘失败：{e}")
    })
}

// ── 网络 ────────────────────────────────────────────────────────

pub(super) fn http() -> Result<reqwest::blocking::Client, String> {
    // 与 v1 `open_https_stream` 同口径：只卡建连，不设总超时 ——
    // 慢的从来不是传输，总超时只会误杀「建连慢但会成功」的那几次。
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        // Validate every redirect target too. Otherwise an allowed public HTTPS URL
        // can redirect to plain HTTP, localhost, or a private IP and bypass the
        // initial URL check performed by fetch_bytes/open_https_range.
        .redirect(public_https_redirect_policy())
        .build()
        .map_err(|e| format!("HTTP 客户端创建失败：{e}"))
}

pub(super) fn public_https_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.stop();
        }
        if validate_public_https_url(attempt.url().as_str()).is_ok() {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// 拉远端索引并解析（内置地址，不带镜像回退 —— 给「只想测直连」的场景与单测）。
#[allow(dead_code)]
pub fn fetch_index() -> Result<Vec<PluginIndexEntry>, String> {
    let bytes = fetch_bytes(INDEX_URL, MAX_INDEX_BYTES)?;
    let text = String::from_utf8(bytes).map_err(|e| format!("插件索引不是 UTF-8：{e}"))?;
    parse_index(&text)
}

/// 带镜像回退的索引拉取（`root` = exe 根，用来读 `config/plugins/registry.json`）。
///
/// 索引只是**元数据**：真正的包 / 依赖下载各自过 sha256，所以这里传 `sha256 = None`
/// （走镜像不强制校验和）；二进制一律传 `Some(...)`。
pub fn fetch_index_with_config(root: &Path) -> Result<Vec<PluginIndexEntry>, String> {
    let cfg = get_registry_config(root);
    let bytes = fetch_bytes_mirrored(
        &cfg.index_url,
        &[],
        &cfg.mirror_prefixes,
        None,
        MAX_INDEX_BYTES,
    )?;
    let text = String::from_utf8(bytes).map_err(|e| format!("插件索引不是 UTF-8：{e}"))?;
    parse_index(&text)
}

/// 下载一个资源，按 `candidate_urls` 逐个试。
///
/// `sha256 = Some(saved)` ⇒ **走镜像时必须有校验和且必须对上**（见
/// [`require_sha_for_mirror`]）；`None` ⇒ 元数据（索引这类不落盘执行的东西）。
pub(super) fn fetch_bytes_mirrored(
    primary: &str,
    explicit_mirrors: &[String],
    prefixes: &[String],
    sha256: Option<&str>,
    limit: u64,
) -> Result<Vec<u8>, String> {
    let urls = candidate_urls(primary, explicit_mirrors, prefixes);
    if urls.is_empty() {
        return Err("没有可用的 https 下载地址".to_string());
    }
    let want = sha256.unwrap_or("").trim();
    let mut last = String::from("下载失败");
    for url in &urls {
        if sha256.is_some() {
            require_sha_for_mirror(primary, url, want)?;
        }
        match fetch_bytes(url, limit) {
            Ok(bytes) => {
                if !want.is_empty() {
                    verify_package_sha256(&bytes, want)?;
                }
                if url != primary.trim() {
                    eprintln!("[lunac-market] 经镜像下载成功：{url}");
                }
                return Ok(bytes);
            }
            Err(e) => last = format!("{url}：{e}"),
        }
    }
    Err(format!("所有下载地址都失败了（{}）：{last}", urls.len()))
}

/// 下载一个 https 资源到内存（带上限）。
pub(super) fn fetch_bytes(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    validate_public_https_url(url)?;
    let resp = http()?
        .get(url)
        .send()
        .map_err(|e| format!("下载失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}：下载失败", resp.status().as_u16()));
    }
    if let Some(len) = resp.content_length() {
        if len > limit {
            return Err(format!("超过上限（{} KB）", limit / 1024));
        }
    }
    let mut bytes: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    let mut resp = resp;
    loop {
        let n = resp.read(&mut buf).map_err(|e| format!("读取失败：{e}"))?;
        if n == 0 {
            break;
        }
        if bytes.len() as u64 + n as u64 > limit {
            return Err(format!("超过上限（{} KB）", limit / 1024));
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    Ok(bytes)
}

// ── 安装控制面（暂停 / 取消 / 单飞闸 / 进度快照）──────────────────────
//
// v1 的实现照搬（`docs/todo.md` §待办 3-18）：暂停 = **断开当前连接、原地等**，
// 继续时重发 `Range` 接上；取消 = 删 `.part`；单飞闸防「暂停后又点一次安装」时
// 两个线程写同一个 `.part`（那会同时出现两种进度，且半截文件被谁先读完谁改名走）。

