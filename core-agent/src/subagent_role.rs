// core-agent/src/subagent_role.rs
// 子代理角色（2026-10-24）：把「派子代理」从一句自由文本，收口成**可枚举的角色**。
//
// 为什么要有它：`Agent` 原先只有一个 `prompt`，工具集是「除少数几件之外的全集」，
// 于是 review / explore 类任务也能写文件、跑任意命令；模型只能从描述里猜自己该用什么工具。
// 角色把三件事绑在一起（与 `tools.rs` 的 `Agent.input_schema` 同源）：
//   ① 工具白名单（`allowed_tools`，单一真相源就是这个模块）；
//   ② 角色提示词（`prompt`，拼进子代理自己的 system，不动主对话前缀）；
//   ③ 可读的短名（`as_str`，进日志 / `task_started` 事件 / 前端框格标题）。
//
// **默认 `General` = 逐字节保持旧行为**（工具集不裁、提示词不追加），老调用方不受影响。

/// 子代理角色。`General` 是缺省值，语义 = 改造前的「无角色」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    General,
    Explore,
    Coding,
    Review,
    Research,
}

/// `Agent.input_schema.role.enum` 的取值（与 [`Role::as_str`] 必须一致）。
pub const ROLE_VALUES: [&str; 5] = ["general", "explore", "coding", "review", "research"];

/// 只读 `explore` 子代理的**软收口**轮数：到此轮注入一次「开始收口」提醒。
/// 只读探查不需要跑满整个轮数预算，早收口能直接省掉 4–8 分钟的链式思考
/// （CMD-084，`D:\test` 4-Trial A/B 实测）。
pub const EXPLORE_SOFT_ROUNDS: usize = 6;
/// 只读 `explore` 子代理的**硬上限**轮数。
pub const EXPLORE_HARD_ROUNDS: usize = 10;
/// 通用 / 复核类子代理的软收口轮数（CMD-100 从 10 收紧到 8）。
pub const LEAN_SOFT_ROUNDS: usize = 8;
/// 通用 / 复核类子代理的硬上限轮数（CMD-100 从 15 收紧到 12）。
pub const LEAN_HARD_ROUNDS: usize = 12;
/// 实现类（`coding` / `research` / 自定义）子代理的软收口轮数。
pub const DEFAULT_SOFT_ROUNDS: usize = 10;
/// 实现类（`coding` / `research` / 自定义）子代理的硬上限轮数。
pub const DEFAULT_HARD_ROUNDS: usize = 15;

/// 各角色的工具白名单。`None` = 不裁（沿用 `subagent_tool_defs()` 的结果）。
///
/// 只列**内置工具名**；桥工具（`mcp__*`）与 `Agent` 已在 `subagent_tool_defs()` 里剔除，
/// 这里不重复判。名字必须与 `tools.rs` 的 `defs()` 完全一致（PascalCase）。
const EXPLORE_TOOLS: [&str; 3] = ["Read", "Glob", "Grep"];
const CODING_TOOLS: [&str; 8] =
    ["Read", "Write", "Edit", "NotebookEdit", "Glob", "Grep", "Cmd", "PowerShell"];
/// review 需要跑测试 / 看 diff，所以保留命令类；但**不给写类**（Write / Edit / NotebookEdit）。
const REVIEW_TOOLS: [&str; 5] = ["Read", "Glob", "Grep", "Cmd", "PowerShell"];
const RESEARCH_TOOLS: [&str; 7] =
    ["Read", "Glob", "Grep", "WebSearch", "WebFetch", "WebBrowser", "ComputerUse"];

