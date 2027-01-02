// core-agent/src/main.rs
// Lunac 自研 agent 核心 —— P1：内置工具循环（Read/Write/Edit/Cmd/Glob/Grep）
//
// 本程序是 lunac 桌面端的唯一 agent 后端：遵守既有 stream-json 契约
// （见 docs/ai-spec.md §3、app/src/main.ts 对 `cli-output` 的逐行解析），
// 由 src-tauri 的 start_cli 拉起（二进制落点见 core_dir()）。
//
// 契约速查
//   env    LUNAC_AGENT_BASE_URL（完整端点，请求再拼 /v1/messages）
//          LUNAC_AGENT_TOKEN     （鉴权必须走 Bearer；用 x-api-key 会被
//                                 兼容端点判 401）
//          LUNAC_AGENT_MODEL
//   args   --add-dir <dir>（可重复）工作区外追加目录
//          --permission-mode plan → 只读
//          --dangerously-skip-permissions → 忽略工作区锁
//          --unattended-allow <names>     → 单发逐工具放行（只认 Write/Edit/NotebookEdit，
//                                           逗号分隔 / 可重复；常驻模式忽略）
//          --permission-prompt-tool stdio → 写类工具先发 can_use_tool 请前端审批
//          --disallowedTools <name…>      → 这些工具不进请求体
//          --mcp-server stdio:<exe 路径>  → 拉起该 exe 的 MCP server，接入其工具（P3）
//          --print / -p [query]           → 单发：跑恰好一轮提问后退出（见下）
//          --output-format text|json|stream-json → 单发模式的 stdout 形态（默认 text）
//          --include-partial-messages     → 单发 stream-json 下额外逐条输出流式增量
//                                           （stream_event；默认关，见 emit_stream_event）
//          --input-format stream-json     → 常驻 stdio 流式输入模式的标志（宿主一直传它）
//          --checkpoint                   → 每个用户回合结束后落一份检查点（默认关）
//          --resume <session-id|latest>   → 启动时从检查点恢复 history / 提问序号 / 任务预算
//                                           （见 checkpoint.rs；裸 --resume = latest）
//          --continue                     → 单发下 = 恢复最近检查点 + 用内置「继续未完成任务」
//                                           提问（不写 query 时）；同时隐含 --checkpoint
//          其余 CLI 风格参数接受并忽略
//
//   单发模式（--print）：只在「带 --print 且未显式声明 --input-format stream-json」时生效
//   —— 后者是上游常驻 stdio 流式输入模式（宿主的 start_cli_process 一直这么传），
//   必须保持常驻，绝不能退化成单发。query 来源：--print 紧跟的那个非 flag 值；
//   没给就从 stdin 读一次（整段当一条 query）。单发无审批回包通道 ⇒ 需审批的工具
//   默认直接拒绝（非 0 退出）；例外 = 用户用 --unattended-allow 逐工具点名的写类三件
//   （凭据扫描命中照旧拒），或用 --dangerously-skip-permissions 整体承担。详见 CliArgs::single_shot。
//   stdin  每行一条 JSON
//            {"type":"user","session_id":"","message":{"role":"user",
//             "content":[{"type":"text","text":"…"}]},"parent_tool_use_id":null}
//            content 里可再加图片块（A8）：{"type":"image","source":{"type":"file",
//             "path":"C:\\…\\a.png"}} —— 只传路径，字节由本进程读出来转 base64
//             （media_type 由魔术字节判定，发送方不必给）
//            {"type":"user",…,"steer":"insert"}  → **中途插入**（§待办 3-28.1）：只在
//             回合的轮首/轮末安全点注入 history，不中断当前工具批、不重跑已完成工具。
//             回合已结束时收到 ⇒ 丢弃并发 {"type":"system","subtype":"steer_dropped"}。
//            {"type":"pause"}                    → **暂停**：下一个安全点收口，强制落检查点，
//             发 result.subtype="paused"（不是错误）。
//            {"type":"control_response","response":{"subtype":"success",
//             "request_id":"…","response":{"behavior":"allow"|"deny",…}}}
//   stdout 每行一条 JSON（非 JSON 行会被前端忽略）
//            {"type":"system","subtype":"init","tools":[…]}
//            {"type":"stream_event","event":{…content_block_delta…}}
//            {"type":"assistant","message":{"content":[…]}}   ← 含 tool_use
//            {"type":"user","message":{"content":[{tool_result}]}}
//            {"type":"control_request","request":{"subtype":"can_use_tool",…}}
//            {"type":"result","subtype":"success"|"paused","usage":{…}}
//
// 已实现范围
//   ✅ P0 多轮上下文、SSE 增量打字、用量上报、错误回传
//   ✅ P0 思考开关（开/关 → thinking 形态 + 400 降级）
//   ✅ P1 内置工具 + tool_use/tool_result 往返循环（工具实现见 tools.rs）
//   ✅ P2 权限审批：写类工具发 can_use_tool → 阻塞等 control_response（超时按拒绝）
//   ✅ 上下文预算 + 压缩：按端点实测体积走瘦身/丢弃两级水位，400 超限再强制压缩重试
//   ✅ P3 MCP 工具桥：连 `lunac.exe --mcp-server`，把 <exe 根>\tools\*.json 的用户工具
//      以 `mcp__<名>` 接进请求体（实现见 mcp.rs）；resources 读侧两件条件注册（A3）
//   ✅ P4 技能：`LUNAC_SKILLS_DIR`（=<exe 根>\skills）下的 <key>/SKILL.md，
//      系统提示词列出清单，模型调 Skill 工具取正文（实现见 skills.rs）
//   ✅ 长期记忆 + 每 N 轮的后台复盘 fork（A4，2026-09-20）：`Remember` 工具 + 启动时
//      冻结快照注入，见本文件「长期记忆」与「后台复盘 fork」两节
//   ✅ 技能 fork / 自带资源（A5，2026-09-20）：`context: fork` 的技能派子代理执行，
//      技能目录内的脚本与资源随 Skill 返回附上（见 skills.rs）；remote 模式不移植
//   ✅ 图片附件（A8，2026-09-20）：user 消息里的 `image` 块按路径读字节转 base64 块，
//      见本文件「图片附件」一节；开关与来源在宿主 / 前端，PDF 仍走路径文本
//
// 本文件为 Lunac 自研实现，不派生自任何第三方源码。

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde_json::{json, Value};

