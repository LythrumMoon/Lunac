//! Turn media + turn-scoped tool helpers (moved verbatim out of `lib.rs`).
//!
//! Split Batch 16: pure mechanical move, zero behavior change.
//! Call sites keep using unprefixed names via `mod turn_media; use turn_media::*;` in `lib.rs`.

use super::*;

// ── 图片附件（A8，2026-09-20）────────────────────────────────────
//
// stdin 的 user 消息里可以带 `{"type":"image","source":{"type":"file","path":"…"}}`
// 块 —— **只传路径、不传字节**：
//   · 前端三种来源（粘贴 / 拖拽 / 文件对话框）本来就已经落成路径，不必再读一遍文件；
//   · 几 MB 的 base64 不必过 IPC 管道，也不占前端的字符串内存。
// 字节由这里按路径读出来、转成端点要的 base64 块（契约见 ai-spec §3.5「图片附件」）。
//
// **开关在前端**（设置面板「模型支持图片输入」，落在 `config\ai.json`）：发给不支持
// 视觉的端点（如 DeepSeek 官方端点）会 400 ⇒ 默认关、由用户显式打开。agent 侧因此
// 不做二次判定：收到就发，只有「读不出来」才如实上报（`system/attachment_note`）。
//
/// 一条消息里的图片张数上限（端点侧另有总量限制，这里先卡住明显失控的情况）
pub(crate) const MAX_IMAGE_FILES: usize = 10;
/// 单张图片的原始字节上限。端点的 5 MB 通常按 base64 后算，而 base64 膨胀约 4/3
/// ⇒ 原始字节卡在 3.5 MB 以内才不会越线。
pub(crate) const MAX_IMAGE_BYTES: u64 = 3_500_000;

/// 按**魔术字节**判图片类型（不信扩展名：改过名的文件、剪贴板落盘的 `.png` 都可能
/// 是别的东西）。只认端点支持的四种 —— 其余（BMP / TIFF / ICO …）宁可退回「路径文本」
/// 那条老路，也不发一个必然被端点拒的块。
pub(crate) fn image_media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// BMP → PNG（端点不收 BMP，但用户从剪贴板 / 截图工具拿到的常常就是 BMP）。
///
/// 与其把这张附件「跳过」并提示用户（用户 2026-12-05 口径：这条提示只该在**真发不出去**
/// 的时候出现），不如就地转码：BMP 无损转 PNG 体积还更小。解码失败返回 `None`，
/// 由调用方照旧如实上报原因。
pub(crate) fn bmp_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    if !bytes.starts_with(b"BM") {
        return None;
    }
    use ::image::ImageEncoder as _;
    let img = ::image::load_from_memory_with_format(bytes, ::image::ImageFormat::Bmp)
        .ok()?
        .to_rgba8();
    let mut png: Vec<u8> = Vec::new();
    ::image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            ::image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(png)
}