impl Role {
    /// 解析模型给的字符串。**大小写不敏感、未知值回落 `General`**（fail-open：
    /// 角色写错不该让整次派发失败；`General` 与改造前一致）。
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "explore" => Role::Explore,
            "coding" => Role::Coding,
            "review" => Role::Review,
            "research" => Role::Research,
            _ => Role::General,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::General => "general",
            Role::Explore => "explore",
            Role::Coding => "coding",
            Role::Review => "review",
            Role::Research => "research",
        }
    }

    /// 该角色的工具白名单；`None` = 不裁剪（只有 `General`）。
    pub fn allowed_tools(self) -> Option<&'static [&'static str]> {
        match self {
            Role::General => None,
            Role::Explore => Some(&EXPLORE_TOOLS),
            Role::Coding => Some(&CODING_TOOLS),
            Role::Review => Some(&REVIEW_TOOLS),
            Role::Research => Some(&RESEARCH_TOOLS),
        }
    }

    /// 默认轮数预算 `(soft, hard)`（CMD-084，CMD-100 再收紧）。
    ///
    /// **只读 `explore`**：6 轮软收口 / 10 轮硬上限，避免一次「查在哪」的审计把
    /// 4–8 分钟花在链式思考上；**`general` / `review`** 只需读证据或复核，收紧到
    /// 8 / 12（CMD-100 Trial 7&8：它们常在第 10 轮才收口，多出的 2 轮只重复读）；
    /// **`coding` / `research`** 要真正改代码、跑测试或查外部资料，保持 10 / 15。
    /// 调用方显式传 `max_rounds` 时仍以调用方为准 —— 这里只是「未显式覆盖」的默认值。
    pub const fn round_caps(self) -> (usize, usize) {
        match self {
            Role::Explore => (EXPLORE_SOFT_ROUNDS, EXPLORE_HARD_ROUNDS),
            Role::General | Role::Review => (LEAN_SOFT_ROUNDS, LEAN_HARD_ROUNDS),
            Role::Coding | Role::Research => (DEFAULT_SOFT_ROUNDS, DEFAULT_HARD_ROUNDS),
        }
    }

    /// 回灌给主对话的**报告字符上限**（2026-10-27，`docs/todo.md` §待办 3-16 P0-1）。
    ///
    /// **为什么按角色分级**：`SUBAGENT_REPORT_CHARS` 原来是 8,000 一刀切 —— 对「查一个接口
    /// 在哪」这种 explore 任务宽得离谱，子代理会把过程也写进去。三环境实验（`cache-hit-experiment.md`
    /// §6.4）实测 C 组子代理平均 **2,104 out/请求**，是主线程（687）的 3 倍，而输出单价是
    /// 未命中输入的 4 倍 ⇒ 收口线本身就是成本闸门。
    ///
    /// `General` 保持 8,000 = **逐字节旧行为**（老调用方不受影响）。
    pub const fn report_chars(self) -> usize {
        match self {
            Role::General => 8_000,
            // 只找位置 / 读片段：结论 + 路径就够，写多了必然是过程复述。
            Role::Explore => 1_500,
            // 改动 + 跑了什么 + 结果，三段式本身就占地方。
            Role::Coding => 3_000,
            // 按严重度列 findings + file:line。
            Role::Review => 2_000,
            // 结论 + 出处（URL / 路径），与 coding 同档。
            Role::Research => 3_000,
        }
    }

    /// 该角色是否走「角色常驻」（§待办 3-22 分片 4）。
    ///
    /// **只有具名角色常驻，`General` 不常驻**：`General` 的语义就是「对齐改造前的无角色」，
    /// 它承载的是互不相关的临时任务；把它们的对话串在一条会话里只会互相污染。
    /// 常驻的开关本身在 `main.rs`（`SUBAGENT_RESIDENT`，随 `--checkpoint` 打开）。
    pub fn is_resident(self) -> bool {
        !matches!(self, Role::General)
    }

    /// 工具是否在该角色的白名单里。`General` 一律放行（= 旧行为）。
    pub fn allows(self, tool: &str) -> bool {
        match self.allowed_tools() {
            None => true,
            Some(list) => list.contains(&tool),
        }
    }

    /// 角色段（拼在通用 `SUBAGENT_SYSTEM` 之后）。英文同 `SUBAGENT_SYSTEM`：给模型看的元信息。
    pub fn prompt(self) -> &'static str {
        match self {
            Role::General => "",
            Role::Explore => {
                "\nRole: explore. You are a read-only exploration subagent. Use Read / Glob / Grep \
to locate code and collect facts. Do NOT modify files and do NOT run commands. Your report must \
list the exact paths (and line ranges when useful), what you found, and what you could not verify. \
Be compact: batch related reads into as few calls as possible, and return the final report \
immediately once you have enough evidence."
            }
            Role::Coding => {
                "\nRole: coding. You are the coding subagent. Implement the requested change, run the \
relevant build/tests, and fix what you broke. You may use Write / Edit / Cmd / PowerShell. Your \
report must contain: files changed, commands run with their results, tests passed/failed, and any \
remaining risk or unverified behaviour. Be compact: batch related reads/edits into as few calls as \
possible, and return the final report immediately once verification passes."
            }
            Role::Review => {
                "\nRole: review. You are the review subagent. You may read code and run non-mutating \
commands (build, test, lint, git diff); you must NOT edit files — you cannot fix anything, so do \
not propose inline patches. Look for correctness bugs, contract violations and missing tests. Your \
report must list findings by severity with exact file:line evidence, and must END with a section \
titled `## unverified` listing every claim you could not check as `- <file:line> — <why>` \
(write `- none` if you checked everything). The main agent reads that section to decide whether \
to rework. Be compact: batch related reads/commands into as few calls as possible, and return the \
final report immediately once verification passes."
            }
            Role::Research => {
                "\nRole: research. You are the research subagent. Use WebSearch / WebFetch / \
WebBrowser for external facts, and ComputerUse when a page needs real interaction (login, \
click, fill a form, or JavaScript-rendered UI) — ComputerUse drives a background browser and \
shows it in the Preview window; close the session when done. Use Read / Glob / Grep for local \
context. Do NOT modify files. Your report must answer the question, cite the URLs or file paths \
you relied on, and separate verified facts from guesses. Be compact: batch related reads/searches \
into as few calls as possible, and return the final report immediately once verification passes."
            }
        }
    }
}