#[macro_use]
mod log;
mod bash_safety;
mod secret_guard;
// Plan A·P2（2026-12-13）：审批登记表 / `can_use_tool` 往返搬到 `approval.rs`（纯机械搬运，
// 零逻辑改动）。下面那句 `use approval::*;` 让本文件与其它子模块的调用点保持零改动。
mod approval;
// S2 长任务托管的检查点（2026-10-22）：每回合落一份 history + 提问序号 + 任务级预算累计，
// `--resume <session-id|latest>` 读回；默认不写（只有显式开关才落盘）。见 `checkpoint.rs`。
pub mod checkpoint;
pub mod journal;
// CMD-085：能力路由（本地模型判定「纯对话 / 直接用工具 / 派子代理」）是负收益切片，
// 已整体删除（文件 + `mod` + 接线 + 测试）。
mod conclusions;
// CMD-085：写入内容的本地静态凭据扫描（`content_safety`）同为负收益切片，已整体删除。
// 命令侧的确定性安全规则仍在 `bash_safety.rs`（未受影响）。
// CMD-085：决策驱动压缩（`curation`）已整体删除；`Compact::Elide` 仍由确定性护栏与
// 成本模型决定，不再询问本地模型。
// 本地「只读预筛」决策层（`decide.rs`）已随 CMD-085 删除。仍存活的两个本地切片
// （`second_review.rs` / `memory_candidates.rs`）按原路径取共享原语，故这里保留一个
// **兼容别名**（不是模块）：`crate::decide` 直接指向 `http.rs` 里的通道 / 配置原语。
// 不含任何决策语义（RUN/SKIP、预热、路由、改写、预筛都已删除）。
pub(crate) use crate::http as decide;
// 本地决策账本：独立追加式 JSONL，**不进 chat.db**（docs/forbidden.md §禁用 61）。
mod decisions;
mod hooks;
// 共享 HTTP 客户端（CMD-028 Wave 4，2026-12-27）：本机回环模型 / 远端出口都从这里取
// `OnceLock` 缓存好的 client —— `.no_proxy()` **只对回环 URL** 生效（见模块头注释）。
mod http;
mod image;
// `ImageMeasure`（§待办 3-19 第一步，2026-10-30）：确定性像素测量，替模型「猜坐标」。
// 只读 / 本地 / 免审批；绘制那半见 `image_annotate`。
mod image_measure;
// `OcrImage`（CMD-113）：系统自带的 WinRT `Windows.Media.Ocr` —— 读图里的文字 **和**
// 每行的像素包围盒。只读 / 本地 / 免审批（与 `ImageMeasure` 同级，不 shell out）。
mod ocr_image;
// `ImageAnnotate`（§待办 3-19 第二步，2026-10-30）：按规格 JSON 画尺寸线 / 箭头 / 中文文本，
// 输出 PNG。**写类**（要审批、只读档拒）；绘制走系统 GDI+，不随包分发字体。
mod image_annotate;
// `Screenshot`（§待。3-28.5 第一步，2026-11-16）：GDI 抓虚拟桌。/ 像素矩形 。PNG 落临时目录。
// **要审。*（隐私），计划相位也要问；不做后。/ 周期抓屏。
mod screenshot;
// `ImageDiff`（§待。3-28.5 第二步，2026-11-16）：golden 图逐像素比对，给占。/ 包围。/
// 平均绝对差。只读、免审批；尺寸不同直接报错（绝不缩放）。
mod image_diff;
// `StickerSearch`（Batch 21）：桌宠专用贴纸搜索 —— 复用 WebSearch 那套来源链，
// 但只回**直链图片**（https + .png/.jpg/.jpeg/.webp/.gif）。只读网络、免审批，
// 且只在桌宠槽注册（见 `lib.rs` 的条件注册与 `dispatch_tool` 的槽位闸）。
mod sticker_search;
// `DesktopUi`（CMD-093，Stage 4B）：Windows UIA 语义手 —— 原始 `user32.dll` FFI 枚举
// 顶层窗口 / 子控件 / 桌面快照，外加可逆的 `focus_window`。三件读动作自动放行；
// focus 走审批并返回 Observe-After-Act 的 `PostStateDelta`（连续零变化会短路提示）。
mod uia_hand;
// LSP 诊断工具（A13 剩余能力，2026-10-23）：起本机语言服务器、取**一个文件**的诊断。
// 只读 / 本地 / 免审批 / 失败 fail-open（见 `lsp.rs` 文件头）；不碰固定前缀，工具描述随请求体走。
mod lsp;
mod lsp_live;
pub mod mcp;
mod mcp_oauth;
// 多文件 Codex 补丁（CMD-040，2026-12-29）：`ApplyPatch` 的解析与两阶段原子落盘。
// 语法 / 原子性 / BOM 与行尾保真都在这个模块里，工具接线在 `tools.rs`。
mod apply_patch;
// 后台计算机操作（CMD-041，2026-12-30）：`ComputerUse` 的常驻 CDP 浏览器。
// 手写 RFC 6455 客户端 + 会话工作线程，状态全落在 `<temp>/lunac-cu/<id>/` 的文件里，
// 供预览窗（宿主 Rust）只读渲染；见 `computer_use.rs` 头注释。
mod computer_use;
// 子进程树回收（CMD-028 Wave 4，2026-12-27）：Windows Job Object
// （`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）+ `taskkill /T /F /PID` 兜底。
// 消费点 = `tools::run_shell`（Cmd / PowerShell 整棵树）、`hooks`、`lsp`、`webbrowser`、
// `tools` 的 `git` —— 见 `process_tree.rs` 头注释。
mod process_tree;
// 记忆候选抽取（S1 第二切片，2026-10-15）：从回合里抽「值得记住的事实」，**只落账本**
// （绝不写 MEMORY.md / 绝不改任何注入）。见 `memory_candidates.rs` 头注释；开关复用
// `LUNAC_LOCAL_DECIDE`（默认关），摊销口径 = 每 K 轮 + 压缩事件（与 S1 首切片同源）。
mod memory_candidates;
// 长期记忆的只读检索内核（§待办 3-9 B 项，2026-10-17）：纯函数切 bullet + 检索排序。
// 正文仍由 `fetch_memory`（既有 `lunac/memory_read` 桥）读入；本模块不读盘、不写盘、
// 不做任何注入，也不产生自动调用点。
mod memory_search;
mod peers;
// 压缩指针回注（2026-10-27，§待办 3-16 P1-7）：把被压缩掉的**可重跑**工具调用渲染成
// `[elided pointers]` 回注到 history 的可变层 —— 模型知道「查过什么」之后还知道「怎么再查」。
// 来源是 §待办 3-12 实验 A 组的交付物（`D:\test\A\ptrblock`），见模块头注释。
mod ptrblock;
// PTC / Code Mode（§待。3-28.15。026-11-19）：内嵌 QuickJS 跑模型写的只读批处理脚本。
// 默认关（`LUNAC_PTC=on` 才注。`RunScript`）；绑定表只。Read / Glob / Grep，硬预算
// 50 。· 60s · 256 KiB 中间结果。*不是 OS 级沙。*，见 `ptc.rs` 头注释。
mod ptc;
// CMD-085：检索查询改写（`query_rewrite`）与安全预筛（`safety_prescreen`）均为负收益
// 本地模型切片，已整体删除（文件 + `mod` + 接线 + 测试）。`MemorySearch` 直接走原查询。
mod resource_hub_tools;
// 内核级沙箱终端（CMD-040，2026-12-29）：Windows AppContainer（空 capabilities = 内核封
// 出站网络、工作区之外 kernel-denied）→ 受限令牌 → job_only 三级**如实降级**。
// 消费点 = `tools` 的 `SandboxExec`；见 `sandbox_win.rs` 头注释与 `SandboxLevel` 的说明。
mod sandbox_win;
// CMD-085：安全预筛（给审批卡打危险度档位、只记账的本地切片）已整体删除；审批卡的危险度
// 徽标随之下线（前端按「没有这个键」渲染）。审批唯一决策点仍在前端，见 docs/forbidden.md。
// 第二模型预审（§待。3-28.14。026-11-16）：挂在「本来就要弹人工卡」之前，
// 输出只有 `deny` / `escalate` 两态，**永不 allow**；故。/ 超时 / 认不出一律交给人。
// 开。`LUNAC_SECOND_REVIEW`（默认关，缺省与不接线逐字节一致）。
mod second_review;
// 内置技能（CMD-048）：8 个官方技能用 `include_str!` 编进二进制，安装目录里
// 不再需要 `agent-templates\skills\` 镜像。正文真相源仍是仓库里的那 8 份 SKILL.md。
mod builtin_skills;
mod skills;
// 子代理角色（2026-10-24）：工具白名单 + 角色提示词的单一真相源。
mod subagent_role;
// 角色常驻（§待办 3-22 分片 4，2026-10-31）：同一角色复用上一段子代理对话。
// 只挂在检查点开关下（`--checkpoint` / `--resume` / `--continue`），默认不写盘。
mod subagent_session;
mod tools;
// R4 预检 / 权限策略解析 / 命令与路径裁决（Batch 2 从 `tools.rs` 独立拆出，单一真相源）。
mod tools_r4;
// Batch 5（从 `tools.rs` 纯机械拆出，零行为变更）：WebSearch / SemanticSearch 与
// 商业搜索主源（`tools_web`）、无 key 兜底抓取链 Bing RSS / Bing HTML / 百度（`tools_web_scrape`）。
mod tools_web;
mod tools_web_scrape;
// Batch 6（从 `tools.rs` 纯机械拆出，零行为变更）：内置工具 schema 前半段
// （`tools_schema_core`）、后半段 + 条件追加 + disallowed 过滤（`tools_schema_ext`）、
// ToolGateway 的 schema/help 与走 MCP 桥的工具清单/schema（`tools_schema_bridge`）。
mod tools_schema_core;
mod tools_schema_ext;
mod tools_schema_bridge;
// Slice U1-B：`ToolGateway(op="search")` 的延迟工具检索索引（纯打分，无 I/O）。
mod gateway_search;
// Batch 7（从 `tools.rs` 纯机械拆出，零行为变更）：RepoMap ＋ 输出内联预算 / 落盘 ＋
// 输出与 worktree 目录（`tools_repomap`）、定时任务 CronCreate / CronDelete / CronList（`tools_cron`）、
// 通用后台任务队列 TaskEnqueue / TaskList / TaskCancel（`tools_tasks`）。
mod tools_repomap;
mod tools_cron;
mod tools_tasks;
// Batch 8（从 `tools.rs` 纯机械拆出，零行为变更）：Read ＋ 会话级重复读缓存 / 读后乐观锁账本
// ＋ M2 代码符号工具（`tools_read`）、Write / Edit / NotebookEdit ＋ 按路径分片写锁（`tools_edit`）。
mod tools_read;
mod tools_edit;
// Batch 9（从 `tools.rs` 纯机械拆出，零行为变更）：Glob/Grep ＋ 只读扫描缓存（`tools_search`）、
// WebFetch ＋ HTML 转纯文本（`tools_fetch`）、Enter/ExitWorktree ＋ SetWorkspace（`tools_worktree`）。
mod tools_search;
mod tools_fetch;
mod tools_worktree;
// Batch 10（从 `tools.rs` 纯机械拆出，零行为变更）：CMD-116 后台命令空等拦截 ＋ Cmd /
// PowerShell（含 OS 沙箱执行路径）＋ ApplyPatch（`tools_shell`）、Terminal* 持久交互会话
// （`tools_terminal`）、SandboxExec ＋ 沙箱降级/受限目录提示（`tools_sandbox`）。
mod tools_shell;
mod tools_terminal;
mod tools_sandbox;
// Batch 11（从 `tools.rs` 纯机械拆出，零行为变更）：路径解析 / 越界拦截 / 读禁目录 ＋
// AskUserQuestion / TodoWrite / TaskPhase / PetControl / Preview / SendUserFile /
// PushNotification（`tools_path` / `tools_ui`），`tools.rs` 收官批次。
mod tools_path;
mod tools_ui;
// WebBrowser（A13 最后一项，2026-10-23）：起本机无头 Edge/Chrome 渲染一次、取跑完 JS 的 DOM。
// 零新依赖（不引 Playwright）；外部网络出口 ⇒ 要审批（见 `tools.rs` 的判据）。
mod webbrowser;
// Phase-1 Agent Harness（CMD-083）：3 级生命周期 / 事件溯源 JSONL / 5 段工具管线 /
// 冻结前缀指纹 / 快慢环隔离。纯记账与只读观测，**不改**任何 stdout JSON 协议。
mod harness;
// Phase 8 · Wave P8-0：系统 B 雏形地基 —— 零开销行为遥测（纯内存整数自增 +
// 回合末一次 JSONL 追加；不改 history / 不发请求 / 无后台线程）。
pub mod telemetry;
// Phase 8 · Wave P8-1：系统 B —— 基于记忆与遥测的后端深度自我学习引擎（离线确定性
// 反思提炼 + 作用域隔离的灰度晋升 / 自动回滚 + 保 Prompt Cache 的冻结前缀导出）。
pub mod self_learning;
// Stage 2A 模型传输原语（CMD-086）：能力推断 + 单步输出上限 + 多模型故障转移链。
// 纯 `std` + `serde_json`，零新 crate；`main.rs` 只用它来收紧 `max_tokens`。
mod transport;
// M10: provider circuit breaker, ordered failover chain and declarative tiered routing.
pub mod provider_router;
// M10: the deterministic eval harness lives in `crates/lunac-core` so the daemon and
// the agent share one implementation. It is included by path to avoid pulling the
// entire GUI core crate (WebView2/audio/ONNX) into the agent binary.
#[path = "../../crates/lunac-core/src/eval_harness.rs"]
pub mod eval_harness;
// CMD-087: extracted context compaction subsystem (types / constants / helpers / tests).
mod compaction;
// M8（2026-12-13）：Prompt Cache 前缀稳定工程 + 超大工具输出落盘。
// 不可变前缀（system + 冻结工具 schema + 静态技能清单）与尾部动态提醒严格分离；
// 每轮指纹跨轮对比，非预期漂移只告警不静默修；>16 KiB / >250 行输出写
// `<root>/cache/tool-outputs/<session>/<tool_call>.log` 并回灌精简头尾摘要。
pub mod prompt_layout;
// Batch 5：Lunac Agent 自身三大短板的确定性门禁（零额外模型调用）。
// ① 模糊需求先收敛（`is_ambiguous_user_prompt` / `intent_converge_hint`）；
// ② 跨层改动清单自查（`audit_cross_layer_closure` / `format_closure_audit_nudge`）。
// 全部纯函数 + 只读扫描，可单测；接线见 `run_query` 里的两处插入点。
pub mod quality_gates;
// Batch 2：收尾审计门禁 —— 仓库根目录游离临时脚本 / 日志告警（只读 `read_dir` 一层）。
mod scratch_audit;
// Plan A · P1-A（OpenAI/Anthropic 双协议适配）：把 OpenAI 兼容端点（DeepSeek /
// OpenRouter / api.openai.com）接到同一条主循环上 —— 请求体转 OpenAI、SSE 帧翻译回
// Anthropic 事件序列，下游解析零重复。默认路径（Anthropic `/v1/messages`）不经过这里。
pub mod protocol;
// M1（2026-12-08）：本地精确 Tokenizer（o200k_base / cl100k_base，OnceLock 惰性初始化）
// 与在线校准器 / 预算探针。纯函数 + 纯内存，冷启动零开销。
mod tokens;
// G4-1（P2）：长任务卡死早停 + 阶段进度摘要。纯状态机、零 IO。
mod stall_guard;
// Batch 3：自查闸（代码文件判据 / 触发判据 / 自查提示 / 未完成预告判定）机械搬出。
mod self_review;
// Batch 4：固定提示词模板常量（SYSTEM_PROMPT / PERSONA_AND_STYLE / ...）机械搬出。
mod prompt_templates;
// Batch 4：提示词与会话环境拼装（persona / AGENTS.md / 子目录记忆 / env_block）机械搬出。
mod prompt;
// Split Batch 12：护栏 / 预算常量与纯函数（自本文件机械搬出，零行为变更）。
mod guards;
// Batch V4-1：信息增益护栏（取代固定 25 轮只读硬闸）。
mod info_gain_guard;
// Split Batch 12：瞬时失败重试 + 上下文预算 / 记忆与成长注入（自本文件机械搬出，零行为变更）。
mod context_budget;
// Batch 2B：末尾任务锚定 / 严格死循环熔断 / 编辑后验证底线 / Shell 输出头尾保留。
mod turn_anchor;
mod loop_breaker;
mod edit_verify;
mod ast_skeleton;
mod handoff_reset;
mod shell_output;

