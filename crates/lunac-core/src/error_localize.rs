//! 统一错误语义分类与中文化（Batch C / BE-3）。
//!
//! 底层 `reqwest` / 文件系统 / 代理错误常常带着英文长栈与完整 URL
//! （`error sending request for url (https://…)`）。按 `docs/forbidden.md` §禁用 6 #59：
//! 原始文本只进日志，界面只说「哪一步没成 + 用户能做什么」。
//! 本模块是**唯一**映射出口：分类 → 语义类别 `ErrorKind` + 机器码 `code` +
//! 一句中文原因 `message` + 一个可执行动作 `action`。

/// 用户可理解的错误语义类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    NetworkTimeout,
    ProxyError,
    MirrorUnreachable,
    PermissionDenied,
    CorruptedFile,
    MissingConfig,
    Unknown,
}

impl ErrorKind {
    /// 机器可读语义（日志 / 诊断用，不进主界面）。
    pub fn label(self) -> &'static str {
        match self {
            ErrorKind::NetworkTimeout => "network_timeout",
            ErrorKind::ProxyError => "proxy_error",
            ErrorKind::MirrorUnreachable => "mirror_unreachable",
            ErrorKind::PermissionDenied => "permission_denied",
            ErrorKind::CorruptedFile => "corrupted_file",
            ErrorKind::MissingConfig => "missing_config",
            ErrorKind::Unknown => "unknown",
        }
    }

    /// 该类别默认的稳定错误码与动作。
    fn defaults(self) -> (&'static str, &'static str) {
        match self {
            ErrorKind::NetworkTimeout => ("E_TIMEOUT", "重试"),
            ErrorKind::ProxyError => ("E_PROXY", "检查代理"),
            ErrorKind::MirrorUnreachable => ("E_MIRROR", "切换镜像"),
            ErrorKind::PermissionDenied => ("E_PERMISSION", "检查权限"),
            ErrorKind::CorruptedFile => ("E_CORRUPT", "重试"),
            ErrorKind::MissingConfig => ("E_MISSING_CONFIG", "重新配置"),
            ErrorKind::Unknown => ("E_UNKNOWN", "重试"),
        }
    }
}

/// 一条已经本地化、可直接呈现给用户的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizedError {
    pub kind: ErrorKind,
    /// 稳定机器码（如 `E_TIMEOUT` / `E_MIRROR_GONE`）。
    pub code: &'static str,
    /// 一句中文原因，永远不含原始 URL / 英文堆栈。
    pub message: String,
    /// 简短可执行动作（如 `重试` / `切换镜像` / `检查代理`）。
    pub action: &'static str,
}

impl LocalizedError {
    fn new(
        kind: ErrorKind,
        code: &'static str,
        message: impl Into<String>,
        action: &'static str,
    ) -> Self {
        Self {
            kind,
            code,
            message: message.into(),
            action,
        }
    }

    /// 用类别默认码 / 动作构造。
    fn of(kind: ErrorKind, message: impl Into<String>) -> Self {
        let (code, action) = kind.defaults();
        Self::new(kind, code, message, action)
    }
}

/// 出现这些串就说明文本还是底层英文 / URL 堆栈，不能原样呈现。
const ENGLISH_STACK_MARKERS: &[&str] = &[
    "error sending request",
    "for url (",
    "reqwest",
    "hyper",
    "dns error",
    "os error",
    "connection refused",
    "connection reset",
    "connection closed",
    "connection aborted",
    "reset by peer",
    "timed out",
    "timeout",
    "tcp connect",
    "tls handshake",
    "broken pipe",
    "unexpected eof",
    "invalid zip",
    "corrupt",
    "permission denied",
    "access is denied",
    "no such file",
    "not found",
    "invalid utf-8",
    "failed to lookup",
    "network is unreachable",
    "socket hang up",
    "http://",
    "https://",
    "status code",
    "error:",
    "panicked at",
];

fn has_cjk(text: &str) -> bool {
    text.chars().any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
}

fn has_english_stack(lowered: &str) -> bool {
    ENGLISH_STACK_MARKERS
        .iter()
        .any(|needle| lowered.contains(needle))
}

fn is_code_neighbor(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '.'
}