// ── 复核回执（§待办 3-22 分片 5，2026-10-31）──────────────────────
//
// 复核角色是**只读**的（工具池里没有 Write / Edit / NotebookEdit，见 `REVIEW_TOOLS`）：
// 它只能「说」，不能「改」。因此它的报告必须能被主线程**直接决策** —— 接受，或者返工。
// 这一段把报告里真正要决策的两件事抽成**确定性**摘要：有多少条 `file:line` 证据、
// 哪几条被报告自己标成了「未验证」。不做语义判断，也不替主线程拍板。

/// 回执里最多列出的未验证条目（上下文预算；超出只报总数）。
pub const MAX_UNVERIFIED_SHOWN: usize = 8;

/// 复核报告的确定性摘要。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReviewDigest {
    /// 含 `file:line` 形态证据的行数。
    pub evidence_lines: usize,
    /// `## unverified` 小节里的前 [`MAX_UNVERIFIED_SHOWN`] 条（原文照录）。
    pub unverified: Vec<String>,
    /// 该小节实际写了多少条（含未显示的部分）。
    pub unverified_total: usize,
    /// 报告里是否存在 `## unverified` 小节。
    pub has_unverified_section: bool,
}

fn is_unverified_heading(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('#') && t.to_ascii_lowercase().contains("unverified")
}

/// 一行里是否有 `path:line` 形态的引用（`src/a.rs:12`、`docs/x.md:7`）。
///
/// 只按「冒号后面全是数字」判定，不校验路径是否存在 —— 回执只报「模型有没有给证据」，
/// 证据本身对不对是 review 的活，不是这段代码的活。
fn cites_file_line(line: &str) -> bool {
    line.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '(' | ')' | '[' | ']' | '{' | '}' | '`' | ',' | ';' | '"' | '\''
            )
    })
    .any(|tok| {
        let Some((path, no)) = tok.rsplit_once(':') else {
            return false;
        };
        !path.is_empty() && !no.is_empty() && no.chars().all(|c| c.is_ascii_digit())
    })
}

fn strip_bullet(line: &str) -> &str {
    let t = line.trim();
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return rest.trim();
        }
    }
    // `1. foo` / `2) foo` 这类编号列表。
    let numbered = t
        .strip_prefix(|c: char| c.is_ascii_digit())
        .and_then(|r| r.strip_prefix(". ").or_else(|| r.strip_prefix(") ")));
    numbered.unwrap_or(t).trim()
}

fn is_none_marker(item: &str) -> bool {
    let t = item.trim().trim_end_matches('.').to_ascii_lowercase();
    matches!(t.as_str(), "none" | "n/a" | "无" | "没有" | "无未验证项")
}

/// 解析复核报告。**只认结构，不认措辞**：小节标题含 `unverified` 即可。
pub fn review_digest(report: &str) -> ReviewDigest {
    let mut d = ReviewDigest {
        evidence_lines: report.lines().filter(|l| cites_file_line(l)).count(),
        ..ReviewDigest::default()
    };
    let mut in_section = false;
    for line in report.lines() {
        if is_unverified_heading(line) {
            in_section = true;
            d.has_unverified_section = true;
            continue;
        }
        if !in_section {
            continue;
        }
        // 退到下一个标题就结束（报告可能还有别的段落）。
        if line.trim_start().starts_with('#') {
            break;
        }
        let item = strip_bullet(line);
        if item.is_empty() || is_none_marker(item) {
            continue;
        }
        d.unverified_total += 1;
        if d.unverified.len() < MAX_UNVERIFIED_SHOWN {
            d.unverified.push(item.to_string());
        }
    }
    d
}

