// core-agent/src/stream_recovery.rs
//
// Split Batch 13：截断/非法 tool_use 的有界自动恢复 + 订阅式网关的附加请求头（自 lib.rs 机械搬出，零行为变更）。
// lib.rs 以 `use stream_recovery::*;` 保持调用点不加前缀。
//

use super::*;

// ── 截断/非法 tool_use 的有界自动恢复（CMD-087）──────────────────────
//
// `stage2-ood-01`：模型把 `max_tokens` 耗在长 thinking + `Write` 上时，工具入参会以
// 半截 JSON 到达（`EOF while parsing a string`）。旧实现直接 `finish_error` 结束整个
// 回合，用户任务白丢。这里的处置是**先自愈、只兜底两次**：不在流上重试（已经吐给前端
// 的内容会重复），而是追加一条简短的 user 纠偏消息，让模型精简思考后把大写入拆小重发。

/// 每个回合最多连续自动恢复几次被截断/非法的 `tool_use`；用完才退回 `finish_error`。
pub(crate) const MAX_TRUNCATED_TOOL_RECOVERIES: usize = 2;
/// Batch B：本回合最多自动续推几次「只预告、不发工具调用」的空转。
pub(crate) const MAX_ANNOUNCEMENT_RECOVERIES: usize = 2;
/// Batch B：本回合最多因 SSE 传输层瞬断重发几次请求（退避 1500ms / 3000ms）。
pub(crate) const MAX_SSE_RETRIES: usize = 2;
/// Batch B：SSE 瞬断重试的退避毫秒数（按第 N 次重试取下标，越界取最后一个）。
pub(crate) const SSE_RETRY_BACKOFF_MS: &[u64] = &[1500, 3000];

/// 这次 JSON 解析失败是否属于「输出被长度上限截断」。
///
/// `stop_reason == max_tokens` 是最强证据；部分兼容端点不回报它，但 serde 的 EOF 类
/// 错误（`EOF while parsing ...` / `unexpected end of ...` / `unterminated ...`）
/// 同样只会在字节流被截断时出现。它只用来给恢复消息定性（截断 vs 语法非法）；
/// 两类失败都**不执行**、都走同一条有界恢复路径。
pub(crate) fn is_truncated_tool_failure(error: &str, stop_reason: Option<&str>) -> bool {
    if stop_reason.is_some_and(|s| s.eq_ignore_ascii_case("max_tokens")) {
        return true;
    }
    let e = error.to_ascii_lowercase();
    e.contains("eof while parsing")
        || e.contains("unexpected end of")
        || e.contains("unterminated")
}

/// 有界恢复决策（纯函数，便于单测）：返回要追加的 user 消息；`None` = 不恢复。
///
/// `attempts` 是本回合**连续**已经恢复过的次数：0/1 允许恢复（第 1、2 次），2 起用尽
/// （第 3 次连续失败才退回 `finish_error`）。只要中间有一轮工具参数成功解析，调用方
/// 就会把计数清零 —— 「连续」是严格意义上的连续。
///
/// 截断（`max_tokens` / EOF）与其它 JSON 语法错误都恢复：坏调用永不执行，让模型自己
/// 把大写入拆小重发，比整轮 `error_during_execution` 划算得多。
pub(crate) fn tool_json_recovery(
    tool: &str,
    error: &str,
    stop_reason: Option<&str>,
    attempts: usize,
) -> Option<String> {
    if attempts >= MAX_TRUNCATED_TOOL_RECOVERIES {
        return None;
    }
    let reason = if is_truncated_tool_failure(error, stop_reason) {
        format!("被输出长度上限截断（{error}）")
    } else {
        format!("不是合法 JSON（{error}）")
    };
    Some(format!(
        "上一轮工具调用（{tool}）的参数 {reason}，本次调用未执行。请勿原样重发这一大段调用：先大幅精简思考过程，再把大文件写入拆成多次较小的增量 ApplyPatch 或 Edit 调用（先写骨架，再分段补全；每次只改一小块）。"
    ))
}

