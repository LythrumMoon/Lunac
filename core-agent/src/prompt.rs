//! 拆分 Batch 4 · 提示词 / 会话环境拼装（从 `lib.rs` 机械搬出，零行为变更）。
//!
//! 高内聚集合：用户人格（`read_user_persona` / `persona_block`）、项目记忆（`AGENTS.md` 多层与
//! 子目录懒加载）、`build_system_prompt` / `context_block_message` / 记忆快照刷新、子代理与复盘
//! 提示词、安装根与 `env_block`。
//!
//! 函数体逐字节保持原样；调用面仍通过 `lib.rs` 的 `use prompt::*;` 不加前缀。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::harness;
use crate::log;
use crate::mcp;
use crate::prompt_layout;
use crate::prompt_templates::*;
use crate::tools;
use crate::{extensions_dir, growth_block, memory_block, REVIEW_SYSTEM, SUBAGENT_SYSTEM};

/// 用户人格 / 自定义提示词的来源文件（宿主注入的绝对路径，L2，2026-09-21）。
///
/// **为什么是「文件」而不是 hooks**：人格是**固定块** —— 必须进系统提示词的固定前缀（规则 18/23）。
/// hooks 是**控制通道**（放行 / 拒绝 / 提示行），它的输出今天不进模型；用它承载人格等于给同一个
/// 机制加第二个职责，还会引进来一条权限面（「谁能写 `hooks.json` 谁就能改系统指令」）。
/// 详见 ai-spec §3.5「人格 / 自定义提示词」。
pub(crate) const PERSONA_ENV: &str = "LUNAC_PERSONA_FILE";

/// 用户人格段的表头。英文的原因同 `TRIMMED_MARKER`：这是**给模型看的元信息**，不进 i18n。
/// 它同时是判据锚点 —— 单测与 e2e 都靠它判断「这段进没进提示词」。
pub(crate) const USER_PERSONA_HEADER: &str = "## User-defined persona (from config\\persona.md — always apply)";

/// 人格文本上限（字符）。**宿主侧 `storage::MAX_PERSONA_CHARS` 是同值硬校验**，改一处要改两处。
///
/// 为什么必须有上限：这段进的是**每次请求都要发的固定前缀**，塞一篇长文等于给每一轮都加一笔
/// 固定成本，而它并不随任务变化。这里截断只是防御（比如用户绕过面板直接改文件）。
pub(crate) const MAX_PERSONA_CHARS: usize = 8_000;