/// 把复核报告包成「主线程可直接决策」的形态：回执在前，报告原文在后。
///
/// 回执固定三件事 —— **这一步没改任何文件**、**有多少 file:line 证据**、**哪些结论未验证**，
/// 最后一句明确「要不要返工由你决定」。字数控制在一屏内（报告本身另有角色上限）。
pub fn review_receipt(report: &str) -> String {
    let d = review_digest(report);
    let mut out = String::new();
    out.push_str("[review receipt] read-only reviewer — it cannot edit files, so nothing was changed by this step.\n");
    if d.evidence_lines == 0 {
        out.push_str("file:line evidence: none — treat every finding below as unverified.\n");
    } else {
        out.push_str(&format!(
            "file:line evidence: {} line(s).\n",
            d.evidence_lines
        ));
    }
    if !d.has_unverified_section {
        out.push_str(
            "unverified: NOT DECLARED (no `## unverified` section) — treat every claim below as unverified.\n",
        );
    } else if d.unverified_total == 0 {
        out.push_str("unverified: none declared.\n");
    } else {
        out.push_str(&format!("unverified ({}):\n", d.unverified_total));
        for item in &d.unverified {
            out.push_str(&format!("- {item}\n"));
        }
        if d.unverified_total > d.unverified.len() {
            out.push_str(&format!(
                "- …(+{} more, see the report)\n",
                d.unverified_total - d.unverified.len()
            ));
        }
    }
    out.push_str(
        "DECISION: you decide whether to rework — dispatch role=coding with the exact file:line list, or accept and say so.\n\n",
    );
    out.push_str(report);
    out
}

// ── 会话级「专职子代理」（CMD-051，2026-11-29）─────────────────────────
//
// 角色（`Role`）解决的是「工具集与报告契约」，但它只有五个枚举值，模型想派一个
// 「SQL 迁移审计」这种一次性的专职子代理时无处安放：只能把要求全塞进 `prompt`，
// 第二次派同一个专职代理又得重写一遍。
//
// 这一层把「名字 + 角色 + 专属提示词 + 工具白名单」存成**会话级档案**：
//   · 同名再次派发、且不重写这些字段 ⇒ 自动复用上一份档案（`reused = true`）；
//   · 重写其中任一字段 ⇒ 更新档案（`reused = false`）。
//
// **两条安全不变量在这一层之外的调用点落地**（`main.rs`）：
//   ① 专属提示词永远拼在 `SUBAGENT_SYSTEM + role.prompt() + 技能` **之后**；
//   ② `allowed_tools` 只做交集，绝不新增工具（不能给只读角色开出写类工具）。
//
// 档案**只活在一条会话里**：`StdinKind::SetHistory` 会调用 [`clear_specialists`]，
// 否则切会话 / 恢复旧会话会把上一段对话的专职代理带过去。

/// 一份专职子代理档案（键 = 规范化后的名字，见 [`sanitize_name`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecialistProfile {
    pub name: String,
    pub role: Role,
    pub system_prompt: String,
    pub allowed_tools: Vec<String>,
}

/// 名字字符上限（`Agent.input_schema.name` 同口径）。
pub const MAX_SPECIALIST_NAME_CHARS: usize = 24;
/// 专属提示词字符上限。
pub const MAX_SPECIALIST_PROMPT_CHARS: usize = 4_000;
/// 一条会话最多记住多少份档案（超出只影响「下次能否复用」，不影响本次派发）。
pub const MAX_SPECIALIST_PROFILES: usize = 32;

/// 一次 `Agent` 调用里的专职子代理入参（已从 JSON 摘出来，便于纯函数单测）。
#[derive(Debug, Clone, Default)]
pub struct SpecialistInput<'a> {
    pub name: &'a str,
    /// `Some` = 这次**显式**写了 `role`（决定要不要覆盖档案里的角色）。
    pub role: Option<&'a str>,
    pub system_prompt: &'a str,
    pub allowed_tools: &'a [String],
}

/// 解析结果：调用点只认这一份（角色 / 提示词 / 工具白名单 / 是否复用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSpecialist {
    pub name: String,
    pub role: Role,
    pub system_prompt: String,
    pub allowed_tools: Vec<String>,
    /// 这次是**复用**了档案里已有的专用提示词（没重新提供）。
    pub reused: bool,
}

/// 名字规范化：去首尾空白、折叠内部空白、剥掉控制字符、按字符数截到 24。
pub fn sanitize_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.chars().count() > MAX_SPECIALIST_NAME_CHARS {
        cleaned.chars().take(MAX_SPECIALIST_NAME_CHARS).collect()
    } else {
        cleaned
    }
}