/// CMD-107（S-4）：`max_tokens` 却**一个工具调用都没发出**的早退判定（纯函数，便于单测）。
///
/// `stop_reason == max_tokens` + 零工具调用 + 可见正文很短（< 300 字符）= 输出被长度上限
/// 截断在「开场白」上，工具一个都还没发出来。旧实现把它当 `"success"` 收口，用户的任务
/// 静悄悄断在半句话上（`S-4`）。判据与截断 `tool_use` 的恢复同源，上限也共用同一配额。
pub(crate) fn should_recover_pre_tool_max_tokens(
    stop_reason: Option<&str>,
    has_tool_use: bool,
    visible_text: &str,
    recoveries: usize,
) -> bool {
    stop_reason.is_some_and(|s| s.eq_ignore_ascii_case("max_tokens"))
        && !has_tool_use
        && visible_text.trim().chars().count() < 300
        && recoveries < MAX_TRUNCATED_TOOL_RECOVERIES
}

impl Cfg {
    pub(crate) fn from_env() -> Result<Self, String> {
        let base = std::env::var("LUNAC_AGENT_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or("LUNAC_AGENT_BASE_URL is not set")?;
        let token = std::env::var("LUNAC_AGENT_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or("LUNAC_AGENT_TOKEN is not set")?;
        let model = std::env::var("LUNAC_AGENT_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or("LUNAC_AGENT_MODEL is not set")?;

        // 协议判定：`LUNAC_AGENT_PROVIDER` 显式声明优先，未声明则看 base_url
        // （末尾 `/anthropic` / `api.openai.com` / `openrouter.ai` / `/v1/chat/completions`），
        // 其余一律 Anthropic —— 老配置的行为 100% 不变。
        let provider_env = std::env::var("LUNAC_AGENT_PROVIDER").ok();
        let api_protocol = protocol::resolve_protocol(provider_env.as_deref(), &base);
        let endpoint = protocol::build_endpoint(api_protocol, &base);
        let client = build_http_client(&endpoint, CONNECT_TIMEOUT_SECS, REQUEST_TIMEOUT_SECS)?;

        let extra_headers = resolve_extra_headers(&model, &base, &token);

        Ok(Self {
            client,
            endpoint,
            protocol: api_protocol,
            token,
            extra_headers,
            model,
            thinking: Cell::new(Thinking::from_env()),
            last_input: Cell::new(0),
            last_compact: Cell::new(0),
            sub: Arc::new(SubagentUsage::default()),
            review: Arc::new(SubagentUsage::default()),
        })
    }

    /// 给**后台复盘线程**用的独立副本：同一个端点 / 凭据 / 模型 / 已解析的思考形态，
    /// 但 HTTP 客户端与两个 `Cell` 都是新的。
    ///
    /// 为什么不能把 `&Cfg` 传进线程：`Cfg` 含 `Cell` ⇒ 不是 `Sync`，`&Cfg` 无法跨线程。
    /// 也不能把主循环那份 move 进去再还回来 —— 那要求主循环在复盘期间放弃 `cfg`，
    /// 徒增一类状态（「cfg 现在在谁手上」）。
    ///
    /// `thinking` 取**当前已跑通并缓存**的那个形态（400 降级的结果）：复盘不必再走一遍
    /// 降级链 —— 能问到第 10 轮，说明主请求至少成功过一次（同子代理的做法）。
    /// 两个 `Cell` 归零是对的：复盘是独立的短对话，没有「上一轮实测体积」可言。
    /// `sub` 是**唯一被共享的字段**（`Arc::clone`）：子代理与复盘烧的 token 是同一笔账，
    /// 各记各的等于把它们的用量丢在副本里（2026-09-29）。
    pub(crate) fn detached(&self) -> Result<Cfg, String> {
        // 与主客户端同一个构造口：端点若仍是回环，副本也必须禁用代理（§规范 5）
        let client = build_http_client(&self.endpoint, CONNECT_TIMEOUT_SECS, REQUEST_TIMEOUT_SECS)?;
        Ok(Cfg {
            client,
            endpoint: self.endpoint.clone(),
            protocol: self.protocol,
            token: self.token.clone(),
            extra_headers: self.extra_headers.clone(),
            model: self.model.clone(),
            thinking: Cell::new(self.thinking.get()),
            last_input: Cell::new(0),
            last_compact: Cell::new(0),
            sub: Arc::clone(&self.sub),
            review: Arc::clone(&self.review),
        })
    }
}

// ── 订阅式网关的附加请求头（2026-11-21）─────────────────────────────
//
// 为什么要有这一层：主请求只发 `authorization` / `anthropic-version` /
// `content-type` 三个头（见四处 `model_post` 调用点），而有些**订阅制**网关在自家的
// Anthropic 兼容接口上还要求自己的会话头 —— opencode 的 Go 版缺 `x-opencode-session`
// 直接回 `MissingSessionID`。与其为每家供应商在源码里加分支（加一家就得重编一次），
// 这里开一个配置化的通用出口：
//
// ```json
// { "extra_headers": { "x-opencode-session": "${session}" } }
// ```
//
// 值里可用占位符：`${session}` = 本进程会话 id（`session_id()`），`${model}` = 当前
// 模型名，`${env:NAME}` = 同名环境变量（未设置 ⇒ 整条头丢弃）。头名大小写不敏感，
// 保留头（见 [`RESERVED_HEADERS`]）跳过并告警。

/// 请求构造处自己决定的头，配置层不该覆盖它们。
///
/// `authorization` / `anthropic-version` / `content-type` 与请求体强绑定，`accept`
/// 决定流式与否（`text/event-stream`）—— 让配置文件改它们等于给「请求长什么样」开
/// 第二个真相来源，出问题时两处都要怀疑。
pub(crate) const RESERVED_HEADERS: [&str; 4] =
    ["authorization", "anthropic-version", "content-type", "accept"];

/// 解析一份「头名 → 头值」JSON 对象（纯函数，单测不碰 env）。
///
/// 值接受 string / number / bool（后两者按 `to_string` 处理）；`null`、空串、空头名
/// 整条跳过 —— 一个空的头值只会让服务端 400，不如当成「没配」。
pub(crate) fn parse_extra_headers(raw: &str, source: &str) -> Result<Vec<(String, String)>, String> {
    let value: Value =
        serde_json::from_str(raw).map_err(|e| format!("{source} 不是合法 JSON：{e}"))?;
    let Some(object) = value.as_object() else {
        return Err(format!("{source} 必须是 JSON 对象（头名 → 头值）"));
    };
    let mut out: Vec<(String, String)> = Vec::new();
    for (name, value) in object {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if RESERVED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
            log::warn(format!("{source}：{name} 由请求构造处决定，已忽略这条配置"));
            continue;
        }
        let text = match value {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => {
                log::warn(format!("{source}：{name} 的值不是字符串 / 数字 / 布尔，已忽略"));
                continue;
            }
        };
        if text.is_empty() {
            log::warn(format!("{source}：{name} 的值为空，已忽略"));
            continue;
        }
        out.push((name.to_string(), text));
    }
    Ok(out)
}

/// 把占位符替换成真值：`${session}` / `${model}` / `${env:NAME}`。
///
/// 认不出的占位符**原样保留**（多半是用户打错，留在头值里比悄悄吞掉更容易看出来）；
/// 但 `${env:NAME}` 指向的环境变量不存在或为空 ⇒ 返回 `None`，调用方据此**整条丢弃**
/// 这个头：往请求里塞字面量 `${env:OPENCODE_KEY}` 只会换来 401，不如不带。
pub(crate) fn substitute_placeholders(value: &str, session: &str, model: &str) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    let mut dropped = false;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            // 没有闭合 ⇒ 后面的部分当纯文本（不猜用户想写什么）。
            out.push_str(&rest[start..]);
            return if dropped { None } else { Some(out) };
        };
        let name = &after[..end];
        match name {
            "session" => out.push_str(session),
            "model" => out.push_str(model),
            other if other.starts_with("env:") => {
                let key = other[4..].trim();
                match std::env::var(key) {
                    Ok(v) if !v.trim().is_empty() => out.push_str(v.trim()),
                    _ => dropped = true,
                }
            }
            other => {
                out.push_str("${");
                out.push_str(other);
                out.push('}');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    if dropped {
        None
    } else {
        Some(out)
    }
}

/// 附加请求头的**原始**配置（占位符未替换），进程内只解析一次。
///
/// 两个来源，前者优先：
///   ① 环境变量 `LUNAC_AGENT_EXTRA_HEADERS`（JSON 对象，宿主可注入）；
///   ② `<exe 根>\config\ai.json` 的 `extra_headers` 字段 —— 根由 `LUNAC_SKILLS_DIR`
///      （`<根>\skills`）的父目录反推。留这一条是因为宿主那层是 Flutter 侧编译的，
///      只重编 `agent.exe` 的人也该能用上这个能力（改配置即生效，不必动宿主）。
pub(crate) fn raw_extra_headers() -> &'static Vec<(String, String)> {
    static CACHE: OnceLock<Vec<(String, String)>> = OnceLock::new();
    CACHE.get_or_init(|| {
        if let Ok(raw) = std::env::var("LUNAC_AGENT_EXTRA_HEADERS") {
            let raw = raw.trim();
            if !raw.is_empty() {
                match parse_extra_headers(raw, "LUNAC_AGENT_EXTRA_HEADERS") {
                    Ok(headers) => return headers,
                    Err(e) => log::warn(format!("{e}；改读 config\\ai.json 的 extra_headers")),
                }
            }
        }
        ai_json_extra_headers().unwrap_or_default()
    })
}

/// 从 `<exe 根>\config\ai.json` 的 `extra_headers` 读一份。读不到一律 `None`（静默）：
/// 没配这件事是最常见的情况，不该每次启动都留一行告警。
pub(crate) fn ai_json_extra_headers() -> Option<Vec<(String, String)>> {
    read_extra_headers_from(&ai_config_file()?)
}

/// [`ai_json_extra_headers`] 的纯文件半边（单测直接喂路径，不碰 env）。
pub(crate) fn read_extra_headers_from(path: &Path) -> Option<Vec<(String, String)>> {
    let text = std::fs::read_to_string(path).ok()?;
    // 用记事本 / PowerShell 5.1 手改过 ai.json 会带 UTF-8 BOM，serde_json 见到它会报
    // 「expected value at line 1 column 1」—— 这里先剥掉，免得「配置明明写了却不生效」。
    let text = text.trim_start_matches('\u{feff}');
    let value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            log::warn(format!(
                "{} 不是合法 JSON（{e}），extra_headers 已忽略",
                path.display()
            ));
            return None;
        }
    };
    let section = value.get("extra_headers")?;
    if !section.is_object() {
        log::warn(format!(
            "{}：extra_headers 必须是 JSON 对象（头名 → 头值），已忽略",
            path.display()
        ));
        return None;
    }
    let raw = serde_json::to_string(section).ok()?;
    let headers = parse_extra_headers(&raw, &path.display().to_string()).ok()?;
    if headers.is_empty() {
        return None;
    }
    log::info(format!(
        "附加请求头 {} 条（来自 {}）",
        headers.len(),
        path.display()
    ));
    Some(headers)
}