/// 读用户人格文本 —— **只在启动时调一次**（结果进固定前缀，进程内不再变）。
///
/// 返回空串的三种情况都等价于「用户没配过」：环境变量没给 / 文件不存在 / 读不出来。
/// 只有第三种落一行 warn（前两种是正常状态：出厂没有这个文件）。
pub(crate) fn read_user_persona() -> String {
    let path = std::env::var(PERSONA_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let Some(path) = path else {
        return String::new();
    };
    match std::fs::read_to_string(&path) {
        Ok(raw) => {
            let text = raw.trim();
            if text.chars().count() > MAX_PERSONA_CHARS {
                log::warn(format!(
                    "用户人格超过 {MAX_PERSONA_CHARS} 字符（{path}）—— 固定前缀不适合放长文，已截断"
                ));
                return text.chars().take(MAX_PERSONA_CHARS).collect();
            }
            text.to_string()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            log::warn(format!("用户人格读不出（{path}）：{e} —— 本轮只用内置人格"));
            String::new()
        }
    }
}

/// 把用户人格文本拼成系统提示词的**固定追加段**：空白输入 → 空串（一个字节都不加）。
///
/// 位置刻意是「内置人格段之后、`Environment:` 之前」：内置段保住产品底线约束（文风 / 禁 emoji 这类
/// 不该被用户改掉），用户段紧跟其后；两段都在固定前缀里 ⇒ 永远命中缓存。
pub(crate) fn persona_block(persona: &str) -> String {
    let text = persona.trim();
    if text.is_empty() {
        return String::new();
    }
    format!("\n\n{USER_PERSONA_HEADER}\n{text}")
}

// ── 项目记忆（AGENTS.md，2026-10-01；多层向上递归，2026-10-11）──────
//
// 为什么需要它：MEMORY.md（Remember 工具）是跨项目的长期记忆 —— 「这个仓库要怎么构建、
// 目录有什么规矩、哪些东西不许动」混进去会被别的项目读到；而这些恰恰是每进一个仓库就要
// 重新说一遍的东西。业界已把 AGENTS.md 当成这件事的约定，所以直接读这个名字，不另发明。
//
// 分层规则（2026-10-11，「哪一级算数」的裁定）：
//   · 从工作目录逐级向上到**盘根**，每一级只要有 AGENTS.md 就收（见 collect_agents_md）；
//   · 越靠近工作目录的越具。排在越后，冲突时它说了算（「都注入、后来者优先」）。
//   · 越靠近工作目录的越具体 ⇒ 排在越后，冲突时它说了算（「都注入、后来者优先」）；
//   · 越靠近工作目录的越具体 ⇒ 排在越后，冲突时它说了算（「都注入、后来者优先」）；
//
// **只在启动时读一次**：它进的是系统提示词固定前缀，热读会把整段缓存打掉 —— 改完
// AGENTS.md 要重启 agent（或切换一次思考开关）才生效，与 persona 同一条纪律。工作目录在
// **只在启动时读一次**：它进的是系统提示词固定前缀，热读会把整段缓存打掉 —— 改完
//
// **不做「子目录级」的按需加载**：那要先知道「模型此刻在动哪个目录」，而 agent 没有这个
// 状态（工具只收到显式路径），只能靠每次工具调用去扫、把结果拼进当轮消息 —— 那属于可变层
// （不进固定前缀，故不直接废缓存），但扫描时机与注入位置的代价要单独设计。故本层只做
// 「启动时确定集合」，子目录级留在 todo.md 作为独立子项（见 §待办 3-1）。
//
// **与「没这个功能」逐字节等价**：一个 AGENTS.md 都没有 ⇒ 一个字节都不加。
pub(crate) const AGENTS_MD_FILE: &str = "AGENTS.md";

/// 项目记忆段的表头。英文的原因同 USER_PERSONA_HEADER：这是给模型看的元信息。
/// 它同时是判据锚点 —— 单测靠它判断「这段进没进提示词」。
pub(crate) const AGENTS_MD_HEADER: &str = "## Project instructions (from AGENTS.md — always apply)";

/// 单份 AGENTS.md 上限（字符）。理由同 MAX_PERSONA_CHARS：这段进每次请求都要发的固定
/// 前缀，截断只是防御（用户可能往 AGENTS.md 里堆一整篇开发手册）。
pub(crate) const MAX_AGENTS_MD_CHARS: usize = 8_000;

/// 多层项目记忆的**总**上限（字符）—— 向上递归可能凑出好几份，不能让它们无限叠加。
pub(crate) const MAX_AGENTS_TOTAL_CHARS: usize = 16_000;

/// 向上递归的层级上限（防御：异常深的目录树 / 符号链接环）。
pub(crate) const MAX_AGENTS_MD_LEVELS: usize = 12;

/// 读某一级目录下的 AGENTS.md。没有这个文件是**正常状态**（大多数目录都没有）⇒ None。
pub(crate) fn read_agents_md(dir: &std::path::Path) -> Option<String> {
    let path = dir.join(AGENTS_MD_FILE);
    match std::fs::read_to_string(&path) {
        Ok(raw) => Some(raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            log::warn(format!("项目记忆读不出（{}）：{e}", path.display()));
            None
        }
    }
}

/// 收集「工作目录 → 盘根」链路上每一级的 AGENTS.md（**浅→深**，即先父级后本级）。
///
/// 只收**非空白**的正文；一个都没有 ⇒ 空 vec。文件集合在进程生命周期内固定 ⇒ 前缀稳定。
/// 依赖 std 的 Path::parent() 逐级上溯（Windows 上到 C:\ 为止，其 parent 为 None）。
pub(crate) fn collect_agents_md(cwd: &std::path::Path) -> Vec<(PathBuf, String)> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut cur = Some(cwd.to_path_buf());
    while let Some(d) = cur {
        dirs.push(d.clone());
        cur = d.parent().map(std::path::Path::to_path_buf);
        if dirs.len() >= MAX_AGENTS_MD_LEVELS {
            break;
        }
    }
    dirs.reverse(); // 浅 → 深
    let mut files = Vec::new();
    for d in dirs {
        if let Some(raw) = read_agents_md(&d) {
            if !raw.trim().is_empty() {
                files.push((d.join(AGENTS_MD_FILE), raw));
            }
        }
    }
    files
}