// Split Batch 13：思考开关 / 提示缓存断点 / 运行配置（自本文件机械搬出，零行为变更）。
mod thinking_config;
// Split Batch 13：截断 tool_use 恢复 + 订阅网关附加请求头（自本文件机械搬出，零行为变更）。
mod stream_recovery;
// U2-A：视觉模型槽位（`LUNAC_VISION_*`）——带图的轮次才切到视觉模型。
mod vision_route;

// Keep every call site in this file unqualified (`Compact`, `compact_history`, ...).
use compaction::*;
// 同上：卡死早停状态机（`StallGuard` / `StallAction` / `format_stage_progress`）不加前缀。
use stall_guard::*;
// 同上：自查闸一族（`is_reviewable_project_source` / `should_trigger_self_review` / …）不加前缀。
use self_review::*;
// 同上：固定提示词模板常量不加前缀（`SYSTEM_PROMPT` / `PERSONA_AND_STYLE` / ...）。
use prompt_templates::*;
// 同上：提示词 / 环境拼装一族（`build_system_prompt` / `env_block` / ...）不加前缀。
use prompt::*;
// 同上：审批相关符号（`Decision` / `Pending` / `await_approval` / …）一律不加前缀。
use approval::*;
// 同上：护栏 / 预算一族（`budget_points` / `TodoPlanState` / `usage_cost` / ...）不加前缀。
use guards::*;
// 同上：信息增益护栏一族（`InfoGainGuard` / `is_read_only_user_intent` / ...）不加前缀。
use info_gain_guard::*;
// 同上：上下文预算 / 记忆与成长注入一族（`memory_block` / `growth_block` / `context_related_error` / ...）不加前缀。
use context_budget::*;
// 同上：思考开关 / 提示缓存断点 / 运行配置一族（`Thinking` / `Cfg` / `prompt_cache_enabled` / ...）不加前缀。
use thinking_config::*;
// 同上：截断 tool_use 恢复 / 附加请求头一族（`resolve_extra_headers` / `model_post` / `StreamVerdict` / ...）不加前缀。
use stream_recovery::*;
// 同上：视觉槽位一族（`vision_turn_cfg` / `messages_contain_image` / ...）不加前缀。
use vision_route::*;
// Same: stdout emit / single-shot output policy family (`emit` / `output_mode` / `set_approval_policy` / ...), unprefixed.
use stdout_emit::*;
// Same: background runners + turn-level cancel flag family (`hand_off_to_background` / `turn_cancelled` / ...), unprefixed.
use bg_runners::*;
// Same: MCP sampling + elicitation / project trust family (`sampling_handler_for` / `mcp_sampling_create` / ...), unprefixed.
use mcp_sampling::*;
// Same: permission hooks + CLI arg parsing family (`fire_plain_hook` / `HookGate` / `CliArgs` / ...), unprefixed.
use hooks_cli::*;
// Same: turn media + turn-scoped tool helpers family (`run_tool` / `session_search` / `memory_search` / ...), unprefixed.
use turn_media::*;
// Same: fork skill / background review fork / memory-candidate extraction family (`run_forked_skill` / `ReviewSetup` / ...), unprefixed.
use fork_review::*;
// Same: subagent internal forwarding / subagent loop / Agent tool entry family, unprefixed.
use subagent_forward::*;
use subagent_exec::*;
use subagent_tool::*;
use tool_dispatch::*;
use turn_batches::*;
use turn_phase::*;

