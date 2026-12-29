//! 基础校验：路径穿越、https 判据、npm 包名 / 版本、sha256 与清单指纹。

use super::*;

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// 插件根目录：`<exe 根>/plugins`（CMD-047A 插件安装桶）。
pub fn plugins_dir(root: &Path) -> PathBuf {
    crate::paths::plugins_dir(root)
}

/// id 合法性 —— 它直接当目录名用，所以只允许安全字符。
///
/// 与 `plugin_kv::check_id` **同一套判据**（小写、字符集、长度、点号）。
/// 两处不一致的话，一个市场里合法的 id 会写不进自己的 kv（或反过来，意味着更宽的那处
/// 成了路径穿越的缺口）。改这里必须同时改 `plugin_kv`；两处都有等价性单测
/// （`plugin_id_rule_matches_plugin_kv`）。
pub fn is_safe_id(id: &str) -> bool {
    let id = id.trim();
    if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
        return false;
    }
    // 以 `.` 开头的 id 会变成隐藏目录 / 看起来像相对路径片段；`..` 直接是穿越。
    if id.starts_with('.') || id.contains("..") {
        return false;
    }
    // 全小写：Windows 的文件系统大小写不敏感，允许大写就会让 `Foo` / `foo` 撞同一个目录。
    id.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' || c == '.')
}

/// 入口必须是相对路径；`abi 1` 还要求 `.js` / `.mjs`，`abi >= 2` 允许任意包内文件
/// （html / exe / 纯资产都行，具体由 `ui.mode` 与 `kind` 决定）。
pub fn validate_entry(entry: &str, abi: u32) -> Result<(), String> {
    let e = entry.trim().replace('\\', "/");
    if e.is_empty() {
        return Err("清单里的 entry 是空的".into());
    }
    if e.starts_with('/') || e.contains(':') || e.split('/').any(|seg| seg == "..") {
        return Err(format!("entry 必须是包内相对路径：{entry}"));
    }
    if abi < 2 && !(e.ends_with(".js") || e.ends_with(".mjs")) {
        return Err(format!("entry 必须是 .js / .mjs（ESM 模块）：{entry}"));
    }
    Ok(())
}

/// 清单的 ABI（缺省 1）。`abi` 只有 1 / 2 两个合法值，别的值按 1 处理（保守）。
pub fn manifest_abi(m: &PluginManifest) -> u32 {
    match m.abi.unwrap_or(1) {
        v if v >= 2 => 2,
        _ => 1,
    }
}

/// 合法的插件架构类型（v2 六种 + 空串 = 老清单）。
pub const PLUGIN_KINDS: [&str; 6] = [
    "webview",
    "sidecar",
    "hybrid",
    "native-gui",
    "asset-pack",
    "extension-pack",
];

/// `kind` 是否可「开窗」（启动器里点开就进得去）。
pub fn is_launchable_kind(kind: &str) -> bool {
    matches!(
        kind.trim(),
        "webview" | "hybrid" | "native-gui" | "sidecar"
    )
}

/// 合法的 `ui.mode`。
pub const UI_MODES: [&str; 4] = ["webview-local", "webview-url", "native-window", "none"];

/// 开窗方式（缺省 `none`；声明了 sidecar http 的 `hybrid` 默认走回环 WebView）。
pub fn ui_mode_of(m: &PluginManifest) -> String {
    match &m.ui {
        Some(ui) if !ui.mode.trim().is_empty() => ui.mode.trim().to_string(),
        _ => "none".to_string(),
    }
}