/// 把「浅→深」的项目记忆拼成固定追加段（纯函数，便于单测）。
///
/// 单份文件时输出与单层实现**逐字节相同**（不带来源标签）；多份时每份前面加一行来源路径，
/// 单份文件时输出与单层实现**逐字节相同**（不带来源标签）；多份时每份前面加一行来源路径，
pub(crate) fn project_block_from_chain(files: &[(PathBuf, String)]) -> String {
    // 逐份 trim + 单份截断，丢掉空文件
    let mut present: Vec<(String, String)> = Vec::new();
    for (path, raw) in files {
        let text = raw.trim();
        if text.is_empty() {
            continue;
        }
        let text: String = if text.chars().count() > MAX_AGENTS_MD_CHARS {
            log::warn(format!(
                "AGENTS.md 超过 {MAX_AGENTS_MD_CHARS} 字符（{}）—— 固定前缀不适合放长文，已截断",
                path.display()
            ));
            text.chars().take(MAX_AGENTS_MD_CHARS).collect()
        } else {
            text.to_string()
        };
        present.push((path.display().to_string(), text));
    }
    if present.is_empty() {
        return String::new();
    }
    if present.len() == 1 {
        return format!("\n\n{AGENTS_MD_HEADER}\n{}", present[0].1);
    }
    // 多份：从深到浅累加预算，超出的（更浅的）丢掉
    let mut kept: Vec<&(String, String)> = Vec::new();
    let mut total = 0usize;
    let mut dropped = 0usize;
    for item in present.iter().rev() {
        let n = item.1.chars().count();
        if total + n > MAX_AGENTS_TOTAL_CHARS {
            dropped += 1;
            continue;
        }
        total += n;
        kept.push(item);
    }
    kept.reverse(); // 浅 → 深
    if dropped > 0 {
        log::warn(format!(
            "项目记忆共 {} 份、超过总上限 {MAX_AGENTS_TOTAL_CHARS} 字符 —— 已丢掉最浅的 {dropped} 份（保留更具体的）",
            present.len()
        ));
    }
    let mut s = format!("\n\n{AGENTS_MD_HEADER}");
    for (path, text) in kept {
        s.push_str(&format!("\n\n### {path}\n{text}"));
    }
    s
}

/// 项目记忆固定段（读盘 + 拼装 + 落一行日志）。一份都没有就返回空串，绝不阻断启动。
///
/// 日志列出**这次用了哪几层**（可观测），路径是排障时「到底读了哪些文件」的凭据。
pub(crate) fn project_block(cwd: &std::path::Path) -> String {
    let files = collect_agents_md(cwd);
    let block = project_block_from_chain(&files);
    if !block.is_empty() {
        log::info(format!(
            "项目记忆已注入系统提示词固定段：{} 份、{} 字 [{}]",
            files.len(),
            block.chars().count(),
            files
                .iter()
                .map(|(p, _)| p.display().to_string())
                .collect::<Vec<_>>()
                .join(" | ")
        ));
    }
    block
}