// ── 实现（阶段 1 · 域 D · 切片 D1b：自本文件机械拆出到 `runtime/`，零行为变更）────────
// 下面这些 `mod` 声明原样保留在 crate 根（子模块路径 = `crate::<name>`，与拆分前一致）。
// Split Batch 14: stdout emit + single-shot output policy (moved verbatim out of this file, zero behavior change).
mod stdout_emit;
// Split Batch 14: live shell control + background commands / background subagents / turn-level cancel flag.
mod bg_runners;
mod mcp_sampling;
mod hooks_cli;
// Split Batch 16: turn media + turn-scoped tool helpers (moved verbatim out of this file, zero behavior change).
mod turn_media;
// Split Batch 16: fork skill / background review fork / memory-candidate extraction (moved verbatim out of this file, zero behavior change).
mod fork_review;
// Split Batch 17: subagent internal forwarding (subagent_forward) / run_subagent loop (subagent_exec)
// and Agent tool + background agent entry (subagent_tool); moved verbatim out of this file.
mod subagent_forward;
mod subagent_exec;
mod subagent_tool;
// Split Batch 18: tool dispatch (tool_dispatch) / batch planning + approval predicates (turn_batches)
// and turn phase machine + explain-first gate (turn_phase); moved verbatim out of this file.
mod tool_dispatch;
mod turn_batches;
mod turn_phase;

mod runtime;
pub use runtime::*;

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use crate::{cancel_test_guard, cfg_for_tests, cfg_pointing_at};
}