/// BE-1 P0-3：给 `opencode.ai` 端点自动补 `x-opencode-session`。
///
/// opencode 的 Go 网关在 Anthropic 兼容接口上要求这个会话头，缺了直接回
/// `MissingSessionID`。用户不配置 `extra_headers` 时也必须能跑通，所以这里在
/// 「解析完配置头、加进请求之前」补一条默认值：
///   · 只对 `base_url`（大小写不敏感）包含 `opencode.ai` 的端点生效；
///   · 已经显式配置了同名头（大小写不敏感）就**不重复添加**，配置永远优先；
///   · 其它端点（DeepSeek / Anthropic / 本地）不注入，保持原请求逐字节不变。
pub(crate) fn with_default_extra_headers(
    headers: Vec<(String, String)>,
    base_url: &str,
    session: &str,
    token: &str,
) -> Vec<(String, String)> {
    if !base_url.to_ascii_lowercase().contains("opencode.ai") {
        return headers;
    }
    let mut out = headers;
    // OpenCode Go 的鉴权口只认 `x-api-key`；Anthropic 兼容层的其它实现只认
    // `authorization: Bearer`（主请求照旧发它）。两个一起发，两种网关都能过；
    // 用户已显式配了 `x-api-key` 就用他的，不覆盖。
    if !out
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("x-api-key"))
    {
        out.push(("x-api-key".to_string(), token.to_string()));
    }
    if out
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("x-opencode-session"))
    {
        // 配置永远优先：会话头用用户的，但 `x-api-key` 仍保留（下面 push 过的那条）。
        return out;
    }
    out.push(("x-opencode-session".to_string(), oc_session_id(session)));
    out
}