// ── 子目录记忆：懒加载（2026-10-12，§待办 3-1a 的「子目录级」那一半）────────
//
// 语义（§3-1a 原话）：agent **实际触碰到某个子目录**时，才把**该子目录自己的记忆文件**
// （AGENTS.md）注入上下文；**没碰到的目录永远不注入**。固定前缀那层（向上递归）行为不变。
//
// 为什么只能懒加载、且**必须进可变层**：固定前缀一旦多一个字，整段缓存从第 0 个 token 起
// 全 miss（每加一个目录就废一次缓存，成本暴涨）——这正是当初没做的根因。所以本层的内容
// **只拼进「本轮刚产生、还没被发出去过」的 tool_result 文本内部**（同 `TOOL_BUDGET_HINT` /
// 后台输出回流那条落点纪律）：不动 `system`、不动消息条数、不动 content 块数量
// ⇒ 固定前缀逐字节不变，且改动只落在尾部新内容上（ai-spec 规则 23 的「零代价落点」）。
//
// 触达判据 / 忽略名单 / 深度上限见 `tools::path_arg_kind` / `tools::eligible_subdir`。
// 去重 = **每会话每个子目录只注一次**（判据取自 `history` 里的来源行，天然能扛 set_history
// 回退 —— 回退后该条随之消失，下次触碰到会补回，与 `context_block_message` 同一条纪律）。

/// 子目录记忆段的表头。英文原因同 AGENTS_MD_HEADER：给模型看的元信息。
/// 它同时是「本会话已注入几个子目录」的计数锚点（见 [`subdir_memory_count`]）。
pub(crate) const SUBDIR_MEMORY_HEADER: &str =
    "## Directory instructions (from AGENTS.md — loaded because you accessed this directory)";

/// 单份子目录 AGENTS.md 上限（字符）。理由同 MAX_AGENTS_MD_CHARS：懒加载同样进上下文。
pub(crate) const MAX_SUBDIR_MEMORY_CHARS: usize = 8_000;

/// 每会话最多懒加载几个子目录（防御「一路深挖、把可变层灌满」）。超过即不再注入、落一行 warn。
pub(crate) const MAX_SUBDIR_MEMORY_DIRS: usize = 16;

/// 把某个子目录的 AGENTS.md 拼成一段**注入文本**（读一个文件；空文件 / 读不出 ⇒ None）。
///
/// 形态与固定前缀那层的「多份」分支一致：`### <来源路径>` 加正文，便于模型判读来源。
pub(crate) fn subdir_memory_block(dir: &Path) -> Option<String> {
    let raw = read_agents_md(dir)?;
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let text: String = if text.chars().count() > MAX_SUBDIR_MEMORY_CHARS {
        log::warn(format!(
            "子目录 AGENTS.md 超过 {MAX_SUBDIR_MEMORY_CHARS} 字符（{}）—— 已截断",
            dir.join(AGENTS_MD_FILE).display()
        ));
        text.chars().take(MAX_SUBDIR_MEMORY_CHARS).collect()
    } else {
        text.to_string()
    };
    Some(format!(
        "\n\n{SUBDIR_MEMORY_HEADER}\n### {}\n{text}",
        dir.join(AGENTS_MD_FILE).display()
    ))
}