/// 校验 v2 段（`kind` / `platforms` / `ui` / `ai` / `mirrors`）。**能静态判定的一律拒绝整包**。
pub(super) fn validate_v2(m: &PluginManifest) -> Result<(), String> {
    if let Some(abi) = m.abi {
        if abi != 1 && abi != 2 {
            return Err(format!("abi 只支持 1 / 2，收到：{abi}"));
        }
    }
    let kind = m.kind.as_deref().unwrap_or("").trim();
    if !kind.is_empty() && !PLUGIN_KINDS.contains(&kind) {
        return Err(format!(
            "kind 只支持 {}，收到：{kind}",
            PLUGIN_KINDS.join(" / ")
        ));
    }
    if m.platforms.len() > 8 {
        return Err("platforms 过多".to_string());
    }
    for p in &m.platforms {
        let p = p.trim();
        if !matches!(p, "windows" | "macos" | "linux" | "any" | "web") {
            return Err(format!("platforms 只支持 windows / macos / linux / any，收到：{p}"));
        }
    }
    if let Some(ui) = &m.ui {
        validate_ui(ui)?;
    }
    if let Some(ai) = &m.ai {
        for rel in ai.skills.iter().chain(ai.tools.iter()) {
            if dev_relative(rel).is_none() {
                return Err(format!("ai 里声明的路径必须在插件目录内：{rel}"));
            }
        }
        if ai.skills.len() > 64 || ai.tools.len() > 64 {
            return Err("ai.skills / ai.tools 条数过多".to_string());
        }
    }
    for url in &m.mirrors {
        validate_public_https_url(url)?;
    }
    Ok(())
}

/// 校验 `ui` 段：mode 枚举 + 该 mode 必填项 + 路径不越界。
pub(super) fn validate_ui(ui: &UiSpec) -> Result<(), String> {
    let mode = ui.mode.trim();
    if !mode.is_empty() && !UI_MODES.contains(&mode) {
        return Err(format!(
            "ui.mode 只支持 {}，收到：{mode}",
            UI_MODES.join(" / ")
        ));
    }
    if mode == "webview-local" && dev_relative(&ui.entry).is_none() {
        return Err("ui.entry 必须是插件目录内的相对路径".to_string());
    }
    if mode == "webview-url" {
        let url = ui.url.trim();
        if !(url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:"))
            || !url.contains("${PORT}")
        {
            return Err(format!(
                "ui.url 必须指向回环且包含 ${{PORT}}（收到 {url}）"
            ));
        }
    }
    if mode == "native-window" {
        if dev_relative(&ui.command).is_none() {
            return Err("ui.command 必须是插件目录内的相对路径".to_string());
        }
        if !ui.sha256.trim().is_empty() && !is_sha256_hex(&ui.sha256) {
            return Err("ui.sha256 必须是 64 位十六进制".to_string());
        }
    }
    if ui.args.len() > MAX_DEV_BUILD_ARGS {
        return Err("ui.args 条数过多".to_string());
    }
    Ok(())
}

/// 把 zip 里的条目名规范化成 root 下的路径；任何越界都返回 None。
///
/// **目录条目允许一个结尾斜杠**：zip 用 `dir/` 表示目录（7z 用属性位），
/// `ffmpeg-9.1-essentials_build/` 这类名字若按「空段即越界」处理，整个包会被
/// 判成「含越界路径」而回滚 —— ffmpeg 装不上的真实原因。只剥**一个**结尾斜杠：
/// `a//` 仍会留下空段被拒，`../` 剥完仍是 `..` 被拒，判据没有被放宽。
pub fn safe_join(root: &Path, name: &str) -> Option<PathBuf> {
    let mut unified = name.replace('\\', "/");
    if unified.len() > 1 && unified.ends_with('/') {
        unified.truncate(unified.len() - 1);
    }
    if unified.is_empty() || unified.starts_with('/') || unified.contains(':') {
        return None;
    }
    let mut out = root.to_path_buf();
    let mut depth = 0usize;
    for seg in unified.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return None;
        }
        out.push(seg);
        depth += 1;
        if depth > 16 {
            return None;
        }
    }
    Some(out)
}

/// 只允许公网 https：拒绝明文 http、IP 字面量、localhost / 内网后缀。
pub fn validate_public_https_url(raw: &str) -> Result<(), String> {
    let url = raw.trim();
    let parsed = reqwest::Url::parse(url).map_err(|_| "https 地址格式不正确".to_string())?;
    if parsed.scheme() != "https" {
        return Err("只允许 https 地址".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "地址缺少主机名".to_string())?
        .trim();
    if host.is_empty() {
        return Err("地址缺少主机名".into());
    }
    let ip_host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    if ip_host.parse::<std::net::IpAddr>().is_ok() {
        return Err(format!("不允许 IP 字面量地址（含 loopback / 内网）：{host}"));
    }
    // A terminal dot is DNS-equivalent (`localhost.` == `localhost`), so
    // normalize it before checking reserved/local suffixes.
    let lower = host.to_ascii_lowercase();
    let lower = lower.trim_end_matches('.');
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".internal")
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".home")
    {
        return Err(format!("不允许本机 / 内网主机名：{host}"));
    }
    Ok(())
}