/// 值形态 `ses_<session_id>`：opencode 只认自家前缀的会话 id，裸 id 等于没带。
///
/// 前缀在这里加，不动 [`session_id`] —— 那个 id 同时是日志 / 检查点 /
/// `system/init` 的归因字段，改它会连带改掉这些既有口径。
pub(crate) fn oc_session_id(session: &str) -> String {
    let bare = session.strip_prefix("sess_").unwrap_or(session);
    if bare.starts_with("ses_") {
        bare.to_string()
    } else {
        format!("ses_{bare}")
    }
}

/// 本次运行的附加头：占位符已替换，拿不到值的整条丢弃。
pub(crate) fn resolve_extra_headers(model: &str, base_url: &str, token: &str) -> Vec<(String, String)> {
    let session = session_id();
    let headers: Vec<(String, String)> = raw_extra_headers()
        .iter()
        .filter_map(|(name, value)| match substitute_placeholders(value, session, model) {
            Some(resolved) if !resolved.trim().is_empty() => {
                Some((name.clone(), resolved.trim().to_string()))
            }
            _ => {
                log::warn(format!("附加请求头 {name} 解析后为空或缺环境变量，已丢弃"));
                None
            }
        })
        .collect();
    with_default_extra_headers(headers, base_url, session, token)
}