/// 取出这条消息里所有「模型看得见的文本」（`text` 块 / `tool_result` 的文本）—— 纯文本判据用。
pub(crate) fn message_visible_texts(msg: &Value) -> Vec<&str> {
    msg.get("content")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .flat_map(|b| {
                    // text 块走 `text`；tool_result 的正文走 `content`（字符串形态）
                    [b.get("text").and_then(Value::as_str), b.get("content").and_then(Value::as_str)]
                        .into_iter()
                        .flatten()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 本会话是否**已经注入过**某个子目录的记忆（去重判据 = history 里含该目录的来源行）。
pub(crate) fn subdir_memory_injected(history: &[Value], dir: &Path) -> bool {
    let marker = format!("### {}", dir.join(AGENTS_MD_FILE).display());
    history
        .iter()
        .any(|m| message_visible_texts(m).iter().any(|t| t.contains(&marker)))
}

/// 本会话已注入的子目录**个数**（判据 = 表头出现次数），用于 `MAX_SUBDIR_MEMORY_DIRS` 上限。
pub(crate) fn subdir_memory_count(history: &[Value]) -> usize {
    history
        .iter()
        .map(|m| {
            message_visible_texts(m)
                .iter()
                .filter(|t| t.contains(SUBDIR_MEMORY_HEADER))
                .count()
        })
        .sum()
}

/// 把一段文本**拼进某条 `tool_result` 的文本内部**（不新增消息 / 不新增内容块，规则 23）。
/// `content` 不是字符串（如图片块数组）⇒ 不拼、返回 false。
pub(crate) fn append_text_to_tool_result(block: &mut Value, text: &str) -> bool {
    if block.get("type").and_then(Value::as_str) != Some("tool_result") {
        return false;
    }
    let Some(prev) = block.get("content").and_then(Value::as_str) else {
        return false;
    };
    block["content"] = json!(format!("{prev}{text}"));
    true
}

/// 对本轮工具调用做**子目录记忆懒加载**：只对**真正触碰过**的合格子目录，把其 AGENTS.md
/// 拼进该调用自身的 `tool_result` 文本内部（不新增消息 / 块 ⇒ 固定前缀一字不动）。
///
/// 判据链：调用未被拒 → `tools::touched_dir` 取触达目录 → `tools::eligible_subdir` 过筛
/// （在 cwd 内 / 更深 / 不在忽略名单 / 不超深度）→ 本轮与 `history` 双重去重 → 会话目录数
/// 未达上限 → 文件非空。
pub(crate) fn inject_subdir_memory(
    cwd: &Path,
    history: &[Value],
    calls: &[(String, String, Value)],
    run_inputs: &[Value],
    denieds: &[Option<String>],
    results: &mut [Value],
) {
    let mut injected_this_round: Vec<PathBuf> = Vec::new();
    let mut count = subdir_memory_count(history);
    let mut capped = false;
    for (i, (_id, name, _input)) in calls.iter().enumerate() {
        // 被审批 / hook 拒掉的调用没真正触碰到任何东西 ⇒ 不注入
        if denieds.get(i).is_some_and(|d| d.is_some()) {
            continue;
        }
        let Some(input) = run_inputs.get(i) else {
            continue;
        };
        let Some(dir) = tools::touched_dir(cwd, name, input) else {
            continue;
        };
        if !tools::eligible_subdir(cwd, &dir) {
            continue;
        }
        if injected_this_round.contains(&dir) || subdir_memory_injected(history, &dir) {
            continue; // 同一目录每会话只注一次（本轮 + 历史双重去重）
        }
        if count >= MAX_SUBDIR_MEMORY_DIRS {
            capped = true;
            continue;
        }
        let Some(block) = subdir_memory_block(&dir) else {
            continue;
        };
        if append_text_to_tool_result(&mut results[i], &block) {
            log::info(format!(
                "子目录记忆已懒加载注入（进可变层、不碰固定前缀）：{}（{} 字）",
                dir.join(AGENTS_MD_FILE).display(),
                block.chars().count()
            ));
            injected_this_round.push(dir);
            count += 1;
        }
    }
    if capped {
        log::warn(format!(
            "子目录记忆已达每会话上限 {MAX_SUBDIR_MEMORY_DIRS} 个目录，本轮新触碰的未注入"
        ));
    }
}

/// 主系统提示词的装配 = 角色段 + 人格段 + 环境块 + 技能清单 —— **只在启动时调一次**
/// （`persona` 由 `read_user_persona()` 给出）。
///
/// 抽成函数的唯一理由：让「用户人格**只**进主提示词」这条不变量能被单测钉住
/// （见 `user_persona_reaches_only_the_main_prompt`）。
///
/// ⚠️ **刻意不含「长期记忆」**（2026-10-06 挪出，M2-16 方案 D）：它随记忆增长而变，留在
/// `system` 里会让**每次重启后** system 前缀整个变掉 ⇒ 端点侧缓存从第 0 个 token 起全
/// miss（实测一天里 system hash 变了 4 次，每次重启后首问命中率只有 11.7%–62%）。现在它
/// 作为**一条 `user` 消息**注在 history 开头（见 [`context_block_message`]），system 从此
/// **跨重启逐字节稳定**。
pub(crate) fn build_system_prompt(
    profile: harness::ToolProfile,
    persona: &str,
    env: &str,
    skills: &str,
) -> String {
    match profile {
        // DesktopFull（默认）：与 CMD-084 之前**逐字节一致** —— 桌面 GUI 的行为零回归。
        harness::ToolProfile::DesktopFull => format!(
            "{SYSTEM_PROMPT}\n\n{PERSONA_AND_STYLE}{}{}{env}{skills}",
            code_symbols_guidance(),
            persona_block(persona)
        ),
        // GuidedCore：只发结构化编码规则；桌面专用工具段整体省略。用户人格 / 技能清单 /
        // 环境块都是外部输入，最后套一道 < 10,000 字符的硬上限。
        // G3-1：工程铁律（COMMANDER-PLAYBOOK 摘要）**紧跟静态体**，因此在截断之前 ——
        // 力工脱离大脑独立运行时也能稳定拿到这 5 条；文本是编译期常量，逐字节稳定。
        harness::ToolProfile::GuidedCore => {
            let prompt = format!(
                "{GUIDED_CORE_SYSTEM_PROMPT}{}{}{}{env}{skills}",
                prompt_layout::ENGINEERING_LAWS,
                code_symbols_guidance(),
                persona_block(persona)
            );
            prompt.chars().take(GUIDED_CORE_MAX_PROMPT_CHARS).collect()
        }
        // CleanCore：静态前缀必须 < 600 tokens。人格 / 环境 / 技能清单一律不进固定前缀
        // —— 它们是外部输入且会随会话变化，进来就保不住 token 预算与 Prompt Cache。
        // 顶层统一 12 原语（含 PowerShell / ToolGateway）；需要环境信息时用 PowerShell 现查，
        // 下沉工具（Cmd / DesktopUi / ComputerUse / ...）一律经 ToolGateway(op="search") 发现。
        harness::ToolProfile::CleanCore => format!(
            "{CLEAN_CORE_SYSTEM_PROMPT}{}",
            prompt_layout::ENGINEERING_LAWS
        ),
        // PetCompanion（桌宠轨道）：极轻量静态前缀 —— 不注入工程铁律 / 代码符号引导 /
        // 环境块 / 技能清单 / 人格：桌宠只做陪伴对话，这些开发守则每轮都是纯成本。
        // 人格与记忆由宿主在会话块里注入（见 daemon `pet_session_context`）。
        harness::ToolProfile::PetCompanion => PET_COMPANION_SYSTEM_PROMPT.to_string(),
    }
}

/// 把「长期记忆」拼成**一条 `user` 消息**（空 ⇒ `None`）。
///
/// **2026-10-07**：往期会话索引**不再进这里**（原先与记忆同块）—— 新建对话必须与上个对话
/// 在模型侧隔离。要回忆往期会话，模型自己调 `SessionSearch`。
///
/// **为什么是 `user` 消息、且注在 history 开头**（2026-10-06，M2-16 方案 D，三个位置逐一体检）：
///   · 留在 `system` ⇒ 重启后 system 变 ⇒ 端点缓存从 0 起全 miss（**这正是要修的**）；
///   · 注在**消息尾** ⇒ 踩 `TOOL_BUDGET_HINT` 里那条**实测红线**：动到前缀**末尾**的块结构
///     会让端点缓存单元整体失配（`read` 从 11776 掉到 2560，2026-09-20 实测、不得回退）；
///   · 注在**开头** ⇒ 只动一次、之后结构恒定，不碰那条红线，且换来 system 稳定。
///
/// **代价（如实记）**：模型把它当**用户说的话**看，不再有「系统级背景」的权威感 ——
/// 段内措辞已按「背景，不属于当前请求」写好，但仍不如 system 里硬。
pub(crate) fn context_block_message(memory_block: &str) -> Option<Value> {
    let m = memory_block.trim();
    if m.is_empty() {
        return None;
    }
    let text = format!("{CONTEXT_BLOCK_HEADER}\n{CONTEXT_BOUNDARY_RULE}\n\n{m}");
    Some(json!({
        "role": "user",
        "content": [{ "type": "text", "text": text }],
    }))
}

/// 历史开头有**几条**固定前缀块（`context_block_message` 注入的那些）。
///
/// 压缩时合成消息只能插在它们之后：`history[0]` 是固定前缀的一部分，挪动它等于整段
/// 前缀缓存作废（`code-standards.md` §规范 6 / `forbidden.md` §禁用 45）。
/// 单测里没注入过固定块 ⇒ 返回 0，行为与改造前逐字节一致。
pub(crate) fn leading_fixed_blocks(history: &[Value]) -> usize {
    history.iter().take_while(|m| is_context_block_msg(m)).count()
}

/// 这条消息是不是我们注入的「上下文块」（幂等判据，见 [`CONTEXT_BLOCK_HEADER`]）。
pub(crate) fn is_context_block_msg(msg: &Value) -> bool {
    msg.get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks.iter().any(|b| {
                b.get("text")
                    .and_then(Value::as_str)
                    .map(|t| t.starts_with(CONTEXT_BLOCK_HEADER))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// 上下文块的字符数（只用于日志 / 取证；拿不到就 0）。
pub(crate) fn context_block_chars(block: &Value) -> usize {
    block
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .map(|t| t.chars().count())
        .unwrap_or(0)
}

/// **压缩边界刷新长期记忆快照**（`todo.md` §待办 3-9 C，2026-10-23）。
///
/// **为什么这时允许重读**：规则 56 禁止的是「写完记忆就刷新」「每轮重读一次记忆文件」——
/// 那会让每一轮都 cache-miss。压缩边界不同：`compact_history` 已经就地改写了 history
/// （丢整条 / 瘦 tool_result），前缀从改动点起本来就作废；此刻重读一次记忆、把开头那条
/// 上下文块换成最新内容，**不额外废掉任何还活着的缓存**，却能让「会话中途写的记忆」
/// 不必重启 agent 就可见（规则 56 原先明写的副作用）。
///
/// **仍然禁止**：每轮重读、`Remember` 写成功后立刻刷新、把块挪回 `system`（`forbidden.md` §禁用 45）。
///
/// `snapshot` = 进程内那份上下文块（全局轮跨提问持有；刷新结果写回它，下一轮才不退回旧内容）。
/// 返回是否真的换了内容（调用方只用来判断要不要多说一句话）。
pub(crate) fn refresh_memory_snapshot(
    history: &mut [Value],
    snapshot: &mut Option<Value>,
    bridge: Option<&mut mcp::McpSet>,
    remember_tool_on: bool,
    pet_growth_on: bool,
    scope: tools::MemoryScope,
) -> bool {
    // 本来就没有块（记忆被关 / 桥不在 / 连引导都不可得）⇒ 不凭空造一个：那等于改注入策略。
    if snapshot.is_none() {
        return false;
    }
    let mut bridge = bridge;
    let fresh = match scope {
        tools::MemoryScope::Global => {
            context_block_message(&memory_block(bridge.as_deref_mut(), remember_tool_on, scope))
        }
        // 与主循环的桌宠轮同款：私有记忆段 + 成长笔记段拼在同一个块里。
        tools::MemoryScope::Pet => {
            let section = memory_block(bridge.as_deref_mut(), remember_tool_on, scope);
            let growth = growth_block(bridge, pet_growth_on);
            context_block_message(&format!("{section}{growth}"))
        }
    };
    apply_refreshed_snapshot(history, snapshot, fresh)
}

/// 把「刷新后的块」落到进程内快照与 history 开头（不联网、只碰入参，便于单测）。
///
/// 三种情况：
///   · `fresh` 为空（记忆被清空 / 桥临时不可用）⇒ **保留旧块**：删掉它会把 history 的第一条
///     换掉、还会让本会话少一份背景；旧块虽旧，仍是这个进程已经注入过的事实（冻结快照的语义）。
///   · `fresh` 与旧块逐字节相同 ⇒ 什么都不做（不制造无意义的前缀变更）。
///   · 不同 ⇒ 写回 `snapshot`；history 第一条若还是上下文块就**原地替换**（长度不变 ⇒
///     回滚锚点 `base` 不受影响）。第一条已被 `set_history` 换掉时只更新快照 ——
///     下一轮 `run_query` 的幂等注入会把它放到开头。
pub(crate) fn apply_refreshed_snapshot(
    history: &mut [Value],
    snapshot: &mut Option<Value>,
    fresh: Option<Value>,
) -> bool {
    let Some(fresh) = fresh else { return false };
    let Some(old) = snapshot.as_ref() else { return false };
    if *old == fresh {
        return false;
    }
    let old_chars = context_block_chars(old);
    *snapshot = Some(fresh.clone());
    if let Some(first) = history.first_mut() {
        if is_context_block_msg(first) {
            *first = fresh.clone();
        }
    }
    log::info(format!(
        "压缩边界：长期记忆快照已刷新（{old_chars} → {} 字，可变层原地替换）",
        context_block_chars(&fresh)
    ));
    true
}

/// 子代理 / 复盘的系统提示词（角色段 + 环境块 + 技能清单）：**刻意不含用户人格**。
///
/// 它们是内部产物（子代理报告 / 复盘写记忆），用户的文风口吻在那里没有意义；而多一份文本
/// 它们是内部产物（子代理报告 / 复盘写记忆），用户的文风口吻在那里没有意义；而多一份文本
pub(crate) fn build_subagent_system(env: &str, skills: &str) -> String {
    format!("{SUBAGENT_SYSTEM}{env}{skills}")
}

pub(crate) fn build_review_system(env: &str, skills: &str) -> String {
    format!("{REVIEW_SYSTEM}{env}{skills}")
}

/// 安装根（CMD-047A）：`LUNAC_ROOT_DIR` 优先，回退「扩展目录的父目录再往上两级」。
///
/// 老宿主没有 `LUNAC_ROOT_DIR`：`<根>\skills` 的父目录就是根；新布局是
/// `<根>\plugin-data\ai\extensions`，要往上三级才是根 —— 先看新布局成立不成立。
pub(crate) fn install_root_dir() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("LUNAC_ROOT_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let dir = extensions_dir()?;
    // `<根>\plugin-data\ai\extensions` → 上三级 = 根
    if let Some(root) = dir.ancestors().nth(3) {
        if root.join("plugin-data").is_dir() {
            return Some(root.to_path_buf());
        }
    }
    // 老布局 `<根>\skills` → 父目录 = 根
    dir.parent().map(|p| p.to_path_buf())
}

/// `config\ai.json`（CMD-047A）：`LUNAC_AI_CONFIG` 优先，回退 `<根>\config\ai.json`。
pub(crate) fn ai_config_file() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("LUNAC_AI_CONFIG") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    install_root_dir().map(|root| root.join("config").join("ai.json"))
}