/// 专属提示词清洗：保留 `\n` / `\t`（提示词是多行正文），其余控制字符一律剥掉，
/// 按字符数截到 4,000。
pub fn sanitize_prompt(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    if cleaned.chars().count() > MAX_SPECIALIST_PROMPT_CHARS {
        cleaned.chars().take(MAX_SPECIALIST_PROMPT_CHARS).collect()
    } else {
        cleaned
    }
}

/// 工具名清洗：去空白、丢空串、去重（大小写不敏感，保留首次出现的写法）。
pub fn sanitize_tools(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in raw {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        if out
            .iter()
            .any(|seen| seen.eq_ignore_ascii_case(trimmed))
        {
            continue;
        }
        out.push(trimmed.to_string());
    }
    out
}

/// 纯解析：给定档案表 + 入参 ⇒ 本次要用的档案，并把档案表更新到最新。
///
/// 判定顺序（与 CMD-051 一致）：
///   · 没写名字 ⇒ 不做任何缓存，行为与改造前一致；
///   · 名字已存在 ⇒ 只覆盖**这次真的提供**的字段，其余继承；三者都没提供 ⇒ `reused = true`；
///   · 名字是新的 ⇒ 只要带了任一自定义字段就存进档案表（满 32 份后不再新增）。
pub fn resolve_specialist(
    registry: &mut std::collections::HashMap<String, SpecialistProfile>,
    input: &SpecialistInput<'_>,
) -> ResolvedSpecialist {
    let name = sanitize_name(input.name);
    let prompt = sanitize_prompt(input.system_prompt);
    let tools = sanitize_tools(input.allowed_tools);
    // 显式写的 role 才算「提供」；空串 / 缺省一律当没写。
    let explicit_role = input
        .role
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(Role::parse);
    if name.is_empty() {
        return ResolvedSpecialist {
            name,
            role: explicit_role.unwrap_or(Role::General),
            system_prompt: prompt,
            allowed_tools: tools,
            reused: false,
        };
    }
    let key = name.to_lowercase();
    let cached = registry.get(&key).cloned();
    let (role, system_prompt, allowed_tools, reused) = match cached {
        Some(previous) => {
            // CMD-051R：重复写**同一个** role 不算「重写档案」。模型第二次派同一个
            // 专职代理时通常会照着上一次的调用再写一遍 `role: "explore"`，如果把它当成
            // 「提供了新字段」，复用标记就永远亮不起来（每次都是 `reused = false`）。
            // 只有角色**变了**才视为更新档案。
            let role_same = explicit_role.is_none_or(|r| r == previous.role);
            let reused = prompt.is_empty() && role_same && tools.is_empty();
            (
                explicit_role.unwrap_or(previous.role),
                if prompt.is_empty() {
                    previous.system_prompt.clone()
                } else {
                    prompt.clone()
                },
                if tools.is_empty() {
                    previous.allowed_tools.clone()
                } else {
                    tools.clone()
                },
                reused,
            )
        }
        None => (
            explicit_role.unwrap_or(Role::General),
            prompt.clone(),
            tools.clone(),
            false,
        ),
    };
    // 写回档案：这次解析出的形态就是下次复用的形态（提示词微调 / 角色调整都留下来）。
    let has_custom = !system_prompt.is_empty() || explicit_role.is_some() || !allowed_tools.is_empty();
    if has_custom && (registry.contains_key(&key) || registry.len() < MAX_SPECIALIST_PROFILES) {
        registry.insert(
            key,
            SpecialistProfile {
                name: name.clone(),
                role,
                system_prompt: system_prompt.clone(),
                allowed_tools: allowed_tools.clone(),
            },
        );
    }
    ResolvedSpecialist {
        name,
        role,
        system_prompt,
        allowed_tools,
        reused,
    }
}