/// 一条 `image` 块里声明的路径（报错时用来指认是哪张图）。
pub(crate) fn image_src_path(block: &Value) -> String {
    block
        .pointer("/source/path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 取出消息里的图片块（原样，未解析）—— 与 `extract_user_text` 读同一份 `content`。
pub(crate) fn extract_user_images(msg: &Value) -> Vec<Value> {
    msg.pointer("/message/content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("image"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// 把一条 `image` 块（`source.type = "file"`）变成端点要的 base64 块。
///
/// 刻意**不检查工作区锁 / 只读档**：路径来自**用户显式选中的附件**，不是模型自己找
/// 出来的（模型的 `Read` 照旧受锁约束）—— 而剪贴板图片本来就落在 `%TEMP%`，套锁会让
/// 最主要的那条用法直接失效（见 ai-spec §11 规则 60）。
pub(crate) fn load_image_block(block: &Value) -> Result<Value, String> {
    let src = block.get("source").ok_or("image block has no source")?;
    if src.get("type").and_then(Value::as_str) != Some("file") {
        return Err("unsupported source (only type=file is accepted)".into());
    }
    let path = image_src_path(block);
    if path.is_empty() {
        return Err("empty path".into());
    }
    let meta = std::fs::metadata(&path).map_err(|e| format!("cannot stat: {e}"))?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "{} KB exceeds the {} KB per-image limit",
            meta.len() / 1024,
            MAX_IMAGE_BYTES / 1024
        ));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("read failed: {e}"))?;
    // BMP 先转 PNG 再发（见 `bmp_to_png` 的注释），其它格式按魔数直发。
    let (media, bytes) = match image_media_type(&bytes) {
        Some(media) => (media, bytes),
        None => match bmp_to_png(&bytes) {
            Some(png) => ("image/png", png),
            None => {
                return Err(
                    "not a PNG / JPEG / GIF / WebP / BMP (checked by magic bytes)".into(),
                )
            }
        },
    };
    Ok(json!({
        "type": "image",
        "source": {
            "type": "base64",
            "media_type": media,
            "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
        },
    }))
}

/// 把消息里的图片块批量解析成端点块。
///
/// 返回 `(可用块, 未能发出的说明)`。**失败的那些不静默丢弃** —— 调用方会把它们汇总成
/// `system/attachment_note` 如实告诉用户「这张图没发出去、为什么」，否则用户只看到
/// 「模型说它看不到图」而毫无线索。原顺序保持（端点侧图文顺序有语义）。
pub(crate) fn collect_image_blocks(raw: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let mut blocks = Vec::new();
    let mut notes = Vec::new();
    for (i, b) in raw.iter().enumerate() {
        let path = image_src_path(b);
        if i >= MAX_IMAGE_FILES {
            notes.push(json!({
                "path": path,
                "reason": format!("more than {MAX_IMAGE_FILES} images in one message"),
            }));
            continue;
        }
        match load_image_block(b) {
            Ok(block) => blocks.push(block),
            Err(reason) => notes.push(json!({ "path": path, "reason": reason })),
        }
    }
    (blocks, notes)
}

// ── 单轮查询（含工具循环）────────────────────────────────────────
//
// 一轮 =「请求 → 流式解析 → 若有 tool_use 就执行并回灌 tool_result → 再请求」，
// 直到模型不再调用工具（或达到 MAX_TOOL_ROUNDS）为止，最后发一条 result。
// 失败时把 history 回滚到本轮开始前，避免半截对话污染后续上下文。

#[derive(Default)]
pub(crate) struct Block {
    pub(crate) kind: String,
    pub(crate) id: String,
    pub(crate) name: String,
    /// text / thinking 的累积内容
    pub(crate) text: String,
    /// Anthropic interleaved-thinking signature (`signature_delta`), replayed in-turn.
    pub(crate) signature: String,
    /// tool_use 的 input_json_delta 累积
    pub(crate) json: String,
    /// 端点直接在 content_block_start 里给全量 input 时用它
    pub(crate) input: Value,
}

/// 需要审批的工具：内置写类四件（Write/Edit/Cmd/PowerShell）+ WebSearch /
/// WebFetch（会把数据发往外部）+ AskUserQuestion（交互本身就是它的功能）+ 全部 MCP 工具
/// —— 后者的 handler 能跑 shell / 发 HTTP，且定义来自用户 JSON，agent 侧无权替用户判断
/// 安全性，一律交前端卡片决定。`TodoWrite` 不在其中：它只改前端那块待办面板，不碰本机
/// 任何东西。
pub(crate) fn needs_approval(name: &str) -> bool {
    tools::needs_approval(name) || mcp::is_mcp(name)
}

/// 单发模式（--print，无审批回包通道）下，一个「需审批的工具」被拒绝时的原因文本。
///
/// 为什么默认拒绝而不是默认放行：单发没有前端回 control_response 的通道，若照常发
/// control_request 就会**静默无限期挂起**（`await_approval` 已不再有 300s 超时）——
/// 用户看到的是「卡死」。默认拒绝 + 明确告知 + 非 0 退出，是最安全的默认：
/// 放行写类工具是危险动作，绝不能因为「无人值守」就默默降级为自动允许。
/// 确需放行的场景（如自建的无头流水线）用 `--unattended-allow Write,Edit,NotebookEdit`
/// 逐工具点名（只覆盖写文件三件），或用 `--dangerously-skip-permissions` 整体承担。
pub(crate) fn unattended_deny_reason(tool_name: &str) -> String {
    SINGLE_SHOT_FAILED.store(true, Ordering::Relaxed);
    elog!(
        "[agent] 单发模式（--print）无审批通道，已拒绝需审批的工具: {tool_name}\
         （如确需放行，加 --unattended-allow {tool_name}；命令类只能改用 --dangerously-skip-permissions）"
    );
    format!(
        "Denied: {tool_name} needs user approval, but --print single-shot mode has no approval \
         channel. Re-run with --unattended-allow {tool_name} (write tools only) if this tool is \
         intended, or --dangerously-skip-permissions for the whole session."
    )
}

/// M11：本次落盘实际改到的文件（用于落盘后的增量诊断）。只取第一个文件 ——
/// 500 ms 预算内先把最相关的那份报错交回去，其余留到下一次读取。
pub(crate) fn live_diag_target(name: &str, input: &Value) -> Option<String> {
    match name {
        "Write" | "Edit" => input
            .get("file_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_string),
        "ApplyPatch" => input
            .get("patch")
            .and_then(Value::as_str)
            .and_then(|patch| {
                patch.lines().find_map(|line| {
                    let line = line.trim();
                    line.strip_prefix("*** Update File:")
                        .or_else(|| line.strip_prefix("*** Add File:"))
                        .map(str::trim)
                        .filter(|path| !path.is_empty())
                        .map(str::to_string)
                })
            }),
        _ => None,
    }
}

/// 分发一次工具调用：技能（P4）→ MCP 桥（P3）→ 内置实现（P1）。
///
/// 三类工具都从这里过，所以**日志也打在这里**：名称 + 参数摘要（脱敏）+ 结果或
/// 错误 + 耗时。线上出问题（例如某个 PowerShell 调用报错）时，这是唯一能事后
/// 还原「模型到底让工具干了什么、工具回给它什么」的地方。
pub(crate) fn run_tool(
    tctx: &tools::Ctx,
    mcp_bridge: Option<&mut mcp::McpSet>,
    skill_list: &[skills::Skill],
    name: &str,
    input: &Value,
) -> Result<String, String> {
    // CMD-085：本地安全预筛（`safety_prescreen`，只记账）已删除；工具执行路径不再有这一跳。
    let started = Instant::now();
    // `MemorySearch` 的**查询词可能含敏感词** ⇒ 日志只留长度 + 哈希（见
    // `memory_search_log_args` 的理由）；其余工具仍走既有脱敏摘要。
    let args = if name == "MemorySearch" {
        memory_search_log_args(input)
    } else {
        tools::summarize_args(input)
    };
    // 单条工具输出预算的唯一出口：超预算落盘全文、只内联头尾（见 tools::apply_budget）。
    // 必须在这里做 —— 只有这一层同时拿到工具名与未经裁剪的完整输出。
    let result = dispatch_tool(tctx, mcp_bridge, skill_list, name, input).map(|out| {
        let mut out = tools::apply_budget(name, out);
        // M11：落盘后把「本次新引入的精准报错」附在工具结果里（≤500 ms，超时非阻塞降级）。
        if let Some(target) = live_diag_target(name, input) {
            if let Some(block) =
                lsp::live_diagnostics_block(tctx, &target, lsp::LIVE_DIAG_BUDGET_MS)
            {
                out.push_str("\n\n");
                out.push_str(&block);
            }
        }
        out
    });
    let ms = started.elapsed().as_millis();

    match &result {
        Ok(out) => {
            log::info(format!(
                "tool {name} ok ({ms}ms, out {} chars) args={args}",
                out.chars().count()
            ));
            log::debug(format!("tool {name} output:\n{out}"));
        }
        Err(e) => log::warn(format!("tool {name} FAILED ({ms}ms) args={args} :: {e}")),
    }
    result
}

/// `SessionSearch` 单次返回的条数默认值与上限。
/// **上限与 src-tauri 侧 `HISTORY_SEARCH_MAX_LIMIT` 必须一致**（两边各自 clamp）——
/// 取 30 是为了不让一次检索把整段上下文吃掉。
pub(crate) const SESSION_SEARCH_DEFAULT_LIMIT: u64 = 10;
pub(crate) const SESSION_SEARCH_MAX_LIMIT: u64 = 30;

/// `SessionSearch`：往期会话检索（2026-09-19，A2）。
///
/// 实现在 src-tauri 的 MCP server 侧（会话库归它所有，检索 SQL 的唯一真相源是
/// `chat_db.rs`），这里只做参数校验与转发。它**与 MCP 工具共用同一条桥**，但走的是
/// `lunac/history_search` **自定义方法** ⇒ 不弹审批卡（见 `tools::needs_approval` 的说明）。
pub(crate) fn session_search(bridge: Option<&mut mcp::McpSet>, input: &Value) -> Result<String, String> {
    let params = session_search_params(input)?;
    let Some(b) = bridge else {
        // 桥没接通（没传 --mcp-server，或 lunac.exe 起不来）⇒ 如实报错，**不编造结果**。
        return Err("往期会话检索不可用：MCP 桥未接通".into());
    };
    b.history_search(&params)
}

/// 把 `SessionSearch` 的模型入参整理成宿主 `lunac/history_search` 的参数（纯函数）。
///
/// CMD-071：除原有的 `tags` / `date` / `session` / `task` 外，新增两个便于「按标题 /
/// 标签 / 轮次」精确定位的入口：
///   · `tag` —— 单个标签（与 `tags` 合并；老宿主只认 `tags` 时也能按标签收窄）；
///   · `turn_range` —— `"12-18"` 或 `"12"`，与压缩摘要里的 `[T<start>-T<end>]` 对齐。
/// 形状在这里校验，检索规则仍归宿主（单一真相源）。未知参数由老宿主忽略。
pub(crate) fn session_search_params(input: &Value) -> Result<Value, String> {
    let query = input
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if query.is_empty() {
        return Err("缺少 query 参数：需要传入要在往期会话里检索的关键词".into());
    }
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(SESSION_SEARCH_DEFAULT_LIMIT)
        .clamp(1, SESSION_SEARCH_MAX_LIMIT) as u32;
    let mut params = serde_json::json!({ "query": query, "limit": limit });
    // 标签：`tags` 数组 + `tag` 单值合并去重（顺序保持模型给的先后）。
    let mut tags: Vec<String> = Vec::new();
    let push_tag = |tags: &mut Vec<String>, raw: &str| {
        let tag = raw.trim();
        if !tag.is_empty() && !tags.iter().any(|t| t == tag) {
            tags.push(tag.to_string());
        }
    };
    if let Some(list) = input.get("tags").and_then(Value::as_array) {
        for tag in list.iter().filter_map(Value::as_str) {
            push_tag(&mut tags, tag);
        }
    }
    if let Some(tag) = input.get("tag").and_then(Value::as_str) {
        push_tag(&mut tags, tag);
    }
    if !tags.is_empty() {
        params["tags"] = serde_json::json!(tags);
    }
    for key in ["date", "session", "task"] {
        if let Some(text) = input.get(key).and_then(Value::as_str).map(str::trim) {
            if !text.is_empty() {
                params[key] = serde_json::json!(text);
            }
        }
    }
    // 检索范围：chat / checkpoint / all。形状在这里只做非空转发，取值语义归宿主
    // （`SearchScope::parse`，单一真相源）；老宿主忽略未知参数 = 保持 chat 语义。
    if let Some(scope) = input
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
    {
        params["scope"] = serde_json::json!(scope);
    }
    if let Some(raw) = input.get("turn_range").and_then(Value::as_str) {
        if !raw.trim().is_empty() {
            params["turn_range"] = serde_json::json!(parse_turn_range(raw)?);
        }
    }
    Ok(params)
}

/// 规范化 `turn_range`：接受 `"12-18"`（闭区间）或 `"12"`（单轮），拒绝 0 与倒序。
pub(crate) fn parse_turn_range(raw: &str) -> Result<String, String> {
    let text = raw.trim();
    let (start_raw, end_raw) = match text.split_once('-') {
        Some((a, b)) => (a.trim(), b.trim()),
        None => (text, text),
    };
    let start: u32 = start_raw
        .parse()
        .map_err(|_| format!("turn_range 不合法（{text}）：需要 \"12-18\" 或 \"12\""))?;
    let end: u32 = end_raw
        .parse()
        .map_err(|_| format!("turn_range 不合法（{text}）：需要 \"12-18\" 或 \"12\""))?;
    if start == 0 || end < start {
        return Err(format!(
            "turn_range 不合法（{text}）：轮次从 1 开始，且结束不得小于开始"
        ));
    }
    Ok(if start == end {
        start.to_string()
    } else {
        format!("{start}-{end}")
    })
}

/// `MemorySearch` 单次返回条数的默认值与上限。
///
/// 与 `SESSION_SEARCH_*` 分开定义：记忆文件整份封顶 9000 字符（`MEMORY_INJECT_CHARS` 或
/// 服务端总长硬顶），条目数天然有限；这里仍设 30 的硬上限，是为了防「用户手工把文件改大」时一次检索
/// 把整段上下文吃掉（与 `SessionSearch` 同一口径，模型只需记一套条数）。
pub(crate) const MEMORY_SEARCH_DEFAULT_LIMIT: u64 = 10;
pub(crate) const MEMORY_SEARCH_MAX_LIMIT: u64 = 30;

/// `MemorySearch` 的 scope 日志标签：只认白名单，未知一律 `invalid`。
///
/// 日志里不落任意输入（同「查询只记长度 / 哈希」的理由）；这里只输出固定枚举值。
pub(crate) fn memory_search_scope_label(scope: &str) -> &'static str {
    match scope.trim().to_ascii_lowercase().as_str() {
        "" | "all" | "both" => "all",
        "global" => "global",
        "pet" => "pet",
        _ => "invalid",
    }
}

/// `MemorySearch` 的日志参数摘要：**刻意不落查询全文**。
///
/// 理由：查询词可能含用户敏感信息（地址 / 项目名 / 凭据片段）；日志常被用户贴出来求助，
/// 记全文等于把它们带出门。长度 + FNV 哈希足以做「同一查询重复了几次 / 是不是同一个词」
/// 的归因，又不可还原原文（与 `log::hash64` 的既有用途同口径）。
pub(crate) fn memory_search_log_args(input: &Value) -> String {
    let q = input.get("query").and_then(Value::as_str).unwrap_or("");
    let scope = input.get("scope").and_then(Value::as_str).unwrap_or("");
    format!(
        "query_len={} query_hash={:016x} scope={}",
        q.chars().count(),
        log::hash64(q),
        memory_search_scope_label(scope)
    )
}

/// `MemorySearch`：长期记忆的只读检索（§待办 3-9 B 项，2026-10-17）。
///
/// **只读**：正文走**既有** `fetch_memory`（`lunac/memory_read` 桥），检索内核是纯函数
/// `memory_search::search`；不写文件、不调 `Remember`、不改注入路径、不产生自动调用点。
/// 失败一律回**空结果 + reason**（桥不可用 / 记忆关闭 / 无匹配 / 参数不合法），不 panic、
/// 不抛硬错误 —— 检索不该阻断任何一轮对话。
pub(crate) fn memory_search(bridge: Option<&mut mcp::McpSet>, input: &Value) -> String {
    let query = input
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(MEMORY_SEARCH_DEFAULT_LIMIT)
        .clamp(1, MEMORY_SEARCH_MAX_LIMIT) as usize;
    // scope 缺省 = 两份都查；`all` / `both` 是同一语义的显式写法。
    let scope_arg = input
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let scope_label = memory_search_scope_label(&scope_arg);

    let (hits, reason): (Vec<(tools::MemoryScope, memory_search::Hit)>, &str) = if query.is_empty()
    {
        (Vec::new(), "missing-query")
    } else if !memory_enabled() {
        (Vec::new(), "memory-disabled")
    } else {
        let scopes: Option<Vec<tools::MemoryScope>> = match scope_arg.as_str() {
            "" | "all" | "both" => Some(vec![tools::MemoryScope::Global, tools::MemoryScope::Pet]),
            "global" => Some(vec![tools::MemoryScope::Global]),
            "pet" => Some(vec![tools::MemoryScope::Pet]),
            // 未知 scope 不猜：回空结果 + 明确原因，模型可自行改成合法值重试。
            _ => None,
        };
        match scopes {
            None => (Vec::new(), "invalid-scope"),
            Some(scopes) => match bridge {
                None => (Vec::new(), "bridge-unavailable"),
                Some(b) => {
                    // 先按 scope 读一次正文（复用既有读取函数；错误 / 空记忆都折成 None，
                    // 与注入侧同口径）。保留 bullets 是为了随后可能做的「扩展词补充检索」。
                    let mut per_scope: Vec<(tools::MemoryScope, Vec<String>)> = Vec::new();
                    for scope in scopes {
                        if let Some(raw) = fetch_memory(Some(&mut *b), scope) {
                            per_scope.push((scope, memory_search::split_bullets(&raw)));
                        }
                    }
                    let had_text = !per_scope.is_empty();
                    let mut hits: Vec<(tools::MemoryScope, memory_search::Hit)> = Vec::new();
                    for (scope, bullets) in &per_scope {
                        for hit in memory_search::search(bullets, query, limit) {
                            hits.push((*scope, hit));
                        }
                    }
                    // 跨 scope 用**同一把**排序尺子（`rank_cmp`），再统一截到 limit。
                    hits.sort_by(|a, b| memory_search::rank_cmp(&a.1, &b.1));
                    hits.truncate(limit);
                    let reason = if hits.is_empty() {
                        if had_text {
                            "no-match"
                        } else {
                            "empty-or-missing"
                        }
                    } else {
                        "ok"
                    };
                    (hits, reason)
                }
            },
        }
    };

    // 只记条数 / scope / 原因 / 查询长度与哈希 —— **绝不记查询全文**（理由见上）。
    log::info(format!(
        "MemorySearch 命中 {} 条（scope={scope_label}，reason={reason}，query_len={}，query_hash={:016x}）",
        hits.len(),
        query.chars().count(),
        log::hash64(query)
    ));
    let results: Vec<Value> = hits
        .iter()
        .map(|(scope, hit)| {
            json!({
                "scope": scope.as_str(),
                "text": hit.text,
                "score": {
                    "matched_terms": hit.matched_terms,
                    "query_terms": hit.query_terms,
                    "occurrences": hit.occurrences,
                },
                "why": format!(
                    "matched {}/{} terms, {} occurrence(s)",
                    hit.matched_terms, hit.query_terms, hit.occurrences
                ),
            })
        })
        .collect();
    json!({ "results": results, "reason": reason }).to_string()
}