/// 发往模型端点的 POST 构造器（摘要 / 复盘 / 主请求共用同一个客户端与端点）。
///
/// 附加头在这里统一挂上：四处调用点（摘要、主请求、流式、单发）只认这一个出口，
/// 免得「加了新供应商的头，漏改一处」—— 那类 bug 只在某个分支上出现，极难发现。
pub(crate) fn model_post(cfg: &Cfg) -> reqwest::blocking::RequestBuilder {
    let mut builder = cfg.client.post(&cfg.endpoint);
    for (name, value) in &cfg.extra_headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
}

#[cfg(test)]
mod extra_headers_tests {
    use super::{
        oc_session_id, parse_extra_headers, read_extra_headers_from, substitute_placeholders,
        with_default_extra_headers,
    };

    /// 临时目录里放一份 `ai.json`，返回 (目录, 路径)。BOM 由调用方决定是否加。
    fn write_ai_json(name: &str, body: &[u8], with_bom: bool) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("lunac-extra-headers-{name}"));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("ai.json");
        let mut bytes = Vec::new();
        if with_bom {
            bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        }
        bytes.extend_from_slice(body);
        std::fs::write(&path, &bytes).expect("write ai.json");
        (dir, path)
    }

    #[test]
    fn reads_extra_headers_from_ai_json_even_with_bom() {
        let (dir, path) = write_ai_json(
            "bom",
            br#"{"provider":"opencode","extra_headers":{"x-opencode-session":"${session}"}}"#,
            true,
        );
        let got = read_extra_headers_from(&path).expect("BOM 不该让配置失效");
        assert_eq!(
            got,
            vec![("x-opencode-session".to_string(), "${session}".to_string())]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn absent_section_or_broken_json_is_silently_none() {
        let (dir, path) = write_ai_json("absent", br#"{"provider":"deepseek"}"#, false);
        assert!(read_extra_headers_from(&path).is_none());
        let _ = std::fs::remove_dir_all(dir);

        let (dir, path) = write_ai_json("broken", br#"{ "extra_headers": "#, false);
        assert!(read_extra_headers_from(&path).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parses_object_and_keeps_custom_headers() {
        let got = parse_extra_headers(
            r#"{"x-opencode-session":"${session}","x-b":"2","x-c":true}"#,
            "test",
        )
        .unwrap();
        assert_eq!(
            got,
            vec![
                ("x-b".to_string(), "2".to_string()),
                ("x-c".to_string(), "true".to_string()),
                ("x-opencode-session".to_string(), "${session}".to_string()),
            ]
        );
    }

    #[test]
    fn rejects_non_object_and_bad_json() {
        assert!(parse_extra_headers("[]", "test").is_err());
        assert!(parse_extra_headers("{", "test").is_err());
    }

    #[test]
    fn drops_reserved_and_empty_values() {
        let got = parse_extra_headers(
            r#"{"authorization":"Bearer x","Anthropic-Version":"2023-06-01","content-type":"x",
                "accept":"text/event-stream","x-empty":"  ","x-null":null,"x-ok":"v"}"#,
            "test",
        )
        .unwrap();
        assert_eq!(got, vec![("x-ok".to_string(), "v".to_string())]);
    }

    #[test]
    fn substitutes_session_and_model() {
        let got = substitute_placeholders("s=${session};m=${model}", "sess_1_2", "m-1").unwrap();
        assert_eq!(got, "s=sess_1_2;m=m-1");
    }

    #[test]
    fn keeps_unknown_placeholder_verbatim() {
        let got = substitute_placeholders("a${nope}b", "s", "m").unwrap();
        assert_eq!(got, "a${nope}b");
    }

    #[test]
    fn missing_env_placeholder_drops_the_header() {
        let got = substitute_placeholders("Bearer ${env:LUNAC_TEST_ABSENT_HEADER_VAR}", "s", "m");
        assert_eq!(got, None);
    }

    #[test]
    fn present_env_placeholder_is_inlined_and_trimmed() {
        std::env::set_var("LUNAC_TEST_PRESENT_HEADER_VAR", "  k-42  ");
        let got = substitute_placeholders("${env:LUNAC_TEST_PRESENT_HEADER_VAR}", "s", "m");
        assert_eq!(got, Some("k-42".to_string()));
    }

    /// BE-1 P0-3：`opencode.ai` 端点自动补会话头；已有同名头时不重复；其它端点不注入。
    ///
    /// Dogfood-1：会话值必须是 `ses_<id>`，并同时带上 `x-api-key`（OpenCode Go 的鉴权口）；
    /// 非 opencode 端点这两条都不加 —— 其它供应商的请求要逐字节不变。
    #[test]
    fn injects_opencode_session_only_when_missing_and_matching_endpoint() {
        let got = with_default_extra_headers(
            vec![("x-other".to_string(), "v".to_string())],
            "https://OpenCode.ai/inference/go",
            "sess_123",
            "tok-9",
        );
        assert_eq!(
            got,
            vec![
                ("x-other".to_string(), "v".to_string()),
                ("x-api-key".to_string(), "tok-9".to_string()),
                ("x-opencode-session".to_string(), "ses_123".to_string()),
            ]
        );

        // 已经显式配置（大小写不敏感）⇒ 会话头保留用户的，`x-api-key` 仍补上。
        let configured = vec![("X-OpenCode-Session".to_string(), "user-value".to_string())];
        assert_eq!(
            with_default_extra_headers(
                configured.clone(),
                "https://opencode.ai/inference/go",
                "sess_123",
                "tok-9",
            ),
            vec![
                ("X-OpenCode-Session".to_string(), "user-value".to_string()),
                ("x-api-key".to_string(), "tok-9".to_string()),
            ]
        );

        // 非 opencode 端点（DeepSeek）⇒ 原样返回，两条都不注入。
        let deepseek = vec![("x-other".to_string(), "v".to_string())];
        assert_eq!(
            with_default_extra_headers(
                deepseek.clone(),
                "https://api.deepseek.com",
                "sess_123",
                "tok-9",
            ),
            deepseek
        );
    }

    /// 会话 id 前缀归一：`sess_…` 换成 `ses_…`，已经是 `ses_…` 的不再叠加。
    #[test]
    fn opencode_session_id_is_prefixed_once() {
        assert_eq!(oc_session_id("sess_42_1700000000000"), "ses_42_1700000000000");
        assert_eq!(oc_session_id("ses_42"), "ses_42");
        assert_eq!(oc_session_id("42"), "ses_42");
    }
}