/// 会话级档案表（`LazyLock`：`HashMap::new()` 不是 const fn，不能直接当 static 初值）。
fn specialists() -> &'static std::sync::Mutex<std::collections::HashMap<String, SpecialistProfile>>
{
    static REGISTRY: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, SpecialistProfile>>,
    > = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 用会话级档案表解析一次入参（`main.rs` 的唯一入口）。
pub fn resolve_specialist_session(input: &SpecialistInput<'_>) -> ResolvedSpecialist {
    match specialists().lock() {
        Ok(mut map) => resolve_specialist(&mut map, input),
        // 锁中毒：按「没有档案」继续 —— 派发不该因为缓存坏了就失败。
        Err(poisoned) => resolve_specialist(&mut poisoned.into_inner(), input),
    }
}

/// 清空会话档案表（`StdinKind::SetHistory` 调用）。
///
/// 切会话 / 从磁盘恢复旧会话都必须清：专职代理的名字与提示词属于**那一段对话**，
/// 留着会让新对话里的同名派发悄悄继承上一段的要求。
pub fn clear_specialists() {
    match specialists().lock() {
        Ok(mut map) => map.clear(),
        Err(poisoned) => poisoned.into_inner().clear(),
    }
}

/// 当前档案数（日志 / 单测用）。
pub fn specialist_count() -> usize {
    match specialists().lock() {
        Ok(map) => map.len(),
        Err(poisoned) => poisoned.into_inner().len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_is_case_insensitive_and_defaults_to_general() {
        assert_eq!(Role::parse("Explore"), Role::Explore);
        assert_eq!(Role::parse(" CODING "), Role::Coding);
        assert_eq!(Role::parse("review"), Role::Review);
        assert_eq!(Role::parse("research"), Role::Research);
        assert_eq!(Role::parse(""), Role::General);
        assert_eq!(Role::parse("写代码"), Role::General, "未知值 fail-open 到旧行为");
    }

    #[test]
    fn general_allows_everything_and_others_are_scoped() {
        for t in ["Read", "Write", "Cmd", "WebSearch", "McpX"] {
            assert!(Role::General.allows(t), "General 不裁工具：{t}");
        }
        assert!(Role::Explore.allows("Grep"));
        assert!(!Role::Explore.allows("Write"));
        assert!(!Role::Explore.allows("Cmd"));
        assert!(Role::Coding.allows("Edit"));
        assert!(Role::Coding.allows("Cmd"));
        assert!(!Role::Coding.allows("WebSearch"), "coding 不给联网工具");
        assert!(Role::Review.allows("Cmd"));
        assert!(!Role::Review.allows("Write"), "review 不许改文件");
        assert!(Role::Research.allows("WebFetch"));
        assert!(Role::Research.allows("ComputerUse"), "交互式网页研究必须能用 ComputerUse");
        assert!(!Role::Research.allows("Write"));
    }

    #[test]
    fn every_role_has_a_stable_name_and_prompt() {
        for r in [Role::General, Role::Explore, Role::Coding, Role::Review, Role::Research] {
            assert!(ROLE_VALUES.contains(&r.as_str()), "名字必须进 schema 枚举：{}", r.as_str());
        }
        assert!(Role::General.prompt().is_empty(), "General 不追加提示词（旧行为）");
        for r in [Role::Explore, Role::Coding, Role::Review, Role::Research] {
            assert!(r.prompt().contains("report"), "{} 必须约定报告要求", r.as_str());
            assert!(
                r.prompt().contains("Be compact"),
                "{} 必须提醒合批读取并在验证通过后立即收口",
                r.as_str()
            );
        }
    }

    #[test]
    fn only_named_roles_are_resident() {
        assert!(
            !Role::General.is_resident(),
            "general 必须保持改造前的「跑完即散」"
        );
        for r in [Role::Explore, Role::Coding, Role::Review, Role::Research] {
            assert!(r.is_resident(), "{} 应该复用上一段会话", r.as_str());
        }
    }

    /// CMD-084 P0-1 + CMD-100：explore 6/10；general / review 收紧到 8/12；
    /// coding / research 仍用实现类 10/15。
    #[test]
    fn subagent_round_caps_are_tighter_for_read_only_explore() {
        assert_eq!(Role::Explore.round_caps(), (6, 10));
        assert_eq!(Role::General.round_caps(), (8, 12));
        assert_eq!(Role::Review.round_caps(), (8, 12));
        for role in [Role::Coding, Role::Research] {
            assert_eq!(role.round_caps(), (10, 15), "{} 用实现类预算", role.as_str());
        }
        assert!(
            Role::Explore.round_caps().0 < Role::Explore.round_caps().1,
            "软收口必须早于硬上限"
        );
    }

    #[test]
    fn review_digest_counts_file_line_evidence_and_unverified_items() {
        let report = "Findings:\n\
- HIGH: unwrap on an empty list — src/tools.rs:120\n\
- LOW: stale comment — docs/x.md:7\n\
## unverified\n\
- src/main.rs:900 — the integration test could not be run\n\
- platform behaviour on macOS\n";
        let d = review_digest(report);
        assert_eq!(d.evidence_lines, 3, "三行带 file:line（含未验证那条）");
        assert!(d.has_unverified_section);
        assert_eq!(d.unverified_total, 2);
        assert_eq!(
            d.unverified[0],
            "src/main.rs:900 — the integration test could not be run"
        );
        assert_eq!(d.unverified[1], "platform behaviour on macOS");
    }

    #[test]
    fn review_digest_treats_an_explicit_none_as_empty() {
        let d = review_digest("Findings: none.\n## Unverified\n- none\n");
        assert!(d.has_unverified_section, "标题大小写不敏感");
        assert_eq!(d.unverified_total, 0);
        assert!(d.unverified.is_empty());
    }

    #[test]
    fn review_digest_flags_a_missing_unverified_section() {
        let d = review_digest("Everything looks fine to me.");
        assert!(!d.has_unverified_section, "没有小节就必须能看出来");
        assert_eq!(d.evidence_lines, 0);
        let receipt = review_receipt("Everything looks fine to me.");
        assert!(receipt.contains("NOT DECLARED"), "{receipt}");
        assert!(receipt.contains("file:line evidence: none"), "{receipt}");
        assert!(receipt.contains("DECISION:"), "主线程要看到「你来决定」");
    }

    #[test]
    fn review_digest_shows_at_most_eight_items_but_counts_all() {
        let mut report = String::from("## unverified\n");
        for i in 1..=10 {
            report.push_str(&format!("- src/a.rs:{i} — reason {i}\n"));
        }
        let d = review_digest(&report);
        assert_eq!(d.unverified.len(), MAX_UNVERIFIED_SHOWN);
        assert_eq!(d.unverified_total, 10, "总数要如实报，不能只报显示出来的");
        let receipt = review_receipt(&report);
        assert!(receipt.contains("unverified (10)"), "{receipt}");
        assert!(
            receipt.contains("+2 more"),
            "被折叠的 2 条要有交代: {receipt}"
        );
    }

    #[test]
    fn review_digest_stops_at_the_next_heading() {
        let d = review_digest("## unverified\n- a.rs:1 — x\n## next\n- b.rs:2 — y\n");
        assert_eq!(d.unverified_total, 1, "下一个标题之后的条目不算");
    }

    #[test]
    fn report_caps_are_graded_but_general_keeps_the_old_line() {
        assert_eq!(Role::General.report_chars(), 8_000, "General 必须与改造前逐字节一致");
        assert!(
            Role::Explore.report_chars() < Role::Review.report_chars(),
            "explore 的报告上限必须比 review 更紧"
        );
        assert!(
            Role::Review.report_chars() < Role::Coding.report_chars(),
            "review 只列 findings，不该比 coding 宽"
        );
        for r in [Role::Explore, Role::Coding, Role::Review, Role::Research] {
            assert!(
                r.report_chars() <= 3_000,
                "{} 的报告上限必须收口到 3k 以内（§待办 3-16 P0-1）",
                r.as_str()
            );
        }
    }

    #[test]
    fn specialist_is_created_reused_and_refined_by_name() {
        let mut reg = std::collections::HashMap::new();
        let created = resolve_specialist(
            &mut reg,
            &SpecialistInput {
                name: "  SQL  迁移审计 ",
                role: Some("explore"),
                system_prompt: "只审计 SQL 迁移，报告按风险排序",
                allowed_tools: &[],
            },
        );
        assert_eq!(created.name, "SQL 迁移审计", "空白折叠 + 去首尾");
        assert_eq!(created.role, Role::Explore);
        assert!(!created.reused, "首次创建不是复用");
        assert_eq!(reg.len(), 1);

        // 同名、什么都不提供 ⇒ 继承全部字段并标记复用。
        let reused = resolve_specialist(
            &mut reg,
            &SpecialistInput {
                name: "sql 迁移审计",
                ..Default::default()
            },
        );
        assert!(reused.reused, "同名省略字段 = 复用档案");
        assert_eq!(reused.role, Role::Explore, "大小写不敏感的名字同一个档案");
        assert_eq!(reused.system_prompt, created.system_prompt);
        assert_eq!(reg.len(), 1);

        // 提供新提示词 ⇒ 更新档案，不算复用。
        let refined = resolve_specialist(
            &mut reg,
            &SpecialistInput {
                name: "SQL 迁移审计",
                system_prompt: "第二版：只报 blocking 级别",
                ..Default::default()
            },
        );
        assert!(!refined.reused);
        assert!(refined.system_prompt.contains("第二版"));
        assert_eq!(
            reg[&"sql 迁移审计".to_string()].system_prompt,
            refined.system_prompt,
            "新提示词要留在档案里，下次复用才拿到最新的"
        );
        assert_eq!(reg[&"sql 迁移审计".to_string()].role, Role::Explore, "角色继承不变");
    }

    #[test]
    fn specialist_same_role_reuse_and_role_change_updates_profile() {
        let mut reg = std::collections::HashMap::new();
        let created = resolve_specialist(
            &mut reg,
            &SpecialistInput {
                name: "迁移审计",
                role: Some("explore"),
                system_prompt: "只审计迁移，按风险排序",
                allowed_tools: &[],
            },
        );
        assert_eq!(created.role, Role::Explore);

        // 同名 + **同一个 role** + 不给提示词 / 工具 ⇒ 仍然是复用。
        let same_role = resolve_specialist(
            &mut reg,
            &SpecialistInput {
                name: "迁移审计",
                role: Some("explore"),
                ..Default::default()
            },
        );
        assert!(same_role.reused, "同名同角色 = 复用档案（不算重写）");
        assert_eq!(same_role.role, Role::Explore);
        assert_eq!(same_role.system_prompt, created.system_prompt);
        assert_eq!(reg.len(), 1);

        // 同名 + **不同 role** ⇒ 不是复用，并把档案里的角色改掉。
        let changed = resolve_specialist(
            &mut reg,
            &SpecialistInput {
                name: "迁移审计",
                role: Some("coding"),
                ..Default::default()
            },
        );
        assert!(!changed.reused, "换角色 = 更新档案，不是复用");
        assert_eq!(changed.role, Role::Coding);
        assert_eq!(
            reg[&"迁移审计".to_string()].role,
            Role::Coding,
            "新角色要写回档案"
        );
        assert_eq!(
            reg[&"迁移审计".to_string()].system_prompt,
            created.system_prompt,
            "换角色不动专用提示词"
        );

        // 换回原角色也算「变了」。
        let back = resolve_specialist(
            &mut reg,
            &SpecialistInput {
                name: "迁移审计",
                role: Some("explore"),
                ..Default::default()
            },
        );
        assert!(!back.reused);
        assert_eq!(reg[&"迁移审计".to_string()].role, Role::Explore);
    }

    #[test]
    fn specialist_without_name_never_touches_the_registry() {
        let mut reg = std::collections::HashMap::new();
        let plain = resolve_specialist(
            &mut reg,
            &SpecialistInput {
                name: "   ",
                system_prompt: "只是一次性的要求",
                ..Default::default()
            },
        );
        assert!(plain.name.is_empty());
        assert_eq!(plain.role, Role::General, "没名字 = 改造前的无角色行为");
        assert!(!plain.reused);
        assert!(reg.is_empty(), "无名字不建档案");
    }

    #[test]
    fn specialist_name_and_prompt_are_sanitized_and_capped() {
        let long_name = "名".repeat(MAX_SPECIALIST_NAME_CHARS + 5);
        assert_eq!(
            sanitize_name(&long_name).chars().count(),
            MAX_SPECIALIST_NAME_CHARS
        );
        assert_eq!(sanitize_name("a\u{0}b\tc\nd"), "abcd", "控制字符全剥掉");
        let long_prompt = "字".repeat(MAX_SPECIALIST_PROMPT_CHARS + 100);
        let cut = sanitize_prompt(&long_prompt);
        assert_eq!(cut.chars().count(), MAX_SPECIALIST_PROMPT_CHARS);
        let kept = sanitize_prompt("第一行\n\t第二行\u{7}");
        assert_eq!(kept, "第一行\n\t第二行", "保留换行 / 制表符，剥掉其它控制字符");
    }

    #[test]
    fn specialist_tool_list_is_deduplicated_case_insensitively() {
        let tools = sanitize_tools(&[
            "Read".to_string(),
            " read ".to_string(),
            "".to_string(),
            "Grep".to_string(),
        ]);
        assert_eq!(tools, vec!["Read".to_string(), "Grep".to_string()]);
    }

    #[test]
    fn specialist_registry_caps_at_32_profiles() {
        let mut reg = std::collections::HashMap::new();
        for i in 0..(MAX_SPECIALIST_PROFILES + 5) {
            resolve_specialist(
                &mut reg,
                &SpecialistInput {
                    name: &format!("s{i}"),
                    system_prompt: "指令",
                    ..Default::default()
                },
            );
        }
        assert_eq!(reg.len(), MAX_SPECIALIST_PROFILES, "上限之后不再新增（本次派发照常）");
    }

    #[test]
    fn clear_specialists_drops_every_profile() {
        let _ = resolve_specialist_session(&SpecialistInput {
            name: "临时专职",
            system_prompt: "只在这条会话里",
            ..Default::default()
        });
        assert!(specialist_count() >= 1);
        clear_specialists();
        assert_eq!(specialist_count(), 0, "切会话必须清干净");
    }
}