/// 独立出现的状态码（不被十六进制 / 小数邻接，避免把哈希里的 `502` 当状态码）。
fn contains_standalone_code(lowered: &str, code: u16) -> bool {
    let needle = code.to_string();
    let bytes = lowered.as_bytes();
    let mut from = 0usize;
    while let Some(offset) = lowered[from..].find(needle.as_str()) {
        let start = from + offset;
        let end = start + needle.len();
        let before_ok = start == 0 || !is_code_neighbor(bytes[start - 1] as char);
        let after_ok = end >= bytes.len() || !is_code_neighbor(bytes[end] as char);
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// 从英文/中文混合外壳里抽 HTTP 状态码（只有显式 `HTTP 404` / `status code 503`
/// 这类写法才算数；裸数字交给调用方在「非中文」分支再认，避免误伤「已下载 500 字节」）。
fn http_status_of(lowered: &str) -> Option<u16> {
    for marker in ["http ", "http/", "status code ", "status "] {
        let mut from = 0usize;
        while let Some(offset) = lowered[from..].find(marker) {
            let start = from + offset + marker.len();
            let rest = lowered[start..].trim_start_matches(|c: char| c == ':' || c == '=' || c == ' ');
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(code) = digits.parse::<u16>() {
                if (100..600).contains(&code) {
                    return Some(code);
                }
            }
            from = start;
        }
    }
    None
}

/// 裸状态码（`404` / `429 Too Many Requests`）；只在文本本身还是英文底层串时才用。
fn bare_status_code(lowered: &str) -> Option<u16> {
    for code in [400u16, 401, 403, 404, 410, 429, 500, 502, 503, 504] {
        if contains_standalone_code(lowered, code) {
            return Some(code);
        }
    }
    None
}

fn hit(lowered: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| lowered.contains(needle))
}

fn http_error(code: u16) -> LocalizedError {
    match code {
        401 | 403 | 404 | 410 => LocalizedError::new(
            ErrorKind::MirrorUnreachable,
            "E_MIRROR_GONE",
            "下载地址已失效（文件不存在或没有访问权限）",
            "切换镜像",
        ),
        408 => LocalizedError::of(ErrorKind::NetworkTimeout, "网络请求超时，请检查网络后重试"),
        429 => LocalizedError::new(
            ErrorKind::MirrorUnreachable,
            "E_MIRROR_LIMIT",
            "请求过于频繁（镜像源限流），请稍后重试",
            "重试",
        ),
        code if code >= 500 => LocalizedError::new(
            ErrorKind::MirrorUnreachable,
            "E_MIRROR_DOWN",
            "下载服务暂时不可用，请稍后重试",
            "切换镜像",
        ),
        code => LocalizedError::new(
            ErrorKind::Unknown,
            "E_HTTP",
            format!("请求失败（服务返回 {code}），请稍后重试"),
            "重试",
        ),
    }
}

/// 已是中文短句：原文保留，只补语义类别供调用方决定动作。
fn preserve_chinese(raw: &str) -> LocalizedError {
    let kind = if raw.contains("超时") || raw.contains("限流") {
        ErrorKind::NetworkTimeout
    } else if raw.contains("代理") {
        ErrorKind::ProxyError
    } else if raw.contains("权限") || raw.contains("拒绝访问") {
        ErrorKind::PermissionDenied
    } else if raw.contains("校验") || raw.contains("损坏") || raw.contains("截断") || raw.contains("不完整") {
        ErrorKind::CorruptedFile
    } else if raw.contains("镜像") || raw.contains("地址已失效") {
        ErrorKind::MirrorUnreachable
    } else if raw.contains("配置") || raw.contains("不存在") || raw.contains("未找到") || raw.contains("缺少") {
        ErrorKind::MissingConfig
    } else {
        ErrorKind::Unknown
    };
    LocalizedError::of(kind, raw)
}

/// 把任意底层错误文本分类成本地化错误。
pub fn classify_error(raw: &str) -> LocalizedError {
    let raw = raw.trim();
    if raw.is_empty() {
        return LocalizedError::of(ErrorKind::Unknown, "操作失败，请稍后重试");
    }
    let lowered = raw.to_ascii_lowercase();

    // HTTP 状态码优先：外壳是中文（`HTTP 404：下载失败`）也统一走映射。
    if let Some(code) = http_status_of(&lowered) {
        return http_error(code);
    }

    // 已是中文短句且不含底层英文串：保留原文。
    if has_cjk(raw) && !has_english_stack(&lowered) {
        return preserve_chinese(raw);
    }

    // 非中文文本里的裸状态码（`429 Too Many Requests` / `503`）。
    if let Some(code) = bare_status_code(&lowered) {
        return http_error(code);
    }

    // 权限（`access is denied` / `os error 5`）。
    if hit(
        &lowered,
        &[
            "access is denied",
            "permission denied",
            "permission_denied",
            "os error 5",
            "eacces",
            "operation not permitted",
        ],
    ) || raw.contains("拒绝访问")
        || raw.contains("权限不足")
    {
        return LocalizedError::of(
            ErrorKind::PermissionDenied,
            "没有权限访问目标位置，请检查权限或用管理员身份重试",
        );
    }

    // 文件损坏 / 校验失败 / 内容截断。
    if hit(
        &lowered,
        &[
            "corrupt",
            "invalid zip",
            "checksum",
            "sha256",
            "crc32",
            "invalid archive",
            "not a zip",
        ],
    ) || raw.contains("校验")
    {
        return LocalizedError::of(
            ErrorKind::CorruptedFile,
            "安装包校验失败（文件可能被截断或被篡改），请重试",
        );
    }
    if hit(&lowered, &["invalid utf-8", "utf-8", "utf8"]) {
        return LocalizedError::new(
            ErrorKind::CorruptedFile,
            "E_INDEX",
            "下载内容不是有效的插件索引，请检查索引地址",
            "切换镜像",
        );
    }
    if hit(&lowered, &["unexpected eof", "early eof", "truncated"]) {
        return LocalizedError::of(ErrorKind::CorruptedFile, "下载内容不完整（连接被中断），请重试");
    }

    // 超时。
    if hit(
        &lowered,
        &["timed out", "timeout", "etimedout", "deadline has elapsed"],
    ) {
        return LocalizedError::of(ErrorKind::NetworkTimeout, "网络请求超时，请检查网络后重试");
    }

    // 代理 / 连接被拒 / TLS：请求发不出去。
    if hit(
        &lowered,
        &[
            "proxy",
            "error sending request",
            "connection refused",
            "connection reset",
            "connection closed",
            "connection aborted",
            "reset by peer",
            "broken pipe",
            "socket hang up",
            "tcp connect",
            "network is unreachable",
            "tls handshake",
            "invalid peer certificate",
            "certificate",
        ],
    ) {
        return LocalizedError::of(
            ErrorKind::ProxyError,
            "网络请求失败，请检查代理或镜像源后重试",
        );
    }

    // DNS / 域名解析失败（只认真正的解析失败特征 —— 不能按 `"hf-mirror"` /
    // `"huggingface"` / `"github"` / `"mirror"` 这类宽泛子串匹配，否则 404 / 超时 /
    // 断流会被整片吞成「无法连接镜像源」）。
    if hit(
        &lowered,
        &[
            "dns error",
            "failed to lookup address",
            "could not resolve",
            "name or service not known",
            "nodename nor servname",
        ],
    ) {
        return LocalizedError::of(ErrorKind::MirrorUnreachable, "无法连接镜像源，请切换镜像后重试");
    }

    // 配置文件 / 文件缺失。
    if hit(
        &lowered,
        &[
            "no such file",
            "not found",
            "missing",
            "not configured",
            "does not exist",
            "os error 2",
            "enoent",
        ],
    ) {
        return LocalizedError::of(
            ErrorKind::MissingConfig,
            "缺少必要的文件或配置，请先完成初始化或重新配置",
        );
    }

    // 兜底：原始英文串绝不吐给用户。
    LocalizedError::of(ErrorKind::Unknown, "操作失败，请稍后重试")
}

/// 直接取一句可呈现给用户的中文原因（原始文本由调用方自行记日志）。
pub fn friendly_error_message(raw: &str) -> String {
    classify_error(raw).message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_network_timeout() {
        let localized = classify_error("operation timed out");
        assert_eq!(localized.kind, ErrorKind::NetworkTimeout);
        assert_eq!(localized.code, "E_TIMEOUT");
        assert_eq!(localized.action, "重试");
        assert!(localized.message.contains("超时"));
    }

    #[test]
    fn classifies_proxy_error() {
        let raw = "所有下载地址都失败了（2）：https://example.com/a.zip：error sending request for url (https://example.com/a.zip)";
        let localized = classify_error(raw);
        assert_eq!(localized.kind, ErrorKind::ProxyError);
        assert_eq!(localized.action, "检查代理");
        assert!(!localized.message.contains("error sending request"));
        assert!(!localized.message.contains("https://"));
        assert_eq!(
            classify_error("connect error: connection refused").kind,
            ErrorKind::ProxyError
        );
    }

    #[test]
    fn classifies_mirror_unreachable() {
        assert_eq!(
            classify_error("dns error: failed to lookup address information").kind,
            ErrorKind::MirrorUnreachable
        );
        assert_eq!(
            classify_error("GET https://hf-mirror.com/x.bin: 429 Too Many Requests").kind,
            ErrorKind::MirrorUnreachable
        );
        let gone = classify_error("HTTP 404：下载失败");
        assert_eq!(gone.kind, ErrorKind::MirrorUnreachable);
        assert_eq!(gone.action, "切换镜像");
        assert_eq!(gone.message, "下载地址已失效（文件不存在或没有访问权限）");
        assert_eq!(
            classify_error("github release 503").message,
            "下载服务暂时不可用，请稍后重试"
        );
    }

    #[test]
    fn mirror_host_names_alone_do_not_swallow_into_mirror_unreachable() {
        // 只出现 `hf-mirror` / `huggingface` / `github` / `mirror` 这类主机名子串，
        // 不能再被吞成「无法连接镜像源，请切换镜像后重试」。
        for raw in [
            "huggingface repo metadata mismatch",
            "hf-mirror response body truncated",
            "github api returned an unexpected payload",
            "mirror manifest schema version 9 unsupported",
        ] {
            let localized = classify_error(raw);
            assert_ne!(
                localized.message, "无法连接镜像源，请切换镜像后重试",
                "{raw} 不该落到宽泛的镜像源兜底"
            );
        }
        // 真正的 DNS 解析失败仍然照旧归类。
        assert_eq!(
            classify_error("could not resolve host: hf-mirror.com").kind,
            ErrorKind::MirrorUnreachable
        );
        assert_eq!(
            classify_error("nodename nor servname provided, or not known").kind,
            ErrorKind::MirrorUnreachable
        );
    }

    #[test]
    fn classifies_permission_denied() {
        let localized = classify_error("failed to write config: Access is denied. (os error 5)");
        assert_eq!(localized.kind, ErrorKind::PermissionDenied);
        assert_eq!(localized.action, "检查权限");
        assert_eq!(classify_error("permission denied").kind, ErrorKind::PermissionDenied);
    }

    #[test]
    fn classifies_corrupted_file() {
        let localized = classify_error("invalid zip archive: corrupt deflate stream");
        assert_eq!(localized.kind, ErrorKind::CorruptedFile);
        assert_eq!(localized.action, "重试");
        assert_eq!(
            classify_error("unexpected eof while reading body").kind,
            ErrorKind::CorruptedFile
        );
    }

    #[test]
    fn classifies_missing_config() {
        let localized = classify_error("No such file or directory (os error 2)");
        assert_eq!(localized.kind, ErrorKind::MissingConfig);
        assert_eq!(localized.action, "重新配置");
    }

    #[test]
    fn classifies_unknown_and_empty() {
        let localized = classify_error("something totally exotic happened");
        assert_eq!(localized.kind, ErrorKind::Unknown);
        assert_eq!(localized.message, "操作失败，请稍后重试");
        assert_eq!(classify_error("   ").kind, ErrorKind::Unknown);
    }

    #[test]
    fn preserves_chinese_text() {
        // 已是中文短句：原文保留，不叠一层兜底。
        let chinese = "这个插件的清单里没有声明依赖";
        assert_eq!(friendly_error_message(chinese), chinese);
        assert_eq!(classify_error(chinese).kind, ErrorKind::Unknown);
        let proxy = "代理启动失败";
        assert_eq!(friendly_error_message(proxy), proxy);
        assert_eq!(classify_error(proxy).kind, ErrorKind::ProxyError);
    }

    #[test]
    fn strips_reqwest_url_stacks() {
        let raw = "error sending request for url (https://mirror.example.com/pkg.zip?token=secret)";
        let friendly = friendly_error_message(raw);
        assert!(!friendly.contains("error sending request"));
        assert!(!friendly.contains("https://"));
        assert!(!friendly.contains("token"));
        // 十六进制串里的 502 不能被当成 HTTP 502。
        let hash = "sha256 mismatch: ab502cd9ef";
        assert_eq!(classify_error(hash).kind, ErrorKind::CorruptedFile);
    }
}