// ── 校验 ─────────────────────────────────────────────────────────

/// 包名合法性（CMD-023 P0-3）：`^(@[a-z0-9._-]+/)?[a-z0-9._-]+$`。
///
/// 包名会被当作 `npm install` 的**位置参数**传进去：`Command::arg` 不会给以
/// `-` 开头的值加 `--` 保护，所以 `evil --registry=http://…` 这类值等于让插件
/// 反过来指挥 npm。这里只放行 npm 官方命名规则里的字符，并把 `-` 开头的名字拒掉。
pub fn is_safe_npm_package(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name.len() > 214 || name.starts_with('-') {
        return false;
    }
    let (scope, bare) = match name.strip_prefix('@') {
        Some(rest) => match rest.split_once('/') {
            Some((scope, bare)) => (Some(scope), bare),
            None => return false,
        },
        None => (None, name),
    };
    if let Some(scope) = scope {
        if !is_safe_npm_segment(scope, false) {
            return false;
        }
    }
    is_safe_npm_segment(bare, true)
}

/// 包名的一段（scope 或裸包名）：`[a-z0-9._-]` + 首字符规则。
pub(super) fn is_safe_npm_segment(segment: &str, reject_leading_dot_or_underscore: bool) -> bool {
    if segment.is_empty() || segment.starts_with('-') {
        return false;
    }
    if reject_leading_dot_or_underscore && (segment.starts_with('.') || segment.starts_with('_')) {
        return false;
    }
    segment
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

/// 版本 / dist-tag 合法性（CMD-023 P0-3）：只允许 `[A-Za-z0-9._+-]`。
///
/// 于是 `file:../x`（冒号）、`foo & calc`（空格 + `&`）、`--eval`（前导 `-`）、
/// `1.0.0; rm -rf /` 全部在这一步被拒 —— `version` 拼成 `pkg@version` 之后
/// 同样是一个位置参数。
pub fn is_safe_npm_version(version: &str) -> bool {
    let version = version.trim();
    if version.is_empty() || version.len() > 64 || version.starts_with('-') {
        return false;
    }
    version
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// 是不是一个合法的 sha256 十六进制串（64 位）。
pub fn is_sha256_hex(s: &str) -> bool {
    let s = s.trim();
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn hex_sha256(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 清单指纹（轨道 H 的授权单位）：清单原文的 sha256（去掉 BOM）。
///
/// 任何字段变更（哪怕只改一行描述）都会换指纹 ⇒ 旧授权自动失效、必须重新确认。
#[allow(dead_code)] // 保留给「清单指纹」诊断；当前安装路径直接比对解析后的字段。
pub fn manifest_fingerprint(text: &str) -> String {
    hex_sha256(text.trim_start_matches('\u{feff}').as_bytes())
}

/// `dev` 段里的相对路径规范化：允许 `./` 前缀与 `.`（README 的示例就写 `"cwd": "."`），
/// 其余仍过 [`safe_join`]（挡绝对路径 / `..` / 盘符）。
///
/// 空路径（或 `.`）返回**空 PathBuf** —— 语义是「插件目录本身」。
pub fn dev_relative(raw: &str) -> Option<PathBuf> {
    let text = raw.trim().replace('\\', "/");
    let stripped = text.trim_start_matches("./");
    if stripped.is_empty() || stripped == "." {
        return Some(PathBuf::new());
    }
    safe_join(Path::new("."), stripped)
}

/// 校验下载到的插件包：`expected` 为空 = 迁移期不校验（Ok(false)）。
pub fn verify_package_sha256(bytes: &[u8], expected: &str) -> Result<bool, String> {
    let want = expected.trim();
    if want.is_empty() {
        return Ok(false);
    }
    if !is_sha256_hex(want) {
        return Err(format!("sha256 必须是 64 位十六进制：{want}"));
    }
    let got = hex_sha256(bytes);
    if !got.eq_ignore_ascii_case(want) {
        return Err(format!("sha256 不匹配（期望 {want}，实得 {got}）"));
    }
    Ok(true)
}

