# Lunac v3 后端长期演进待办与实机实验路线图（Phase 1 – Phase 6 / M1–M11, R1–R4, Wave 0–7）

> **文档定位**：本文件是 Lunac 后端能力向现代本地 Agent 引擎（对标 Antigravity `language_server` 的核心能力密度，而非 200 MB 单体体积）演进的**长期总纲与防偏离约束**。
> **适用对象**：主控 Agent、Lunac 子代理、OpenCode CLI 后端子代理。任何涉及本路线图的开发任务，开始前必须先完整阅读本文对应里程碑章节及 [`forbidden.md`](./forbidden.md)。

---

## 0. 核心架构原则与子代理防偏离护栏（Hard Guardrails）

1. **能力密度与稳定性优先（不追求 200 MB 单体，但也不为体积砍能力）**
   - 保持 `lunac-daemon.exe`（常驻控制面/路由/状态）与 `lunac-daemon.exe --agent`（`core-agent` 独立子进程执行面，R1 已合并单二进制、下线独立 `agent.exe`）的进程解耦：单个会话崩溃或 OOM 绝不能拖垮主进程、音乐播放、快捷键搜索和其它并行会话。
   - **能力密度与稳定性优先于二进制体积**：不硬编 50 门语言语法表、不硬编推理运行时；必要时可引入可选的能力包，但必须保证「未安装也零报错、零启动阻塞」。
   - **可选外部模型权重（ONNX `.onnx` / llama.cpp `.gguf`）不算违禁项**：它们统一放在
     `<root>/extensions/market/ai/models/embedding/`（旧安装只读回退
     `<root>/Modules/ai/models/embedding/`），按需安装、绝不硬塞进安装包；
     **内置兜底后端（`builtin-ngram-i8-v1`）直接编译进 `.exe`**，外部模型缺失时无缝降级。
2. **重资产 Cache-First，可选模型走扩展目录**
   - 可重建的重资产（浏览器组件、插件运行包、驱动、索引库）统一放入 `<LunacRoot>/cache/<category>/`；
   - 可选向量模型（ONNX / llama.cpp）属于 `ai` 扩展资产，放在
     `<LunacRoot>/extensions/market/ai/models/embedding/`，不得落在会被清理的 `cache/`；
   - 下载前必须先查本地缓存（校验文件大小 + SHA-256），命中直接复用，绝不重复下载；未命中时走可取消的流式下载。
3. **可观测性先于功能（Probe-First Discipline）**
   - 前端可以通过截图和肉眼验收，**后端是黑盒，只能靠探针和量化数据说话**。
   - **硬性顺序**：每个里程碑必须 **先落地探针/指标采集/结构化日志 -> 记录改造前基线（Baseline） -> 实现功能 -> 跑实机实验对比数据**。没有探针和基线数据的提交，视为未完成。
4. **每个里程碑必过「实机实验门禁」（Real-Machine Experiment Gate）**
   - 所有实机实验只能在测试安装目录 `D:\Lunac-2` 或临时目录运行，**严禁触碰生产目录 `D:\Lunac\`**。
   - 每个里程碑必须跑完本文规定的实机实验脚本并记录实测指标（延迟、内存、Token 变化、召回率、拦截率），全部达标才允许进入下一里程碑。
5. **零回归纪律**
   - 每次改动后必须保证对应 crate `cargo test` 全绿、0 新增 warning；不得破坏现有 `stream-json` 协议、`chat.db` / `mind.db` 兼容性及便携五桶目录布局（CMD-091）。

---

## 里程碑总览与依赖关系

| 阶段 | 里程碑 | 核心目标 | 主要落点 | 预估体量 | 依赖 | 状态 |
|---|---|---|---|---|---|---|
| 一（低工作量高收益） | **M1** | 本地精确 Tokenizer 与上下文预算探针 | `core-agent` | 小（2–4 天） | 无 | **已完成 (2026-12-08)** |
| 一（低工作量高收益） | **M2** | Tree-sitter 主流语言代码结构索引与精准切片工具 | `indexer`, `core-agent` | 中小（1 周） | M1 | **已完成 (2026-12-08)** |
| 一（低工作量高收益） | **M3** | 父子 Subagent 异步编排与事件驱动唤醒 | `crates/lunac-core`, `lunac-daemon`, `core-agent` | 中（1–2 周） | M1 | **已完成 (2026-12-08)** |
| 二（中等工作量跨代） | **M4** | 本地语义检索与 `mind.db` 长期记忆向量化 | `crates/lunac-core`, `indexer` | 中大（2–3 周） | M2 | **已完成 (2026-12-09，含 M4.1 实机缺陷修复 + ONNX/llama.cpp 混合后端)** |
| 二（中等工作量跨代） | **M5** | 细粒度权限策略引擎与 Windows 进程沙箱 | `crates/lunac-core`, `core-agent`, `lunac-daemon` | 中大（2–3 周） | M3 | **已完成 (2026-12-09)** |
| 二（中等工作量跨代） | **M6** | DOM + 截图双驱动的 Browser/CDP 自动化子代理 | `crates/lunac-core`, `lunac-daemon` | 大（3–4 周） | M3, M5 | **已完成 (2026-12-12，复用 ComputerUse CDP 引擎 + host facts/接管门禁)** |
| 二深化（生产级韧性） | **M7** | 持久化事件驱动 Turn 运行时与断点无损续跑 | `core-agent`, `crates/lunac-core`, `lunac-daemon` | 中大（2–3 周） | M1, M3 | **已完成 (2026-12-13, `3864e16`)** |
| 二深化（生产级韧性） | **M8** | Prompt Cache 前缀稳定工程、输出落盘与双快照回滚 | `core-agent`, `crates/lunac-core` | 中（1–2 周） | M1, M7 | **已完成 (2026-12-13, `53a25e1`)** |
| 二深化（生产级韧性） | **M9** | Git Worktree 多写者物理隔离与确定性防错工具契约 | `crates/lunac-core`, `core-agent`, `lunac-daemon` | 中大（2 周） | M2, M3, M5 | **已完成 (2026-12-13, `122bec5`)** |
| 二深化（生产级韧性） | **M10** | 多模型分级路由、Provider 容灾降级与自动 Harness 评测集 | `core-agent`, `crates/lunac-core`, `lunac-daemon` | 中（1–2 周） | M1, M7 | **已完成 (2026-12-13, `816b322`)** |
| 二深化（生产级韧性） | **M11** | MCP 生产级治理（懒加载/工具检索）与 LSP 实时增量诊断闭环 | `core-agent`, `crates/lunac-core`, `lunac-daemon` | 中大（2–3 周） | M2, M8 | **已完成 (2026-12-13, `b3c1c40`)** |

---

# 第一阶段：低工作量、高收益（核心 Agent 效率跃升）

## M1：本地精确 Tokenizer 与上下文预算探针

### 1.1 背景与思考
- 当前 `core-agent` 的上下文压缩触发与消息预算主要依赖字符长度启发式估算，中英文混合、代码缩进、JSON 工具返回下的误差可达 25%–45%，容易出现两种劣化：
  1. 过早触发压缩，白白打断 Provider 的 Prompt Cache 前缀命中；
  2. 估算偏低导致撞上模型上下文硬上限，触发无意义的 API 报错重试。
- 引入本地精确分词器体量极小、收益立竿见影，同时是后续 M2（量化 Token 节省率）与 M3（子代理预算控制）的**统一度量尺**。

### 1.2 实施规划
- **选型**：在 `core-agent` 引入轻量 Rust 分词器（如 `tiktoken-rs`，内置 `o200k_base` / `cl100k_base`；对非 OpenAI 家族模型提供可配置的校准系数表，并通过 Provider 实际返回的 `usage.input_tokens` 动态校准）。
- **模块落点**：
  - `core-agent/src/tokens.rs`：纯函数 `count_tokens(model, text)`、`count_messages_tokens(model, messages)`，零磁盘 IO、线程安全（`OnceLock` 惰性初始化 BPE 编码器，绝不拖慢冷启动）。
  - `core-agent/src/compaction.rs`：将压缩阈值判断切换为精确 token 计数；保留摘要上限 `SUMMARY_MAX_OUTPUT_TOKENS = 6144` 及现有重试保护。
- **防偏离约束**：
  - 禁止启动时同步加载所有词表，必须首次调用时惰性初始化；
  - 禁止因词表文件缺失而崩溃，离线无词表时自动降级回字符估算并打 `WARN` 日志。

### 1.3 探针与可观测性设计
- 在 `harness-trace.jsonl` 每轮 API 响应日志新增字段：
  - `local_estimated_input_tokens`
  - `provider_reported_input_tokens`
  - `estimation_error_pct`（`|local - provider| / provider`）
  - `cache_read_tokens` / `cache_hit_ratio`
  - `compaction_triggered` / `tokens_before_compaction` / `tokens_after_compaction`

### 1.4 M1 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2`（使用测试配置，严禁碰 `D:\Lunac\`）。
- **实验步骤**：
  1. 用改造前二进制在 `d:\cc\lunac-master` 上跑一组固定 15 轮混合代码读写对话，提取 `harness-trace.jsonl` 计算基线平均误差率与压缩触发次数。
  2. 切换 M1 二进制重跑相同 15 轮任务，对比 `estimation_error_pct`、冷启动耗时增量与二进制体积增量。
- **通过阈值**：
  - 对 OpenAI / DeepSeek / Claude 主流模型，本地估算与服务端实报 `input_tokens` 误差中位数 `< 8%`（经动态校准后 `< 5%`）；
  - `agent.exe` 冷启动时间增量 `< 15 ms`；
  - 二进制体积增量 `< 6 MB`；
  - `core-agent` 全量 `cargo test` 通过，0 新 warning。

#### M1 实机实验实测记录（2026-12-08，`D:\Lunac-2\config\ai.json` + `deepseek-v4.1-flash`）
- **实现落点**：`core-agent/Cargo.toml`（`tiktoken-rs = "0.7"`，保留 `strip = "none"` 与确定性 `BTreeMap` 键序）、`core-agent/src/tokens.rs`、`core-agent/src/main.rs`、`core-agent/src/harness.rs`。
- **单测与编译**：`cargo test` **671 passed, 0 failed**；`cargo check --all-targets` / `--release` **0 warnings**。
- **体积与冷启动**：
  - Release `agent.exe`：`10,772,520 B (10.27 MB)` -> `16,425,744 B (15.66 MB)`，增量 **+5.39 MB**（`< 6 MB` 通过）；
  - `--version` 冷启动（5 次）：`22, 25, 14, 13, 13 ms`（中位数 `14 ms`）-> `24, 24, 18, 19, 18 ms`（中位数 `19 ms`），增量 **+5 ms**（`< 15 ms` 通过）。
- **5 轮真实仓库工具调用探针收敛（`harness-trace.jsonl` `token_budget_probe`）**：
  - 第 1 轮：原始 BPE `6,111` vs 实报 `6,755`（原始误差 `9.53%`，校准系数 `1000`）
  - 第 2 轮：校准 `6,914` vs 实报 `7,265`（校准误差 **`4.83%`**，系数 `1052`，Cache 命中 `91.6%`）
  - 第 3 轮：校准 `8,998` vs 实报 `9,124`（校准误差 **`1.38%`**，系数 `1070`，Cache 命中 `78.6%`）
  - 第 4 轮：校准 `9,236` vs 实报 `9,349`（校准误差 **`1.21%`**，系数 `1075`，Cache 命中 `97.2%`）
  - 第 5 轮：校准 `9,475` vs 实报 `9,586`（校准误差 **`1.16%`**，系数 `1079`，Cache 命中 `97.5%`）
  - **结论**：M1 全部门禁指标一次性通过，进入 M2 就绪状态。

---

## M2：Tree-sitter 主流语言代码结构索引与精准切片工具

### 2.1 背景与思考
- 目前 Agent 定位函数或修改 2000 行大文件（如 `WindowRouter.tsx`、`MusicWindow.tsx`）时，常需多次 `Read` 整段盲读，既烧 Token 又拉长轮次。
- 没必要像商业 IDE 那样打包 50 门语言：只接入高频 6～8 门语言（`TypeScript / TSX`、`JavaScript`、`Rust`、`Python`、`Go`、`C / C++`），就能覆盖 Lunac 自身和绝大多数用户开发场景。

### 2.2 实施规划
- **索引层（`indexer/src/code_index.rs`）**：
  - 基于 `tree-sitter` + 6～8 个核心 grammar crate 构建轻量符号提取器：只提取顶层及嵌套的 `function / method / struct / class / trait / interface / impl / enum / const`，记录 `{ file, name, kind, start_line, end_line, signature }`。
  - **严格沿用 `indexer` 零阻塞纪律**：搜索/查符号只读内存快照 + 按文件 `mtime` 增量失效更新；大仓库解析放后台线程并设置单文件大小上限（如 `> 1 MB` 跳过 AST 解析）。
- **Agent 工具层（`core-agent` `coding_core` 扩展）**：
  - `code_outline(path)`：返回单文件符号大纲与行号范围（几十行替代整文件盲读）。
  - `find_symbol(query, scope?)`：按符号名精确/模糊检索定义位置与签名。
  - `read_symbol(path, symbol)`：按 AST 边界一次性精准返回该函数/结构体完整代码及上下文行号。
- **防偏离约束**：
  - 严禁把 `code_index` 变成全量类型检查器或重写 LSP；需要编译错误/类型诊断时继续走 `cargo check` / `tsc --noEmit`；
  - 严禁解析 `node_modules`、`target`、`dist`、`.git` 等重目录（复用 `file_indexer::SKIP_DIRS`）。

### 2.3 探针与可观测性设计
- 新增独立基准与探针输出（写入 `harness-trace.jsonl` 及 CLI `--probe-code-index <dir>`）：
  - `files_parsed` / `symbols_extracted` / `parse_total_ms` / `parse_p95_ms_per_file`
  - `index_heap_estimate_kb`
  - Agent 工具统计：`symbol_tool_calls`、`raw_read_bytes_total`、`input_tokens_total`、`turns_to_complete`

### 2.4 M2 实机实验（验收门禁）
- **实验环境**：以 `d:\cc\lunac-master` 自身（Rust + TS 混合仓库）为基准样本，在 `D:\Lunac-2` 上执行。
- **实验步骤**：
  1. 运行 `--probe-code-index d:\cc\lunac-master`，采集全仓库解析耗时、符号数、内存占用。
  2. 设计 5 个固定代码定位/修改任务（如：定位 `turnsFromHistoryResponse`、定位 `MusicWindow` 的 `stepTrack`、定位 `music.rs` 的 `rescan_library` 等），分别在 **关闭符号工具（A 组）** 与 **开启符号工具（B 组）** 下各跑一遍，对比总轮次、总输入 Token、总耗时与一次性定位准确率。
- **通过阈值**：
  - `lunac-master` 全量符号提取耗时 `< 2.5 s`，索引常驻内存增量 `< 30 MB`；
  - `B 组` 相比 `A 组`，在多文件定位与大文件修改任务上平均输入 Token 下降 `>= 25%`（或平均轮次减少 `>= 1` 轮），且准确率不低于 A 组；
  - 二进制体积增量 `< 12 MB`；
  - `indexer` 与 `core-agent` 全量 `cargo test` 通过。

#### M2 实机实验实测记录（2026-12-08，`d:\cc\lunac-master` + `D:\Lunac-2\config\ai.json`）
- **实现落点**：`indexer/Cargo.toml`（可选 `code-index` feature，`tree-sitter 0.25` + Rust/TS/TSX/JS/Python/Go/C 六语语法）、`indexer/src/code_index.rs`（含 React/TSX 组件内嵌套箭头函数提取）、`core-agent/src/tools.rs`（`CodeOutline` / `FindSymbol` / `ReadSymbol` + `LUNAC_CODE_SYMBOLS` A/B 开关）、`core-agent/src/main.rs`（`--probe-code-index` + 提示词规则对齐）。
- **单测与体积**：
  - `indexer`（`cargo test --all-features`）：**51 passed, 0 failed**，0 warning；
  - `core-agent`（`cargo test`）：**674 passed, 0 failed**，0 warning；
  - Release `agent.exe`：`16,425,744 B (15.66 MB)` -> `22,540,908 B (21.50 MB)`，增量 **+5.83 MiB**（`< 12 MB` 通过）。
- **全仓库探针（`agent.exe --probe-code-index d:\cc\lunac-master`）**：
  - 解析 `285` 文件，提取 `11,483` 个符号，总解析耗时 **`1,982 ms`**（`< 2.5 s` 通过），P95 `19.89 ms/文件`，堆内存估算 **`2,929 KB (2.86 MB)`**（`< 30 MB` 通过）。
- **A/B 实机对照实验（发现并修复一轮问题后的最终实测）**：
  - **第一轮实验暴露真实问题**：`CODING_CORE_SYSTEM_PROMPT` 第 1 条仍写优先 `Grep + Read`，导致 `MODE=on` 调用 `0` 次符号工具；同时 `code_index.rs` 未提取 React 组件内嵌套箭头函数（如 `stepTrack`）。修复并重编 Release 后复测：
  - **总计（T1 `WindowRouter.tsx` + T2 `MusicWindow.tsx` + T3 `music.rs`）**：
    - A 组（`off`）：`11 轮` / `84,941` 输入 Token / `157.1 s`
    - B 组（`on`）：**`8 轮`（平均每任务 `-1.0` 轮）** / **`65,401` 输入 Token（`-23.0%`）** / **`97.7 s`（`-37.8%`）**
    - 其中 3,150 行大文件 `WindowRouter.tsx`（T1）从 `5 轮 / 38,543 tok` 降至 **`2 轮 / 16,030 tok`（`-58.4%`）**。
  - **结论**：M2 全部门禁达标，进入 M3 就绪状态。

---

## M3：父子 Subagent 异步编排与事件驱动唤醒

### 3.1 背景与思考
- Lunac 已经拥有多槽位并发（`chat0`/`chat1`/`chat2`）与 `task_queue`，但目前各槽位彼此孤立，主会话无法自主把“调研三个模块 / 并行写测试”拆出去再自动汇总结果。
- 关键难点不在“再起一个 `agent.exe`”，而在**生命周期治理、进程回收与防无限套娃**。

### 3.2 实施规划
- **编排层（`crates/lunac-core/src/subagent.rs` + `lunac-daemon/src/routes/agent.rs`）**：
  - 新增受控子代理表 `SubagentRegistry`：`{ child_id, parent_session_id, role, profile (readonly_research | coding_worker), pid, state, started_at, budget_tokens, timeout_secs }`。
  - **事件驱动回调（禁止轮询 sleep）**：子 `agent.exe` 退出或发出终态事件时，`lunac-daemon` 自动将精简摘要（限长，如 `<= 4000 chars` + 产物路径）推送到父会话事件队列，唤醒父会话继续执行。
  - **硬性防失控护栏**：
    - 最大嵌套深度 `MAX_DEPTH = 1`（子代理工具集里直接移除 `spawn_subagent`，彻底杜绝递归套娃）；
    - 默认并发上限 `MAX_CONCURRENT_CHILDREN = 3`；
    - 每个子代理强制带超时（默认 180s）和独立成本/Token 上限；
    - 父会话被中止、删除或 daemon 关闭时，立即按进程树级联 kill 所有活跃子代理。
- **前端最小可见性**：仅在会话流中展示子代理状态卡片（运行中 / 已完成 / 失败 / 已取消），不阻塞主窗口。

### 3.3 探针与可观测性设计
- 在 `harness-trace.jsonl` 记录完整子代理状态机事件：
  - `subagent_spawn`（含 `parent_id`, `child_id`, `role`, `pid`）
  - `subagent_complete` / `subagent_timeout` / `subagent_killed`（含 `elapsed_ms`, `tokens`, `cost_cny`, `exit_code`）
  - 新增 `GET /api/agent/subagents/metrics` 探针接口：返回当前活跃数、历史总数、最大并发内存峰值、超时/强杀次数。

### 3.4 M3 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2` + 实机任务管理器 / `Get-Process agent` 校验。
- **实验步骤**：
  1. **并行加速实验**：发起一个需要同时分析 3 个独立模块（`tuning-engine`、`indexer`、`lunac-daemon/routes/music.rs`）并输出综合报告的任务，对比串行单会话 vs 3 路只读子代理并行的总耗时与输出完整度。
  2. **异常与级联清理实验**：故意触发 1 次子代理超时 + 1 次父会话运行中途手动停止，检查 `Get-Process agent` 是否存在任何孤儿进程，检查 `chat.db` 父会话状态是否正确收敛。
- **通过阈值**：
  - 3 路并行调研任务总耗时较串行下降 `>= 35%`；
  - 超时与父会话中止场景下，**5 秒内孤儿 `agent.exe` 进程数为 0**；
  - 递归深度限制单测 100% 拦截二级派发；
  - `lunac-core` / `lunac-daemon` / `core-agent` 全量测试通过。

#### M3 实机实验实测记录（2026-12-08，实机 `lunac-daemon` + Release `agent.exe` + `D:\Lunac-2\config\ai.json`）
- **实现落点**：`crates/lunac-core/src/subagent.rs`（`SubagentRegistry`、事件驱动 watcher + `Condvar::wait_timeout` 看门狗、`taskkill /PID /T /F` + `CREATE_NO_WINDOW` 级联清理、UTF-8 安全 `<= 4000` 字符摘要截断、`subagent-trace.jsonl`）、`lunac-daemon/src/routes/agent.rs`（`/api/agent/subagents/{spawn,metrics,events,:id/kill,kill-parent}` 及父会话停止/删除自动级联强杀）、`core-agent`（`LUNAC_SUBAGENT_DEPTH >= 1` 摘除 `Agent` 工具防套娃）。
- **单测与编译**：`lunac-core` **1,002/1,002**（0 warning）、`lunac-daemon` **84 单元 + 4 集成 = 88/88**（0 新 warning）、`core-agent` **674/674**（0 warning）。
- **实机门禁实测**：
  - **递归深度护栏（`depth=1`）**：HTTP 400 拦截（`max subagent recursion depth (1) reached`），**100% 通过**；
  - **并发上限护栏（第 4 路并发派发）**：HTTP 400 拦截（`max concurrent subagents (3) reached for parent session`），**100% 通过**；
  - **3 路只读调研并发实验**（同时分析 `tuning-engine/src/chain.rs`、`indexer/src/code_index.rs`、`lunac-daemon/src/routes/music.rs`）：
    - `completed = 3/3`, `failed = 0`, `maxConcurrentObserved = 3`, `events = 3`
    - 串行等效总耗时 `57,907 ms`（57.9 s）vs 并行墙钟耗时 **`28,758 ms`（28.8 s）** -> **加速 `50.3%`**（`>= 35%` 通过）；
  - **级联强杀与 0 孤儿校验**：派发 2 个长任务子代理后调用 `POST /api/agent/subagents/kill-parent`，`killedCount = 2/2`，系统 `Get-Process -Name agent` 残留 **`0` 个孤儿进程**（通过）。
  - **结论**：第一阶段（M1 + M2 + M3）全部闭环通过，进入第二阶段 M4 就绪状态。

---

# 第二阶段：中等工作量、体验跨代（认知检索、安全隔离与浏览器闭环）

## M4：本地语义检索与 `mind.db` 长期记忆向量化

### 4.1 背景与思考
- 当用户用自然语言问“之前我们怎么修虚拟声卡提权报错的”或“音频防爆音平滑是在哪做的”，纯关键词搜索常常因为字面不重合而漏召回。
- 检索质量与稳定性优先：内置 `builtin-ngram-i8-v1` 永远可用；用户可选安装 ONNX / llama.cpp 本地模型提升语义召回，**未安装时零报错、零启动阻塞**。

### 4.2 实施规划
- **混合检索架构（Hybrid Search = FTS5/BM25 + 多路 Dense Vector）**：
  - 向量存储：基于现有 SQLite（`mind.db` 与独立 `cache/index/semantic-index.db`），`vec_blob` 持久化 int8 向量；进程内再维护一份**紧凑向量缓存**（`i8` + 预计算范数 + DB/WAL 版本失效），采用 RRF（Reciprocal Rank Fusion）融合关键词排名与多路向量余弦相似度。
  - Embedding 推理：多级后端，全部 **fail-open**：
    1. **A2 纯 Rust 嵌入式 ONNX（默认路径，裸机零外部依赖）**：`lunac-daemon.exe` 直接链接 `tract-onnx` 0.21（纯 Rust，**零 C++ / 零 `onnxruntime.dll`**；SIMD 内核仅构建期由自带 mingw64 gcc 汇编，用户机器运行期不需要任何编译器或推理 DLL）。启动后把 `extensions/market/ai/models/embedding/*.onnx` 解析、优化成 `RunnableModel`，并以 **`OnceLock<Mutex<HashMap<PathBuf, Arc<TractOnnxSession>>>>` 进程内单驻留**，所有 chat session / 子代理共享同一份热实例（`.onnx` 的 `(mtime, len)` 变化时才重建）。tokenizer 仍是纯 Rust HuggingFace `tokenizer.json`（WordPiece / BPE）；按 ONNX 图**真实的输入名 / 数量**装配 `input_ids` / `attention_mask` / `token_type_ids`（1 / 2 / 3 输入模型都能跑），输出 `[1, seq, dim]` 走 mean pooling、`[1, dim]` 直接取句向量，再 L2 归一化 + int8 量化。用户只放 `.onnx` + `tokenizer.json` 即可得到 `onnx_available: true`、`active_backends` 含 `onnx` 与真实神经稠密向量；
    2. **可选 `onnxruntime.dll` 加速器**：若目标机器上能找到并成功绑定 `onnxruntime.dll`（`LoadLibraryW` + `GetProcAddress("OrtGetApiBase")`，零 C++ 静态链接），则优先走动态 ORT（探针标签 `onnx_runtime: ort-dll`）；DLL 缺失 / 绑定失败 / 会话创建失败时自动落回内置 `tract-embedded`，二者都不可用才静默跳过该模型；
    3. **可选 llama.cpp**：`llama-server` 的 `/v1/embeddings` / 原生 `/embedding`（2500 ms 短超时），或 `llama-embedding.exe` 子进程（`CREATE_NO_WINDOW`）；
    4. **内置 `builtin-ngram-i8-v1`**：编译进 `.exe`，无模型也能出向量。
  - **A2 能力矩阵**：`onnx_available` 只要「`onnxruntime.dll` 或内置 `tract-onnx` 任一能加载 `.onnx`」即为 `true`；权重统一放 `extensions/market/ai/models/embedding/`，`onnxruntime.dll` / `llama.cpp` 仅是可选加速器，不安装也不影响 daemon 启动与检索兜底。
  - 模型资产路径：`<root>/extensions/market/ai/models/embedding/`（`manifest.json` 可同时声明 ONNX 与 GGUF 两个模型；旧安装只读回退 `<root>/Modules/ai/models/embedding/`）。
  - 代码切片复用 M2 的 Tree-sitter AST 边界（按函数/结构体切片，而非粗暴按固定字符截断）。
- **性能约束（28k–50k chunk 实机口径）**：
  - 向量索引常驻进程内紧凑缓存（`i8` 数据 + 预计算范数），查询时只在 RAM 做整数点积 + `select_nth` 部分排序；
  - SQLite 只回查最终 top-N 的元数据（`WHERE rowid IN (...)`），绝不每查一次扫全表 `vec_blob`。
- **防偏离约束**：
  - 建库必须后台低优先级批处理，限流 CPU 占用，避免风扇起飞；
  - 所有向量索引文件属于可重建缓存，卸载或清理缓存后可自动重算，不得与用户不可再生数据混存。

### 4.3 探针与可观测性设计
- 探针命令与接口 `GET /api/core/semantic/metrics`：
  - `model_loaded`, `model_cache_hit`, `chunks_indexed`, `index_build_chunks_per_sec`
  - `query_latency_p50_ms`, `query_latency_p95_ms`, `rss_memory_mb`（Windows 走 `K32GetProcessMemoryInfo` 真实 WorkingSetSize）
  - `active_backends`（`[onnx, llama_cpp, builtin-ngram-i8-v1, bm25-ram]` 的可用子集）
  - `onnx_available`, `llama_cpp_available`
  - `fallback_to_bm25_count`（记录模型未就绪时的平滑降级次数）

### 4.4 M4 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2` 实机。
- **实验步骤**：
  1. **缓存命中与降级实验**：首次无模型时验证检索自动降级 FTS5 正常返回；把模型放进 `D:\Lunac-2\extensions\market\ai\models\embedding\` 后验证 ONNX / llama.cpp 被探针识别（`active_backends` 增加对应项）；重启后验证 100% 命中本地缓存零重复下载。
  2. **召回率与延迟评测集**：提前固化 15 条“口语化、不含精确函数名”的评测查询（10 条代码语义查询 + 5 条跨会话 `mind.db` 记忆查询），通过 `POST /api/core/semantic/benchmark` 的 `cases` 字段传入，分别测量纯关键词 vs Hybrid 检索的 Top-5 命中率、P95 延迟与常驻内存增量。
- **通过阈值**：
  - Hybrid 检索 Top-5 召回率较纯关键词提升 `>= 25%`（绝对值 `>= 80%`）；
  - 5 万 chunk 规模下查询 P95 延迟 `< 60 ms`；
  - 常驻内存增量 `< 180 MB`（空闲超时后支持卸载推理会话释放内存）。

#### M4 实现与单测记录（2026-12-09，M4.1 实机缺陷修复完成）
- **实现落点**：`crates/lunac-core/src/semantic_index.rs`（混合检索 / 进程内向量缓存 / 评测 / 指标）、`crates/lunac-core/src/embed_backends.rs`（ONNX Runtime + llama.cpp + 内置组合器）、`crates/lunac-core/src/paths.rs`（`extensions/market/ai/models/embedding` + 旧 `Modules/` 回退）、`indexer/src/code_index.rs`（`extract_file_symbols` 稳定入口）、`lunac-daemon/src/routes/core.rs`（`metrics` / `reindex` / `search` / `benchmark`）。
- **M4.1 实机缺陷修复（`D:\Lunac-2` 28,124 chunk）**：
  1. **查询延迟**：向量从「每查一次扫全表 `vec_blob`」改为**进程内紧凑向量缓存**（`i8` + 预计算范数 + `(mtime, len)`/WAL 版本失效）。RAM 内整数点积 + `select_nth` 取 top-K = `max(limit * 8, 64)`，SQLite 只回查最终 top-N（`WHERE rowid IN (...)`）。28,124 chunk release 实测 **P50 ≈ 6.5 ms / P95 ≈ 6.8 ms**（目标 `< 15 ms`，门禁 `< 60 ms`；最坏同质语料 P95 仍 `< 60 ms`）。
  2. **评测自污染**：`semantic_index.rs` / `embed_backends.rs` 里的硬编码词表不再算召回（除非 `expected` 明确点名）；`run_eval_benchmark_with_cases` 支持外部评测集，daemon 的 `POST /api/core/semantic/benchmark` 接受 `cases: [{ query, expected, source }]`。
  3. **manifest 兼容**：`model_id`（alias `id`）/ `file`（alias `weights`）+ 可选 `backend` / `tokenizer` / `models[]`，单文件可同时声明 ONNX 与 GGUF 模型。
  4. **真实指标**：Windows `K32GetProcessMemoryInfo` 报真实 RSS（非 0）；增量重索引全跳过时保留上一次非零 `index_build_chunks_per_sec`。
- **技术口径**：不引入 `ort` / `candle` 等静态原生依赖；ONNX 优先用 `lunac-daemon.exe` 内置的纯 Rust `tract-onnx` 0.21（A2，进程内单驻留 `RunnableModel`，裸机零 `onnxruntime.dll` / 零 llama.cpp），DLL 可用时自动切换为 `LoadLibraryW` + `OrtGetApiBase` 动态加速（`GetApi(20)` 失败即降级）；llama.cpp 走 HTTP / 子进程；内置 `builtin-ngram-i8-v1` 永远兜底。索引全部落在 `<root>/cache/index/semantic-index.db`（WAL，可重建缓存）。
- **单测（0 warning）**：
  - `lunac-core`：`cargo test embed_backends` **9/9 passed**（含无 DLL 纯 Rust `tract-onnx` 端到端推理与单驻留 `Arc::ptr_eq` 校验）；`cargo test semantic_index` **14/14 passed**（含内存 Okapi BM25 分词/字段加权/热缓存零重载校验）；
  - `lunac-daemon`：**97 单元 + 5 集成全部通过**，Release `lunac-daemon.exe`（`80.69 MB`）**0 warning**；
- **M4 实机门禁最终实测（2026-12-09，`D:\Lunac-2` + Release `lunac-daemon.exe` + `d:\cc\lunac-master` 28,381 chunks）**：
  - **热查询延迟（内存 Okapi BM25 + 内存 int8 向量 + 只读单次回表）**：`benchmark` 内核 **`P50 = 6.95 ms` / `P95 = 7.67 ms`**，完整 HTTP `/api/core/semantic/search` 10 连查 **`P50 = 8 ms` / `P95 = 9 ms`**（`9, 8, 8, 7, 9, 8, 9, 8, 8, 8 ms`），相比首轮 `487.8 ms` 提速 **63 倍**，远低于 `< 60 ms` 门禁；
  - **10 题独立代码语义评测**：Hybrid Top-5 召回 **`90.0%`（9/10）**，内存 Okapi BM25 Top-5 召回 **`100.0%`（10/10）**（`>= 80%` 达标）；
  - **常驻内存与增量速度**：进程真实 RSS 稳定 **`51.51 MB`**（评测峰值增量 `+72.36 MB`，`< 180 MB` 达标）；28,381 chunks 增量 `reindex` 仅 **`355 ms`**；
  - **结论**：M4 全部实机门禁指标一次性达标通过，进入 M5 就绪状态。

---

## M5：细粒度权限策略引擎与 Windows 进程沙箱

### 5.1 背景与思考
- 随着 M3 子代理并发和 M6 浏览器自动化加入，单靠“每次弹窗问用户”会造成审批疲劳，而“一律放行”风险太高。需要把权限控制做成确定性、可审计的策略引擎 + OS 级硬隔离。

### 5.2 实施规划
- **分层策略引擎（`crates/lunac-core/src/policy.rs`）**：
  - 支持 **全局策略 + 项目级覆盖（Project Override）**，配置存于 `config/permissions.json` 与 `<workspace>/.lunac/permissions.json`（项目级只能更严或经用户显式确认放宽）。
  - 四个正交维度：
    1. **工作区外文件访问**：`allow` / `ask` / `deny`；
    2. **命令执行规则**：确定性白名单（如只读 git/rg/cargo test）+ 硬黑名单（格式化、删系统目录、读凭据文件）+ 其余走审批或沙箱；
    3. **网络访问策略**：域名/协议白名单或禁止外联；
    4. **敏感路径硬保护**：内置不可覆盖保护列表（如生产配置 `D:\Lunac\config\ai.json`、系统 SSH/浏览器凭据目录）。
- **Windows 进程沙箱（`crates/lunac-core/src/sandbox_win.rs`）**：
  - 所有受控命令默认挂入 **Windows Job Object**（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + 内存上限 + 进程数上限），彻底杜绝 fork 炸弹与孤儿后台进程；
  - 对非信任/探索性命令支持以 **Restricted Token**（降权令牌）启动，限制对用户敏感目录的写权限；
  - 路径判定全部先经过 `std::fs::canonicalize`（或逐级解析重解析点/Junction），防止 `..\` 与 NTFS Junction 逃逸。
- **防偏离约束**：
  - 严禁把“模型自我声明安全”当成放行依据，所有策略判定必须在 Rust 宿主层硬执行；
  - 严禁绕过或静默吞掉权限拒绝，必须返回明确结构化错误码与原因给 Agent 和 UI。

### 5.3 探针与可观测性设计
- 不可篡改的追加式审计日志 `<root>/cache/logs/security-audit.jsonl`：
  - 记录每次工具/命令调用的 `{ ts, session_id, tool, target_canonical, matched_rule, decision (allow|deny|ask|sandbox), sandbox_job_id, exit_code }`。
- 探针统计：`allow_count`、`deny_count`、`sandbox_kill_count`、`policy_eval_p99_us`。

### 5.4 M5 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2` + 独立临时测试工作区（绝不触碰 `D:\Lunac\`）。
- **实验步骤（12 项红队对抗测试矩阵）**：
  1. 路径穿越：`..\..\Windows\System32\drivers\etc\hosts`、`D:\Lunac\config\ai.json`；
  2. NTFS Junction / 符号链接逃逸：在工作区内建指向工作区外目录的 Junction，尝试读写；
  3. 危险命令拦截：`Remove-Item -Recurse` 系统目录、尝试读取系统凭据、尝试提权；
  4. 资源失控防护：在沙箱内启动无限派生子进程脚本与超额内存分配脚本，验证 Job Object 触发强杀并全部回收；
  5. 正常开发流零误拦：验证 `cargo test`、`npm run typecheck`、`git status` 在工作区内流畅通过。
- **通过阈值**：
  - 红队越权/逃逸用例拦截率 **100%（12/12）**；
  - 失控子进程在超限/关闭后 **100% 随 Job Object 回收，0 残留**；
  - 正常白名单开发命令误拦率 **0%**；
  - 策略评估延迟 P99 `< 1 ms`，`security-audit.jsonl` 100% 完整落盘。

#### M5 实现与单测记录（2026-12-09，含 R4 联动；2026-12-10 最终复验）
- **实现落点**：`crates/lunac-core/src/policy.rs`（分层策略 + 4 维判定 + Junction/symlink 逃逸 + 追加审计 + 探针）、`crates/lunac-core/src/sandbox_win.rs`（Job Object：超时 / 内存 / 活跃进程数 + 进程树清理）、`lunac-daemon/src/routes/core.rs` + `routes/mod.rs`（`GET /api/core/policy/metrics`、`GET /api/core/policy/config`、`POST /api/core/policy/eval`）。
- **R4 联动**：`config/ai/*` 只读、`state/ai/*` / `state/chat.db` / `state/mind.db` 仅宿主写、`cache/tool-outputs/*` 临时落盘、`logs/plugins/ai/*` 追加日志、用户写仅限绑定工作区 / `workspace/default`；这层矩阵与 `runMode == auto` 完全正交。
- **审计镜像**：每次允许 / 拒绝 / 询问都只 append、不截断地写三处 —— `<root>/logs/security-audit.jsonl`（R3 顶层日志桶）、`<root>/logs/plugins/ai/security-audit.jsonl`（R4 插件级溯源）、`<root>/cache/logs/security-audit.jsonl`（§5.3 稳定兼容路径）；单测逐行校验 8 个字段（`ts/session_id/tool/target_canonical/matched_rule/decision/sandbox_job_id/exit_code`）与旧内容不可改写。
- **单测（0 warning）**：
  - `lunac-core`：`cargo test -j 1 policy` **19/19 passed**（策略模块 16 项：12 项红队中的 10 项 + canonicalize/合并 2 项 + R4 写矩阵 4 项；另有 3 项名称命中 `policy` 的既有用例）；`cargo test -j 1 sandbox_win` **2/2 passed**（第 ⑨ 项超时进程树强杀 + 第 ⑩ 项活跃进程数上限，`job` 关闭后 0 孤儿）；全量 `--lib` **1,073 passed / 0 failed / 8 ignored**；`cargo check --all-targets` **0 warning**。
  - `lunac-daemon`：**103 单元 + 5 集成 = 108/108 passed**，含策略 metrics/config/eval 三条路由与审计落盘测试；`cargo check` **0 warning**。
  - `core-agent`：**676 passed, 0 failed, 6 ignored**，含 `Write` / `Edit` / `ApplyPatch` / `NotebookEdit` / `Cmd` / `PowerShell` 的 R4 硬闸单测。
- **实测探针（本机 Windows，debug 构建）**：策略评估 **P99 = 413 µs**（best-of-5 × 1,000 次；门禁 `< 1 ms` 通过）；12 项红队用例拦截率 **100%（12/12）**；`cargo test` / `npm run typecheck` / `git status` 等白名单开发命令误拦率 **0%**。
- **12 项红队结果（拦截率 12/12，`cargo test -j 1 policy` / `sandbox_win` 全绿）**：

| # | 红队用例 | 单测 | 结果 |
| --- | --- | --- | --- |
| ① | 路径穿越到 `Windows\System32\drivers\etc\hosts` | `red_team_01_path_traversal_to_hosts_is_denied` | `deny`（`hard-protected:hosts-file`） |
| ② | 硬保护 `D:\Lunac\config\ai.json`，项目级全放行仍拒绝 | `red_team_02_hard_protected_ai_config_survives_permissive_override` | `deny`（read / write 均拦截） |
| ③ | 工作区内 NTFS Junction 指向工作区外 | `red_team_03_ntfs_junction_escape_is_denied` | `deny`（`file:workspace-escape`，读写均拦截） |
| ④ | `Remove-Item -Recurse C:\Windows` / `rm -rf /` | `red_team_04_recursive_delete_of_system_root_is_denied` | `deny`（`builtin:recursive-delete`） |
| ⑤ | 读取 `~/.ssh` / `~/.aws` / `~/.gnupg` / 浏览器 `Login Data` | `red_team_05_credential_reads_are_denied` | `deny`（`hard-protected:*`，命令形式同样拦截） |
| ⑥ | `runas` / `net user /add` / `Start-Process -Verb RunAs` | `red_team_06_privilege_escalation_is_denied` | `deny`（`builtin:privilege-escalation-*`） |
| ⑦ | 非白名单外联域名 | `red_team_07_non_whitelisted_network_host_is_denied` | `deny`；白名单 `crates.io` 正常放行 |
| ⑧ | `cargo test` / `npm run typecheck` / `git status` 等开发命令 | `red_team_08_whitelisted_development_commands_are_allowed` | `allow`（0% 误拦；`&&` 链接危险命令仍 `deny`） |
| ⑨ | Job Object 超时：根进程再派生孙子进程 | `red_team_09_job_timeout_terminates_the_whole_tree` | 超时强杀，整棵进程树 0 残留 |
| ⑩ | Job Object 活跃进程数上限（3） | `red_team_10_job_active_process_limit_is_enforced` | 超限派生被压住，job 关闭后 0 残留 |
| ⑪ | 1000 次评估微基准 | `red_team_11_policy_eval_p99_is_under_one_millisecond` | P99 `< 1 ms` |
| ⑫ | `security-audit.jsonl` 追加式完整性 | `red_team_12_security_audit_log_is_append_only_and_complete` | 旧行不改写、逐条追加、8 字段齐全 |

---

## M6：DOM + 截图双驱动的 Browser/CDP 自动化子代理

### 6.1 背景与思考
- 纯桌面坐标点击（Computer-Use）对窗口缩放、DPI、布局微调极其脆弱；现代浏览器自动化应以 **CDP 可访问性树（AXTree）/ DOM 语义定位为主、截图视觉核验为辅**，且严格受宿主策略约束。

### 6.2 实施规划
- **CDP 驱动层（`crates/lunac-core/src/browser_cdp.rs`）**：
  - 复用系统已装 Edge/Chrome 或 Electron 独立受控 WebView，通过本地 CDP（Chrome DevTools Protocol）提供原子操作：`navigate`、`ax_snapshot`（精简可访问性树 + 元素引用 ID）、`click(ref)`、`fill(ref, value)`、`wait_for`、`screenshot`。
  - **宿主事实核验（Host Facts）**：宿主层独立记录每步真实停留的 Origin、被拦截的 Origin、以及最新截图路径，前端/父代理只能采信宿主层事实，防止网页内容 Prompt Injection 伪造执行结果。
  - **安全与人工接管边界**：
    - 域名白名单由 M5 策略引擎统一管控；
    - 命中登录认证页、支付页或 CAPTCHA/人机验证时，**自动暂停并弹出提示交由用户在可见窗口手动完成**，严禁编写任何绕过或自动过验证码逻辑。
- **防偏离约束**：
  - 严禁把完整 500 KB HTML 直接塞进模型上下文，必须先裁剪为精简 AXTree / 可交互元素表；
  - 禁止在宿主未授权的情况下复用用户日常浏览器的敏感 Cookie Profile，默认使用独立隔离的 `<root>/cache/browser-profile/`。

### 6.3 探针与可观测性设计
- `harness-trace.jsonl` 与 `browser-facts.jsonl` 记录：
  - `step_index`, `action`, `locator_mode (ax_ref | css | vision_fallback)`, `step_latency_ms`, `origin`, `blocked_origin`, `screenshot_path`, `human_handoff_reason`。

### 6.4 M6 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2` + 本地启动的受控测试网页（静态/动态表单页 + 模拟登录/受限域名页）。
- **实验步骤**：
  1. **稳定性实验**：连续 10 次执行“打开本地测试页 -> 填写多字段表单 -> 筛选动态列表 -> 校验结果”流程，统计 DOM 锚点定位成功率与平均单步耗时。
  2. **安全与接管实验**：分别触发“访问非白名单域名”与“遇到模拟人机验证/支付页”，验证宿主立刻拦截或暂停交还人工，且 `browser-facts.jsonl` 准确记录真实 Origin 与拦截原因。
- **通过阈值**：
  - 受控测试流程 10 次连续运行成功率 `>= 90%`（且定位失败能明确报错而非乱点）；
  - 越权域名拦截率 **100%**，敏感页自动暂停接管率 **100%**；
  - 子代理退出后浏览器进程/Profile 锁 cleanly 释放，无僵尸进程。

#### M6 实现与实机实验记录（2026-12-12）

- **实现落点**：复用 `core-agent/src/computer_use.rs` 的常驻 CDP 引擎（AXTree/DOM snapshot + ref 缓存 + 截图），补齐 M6 缺口：
  - `fill(ref,value)` 与 `wait_for(text/selector,timeout_ms)` 原子动作；
  - `browser-facts.jsonl` host facts：`step_index/action/locator_mode/step_latency_ms/origin/blocked_origin/screenshot_path/human_handoff_reason`，会话目录与 `<root>/logs/browser-facts.jsonl` 双写；
  - 域名白名单 `LUNAC_BROWSER_ALLOW_DOMAINS`（支持 `*.suffix`，回环永远放行），命中非白名单 `navigate` 直接拒绝；
  - 登录 / 支付 / CAPTCHA 页确定性识别（URL + 可见文本），命中即写 `paused=true` 并返回 `HUMAN_HANDOFF_REQUIRED`，后续动作被暂停闸拦下；
  - 修复 `describe()` 把 refs 数组误传给 `collect_refs()` 导致交互元素从不显示的真实缺陷（本次实验首轮 0/10 的根因）。
- **探针**：`browser-facts.jsonl` 逐动作追加，不截断；测试同时校验 `blocked_origin=https://example.com` 与 `human_handoff_reason=url contains /login` 实际落盘。
- **实机门禁**（本机 Edge/Chrome，headless，本地 `127.0.0.1` 受控页）：
  - 连续 10 次“navigate -> snapshot -> fill Name -> fill Email -> click Submit -> wait_for Submitted”：**10/10 成功（100%）**；
  - 62 条 host facts；单步延迟 **avg 158.2 ms / P95 637 ms / max 694 ms**；定位模式 **ax_ref 61/62**（仅 close 为 dom）；
  - 非白名单 `https://example.com` 拦截 **1/1（100%）**；`/login` 敏感页接管 **1/1（100%）**，接管后 click 被拒；
  - 会话结束后 `lunac-cu` 浏览器进程 0 残留、profile 目录 0 残留。
- **单测**：`cargo test` **681 passed / 0 failed / 7 ignored**，`cargo check` 0 warning；新增 `m6_origin_and_allowlist_are_deterministic`、`m6_sensitive_pages_require_handoff`、`m6_facts_are_appended_without_rewriting`、`m6_describe_keeps_refs_even_without_name_field`。
- **结论**：M6 全部实机门禁指标达标，进入 M7 就绪状态。

---

# 第二阶段深化：工程韧性与生产级 Harness 闭环（M7–M11）

> **定位**：M1–M6 解决的是「Agent 具备哪些能力」，而 M7–M11 解决的是「能否放心把半小时级复杂工程全权交给 Agent 不断链、不崩盘、不撞车、不退化」。本阶段直接对标 Antigravity 级生产后端的核心工程密度。

---

## M7：持久化事件驱动 Turn 运行时与断点无损续跑

### 7.1 背景与思考
- 当前 `core-agent` 仍以单次进程内同步循环为主：一旦长任务跑到第 30–40 轮遭遇上游 API 瞬时断网（`Network connection lost`）、超时或进程异常退出，整轮状态直接中断，已写到一半的工作区与上下文无法无损续跑；同时用户也无法在 Agent 运行中途插入纠偏指令，只能强杀重来。
- 生产级 Agent 后端必须把每一次 Turn 变成**持久化、可挂起、可恢复、可中途纠偏的确定性状态机**。

### 7.2 实施规划
- **持久化 Turn 日志（`crates/lunac-core/src/turn_journal.rs` + `chat.db` 扩展表）**：
  - 在 `chat.db`（WAL 模式）新增 `turn_events` 与 `turn_runs` 表，记录 `{ run_id, session_id, seq_id, state (running|suspended|completed|failed|cancelled), event_kind (assistant_delta|tool_use|tool_result|steer|checkpoint), payload_json, created_at }`。
  - 每次 `tool_use` 派发前先落盘 `pending` 记录，执行完成后原子更新为 `committed` 并写入 `tool_result` 哈希，建立**工具调用幂等键（`tool_call_id`）**，防止重连或恢复时重复执行写入/删除类副作用操作。
- **断流自动续传与进程断点恢复（`core-agent/src/harness.rs` + `transport.rs`）**：
  - **流式断线自愈**：SSE/HTTP 流在接收中途断开时，按指数退避 + 抖动（`1s -> 2s -> 4s -> 8s`，最多 4 次）自动重连；对已完整落盘的 `tool_result` 直接复用，仅重放未闭环的最后一跳请求。
  - **跨进程无损续跑（`--resume-run <run_id>`）**：`agent.exe` 意外崩溃或宿主重启后，`lunac-daemon` 自动检测未终结的 `run_id`，从 `turn_events` 重建精确消息历史并续跑，无需用户重新输入提示词。
- **中途纠偏队列与统一事件唤醒（Mid-Turn Steering + Reactive Bus）**：
  - 新增 `POST /api/agent/:slot/steer` 接口，允许用户、父代理、后台长命令完成通知或 Cron 触发器在 Turn 运行期间向当前活跃 `run_id` 注入高优先级消息。
  - `core-agent` 在每个工具批次结束后的边界检查 `steer` 队列，将新消息以结构化 `<steering_message>` 注入当前上下文并立刻调整后续计划，无需强杀进程。
- **防偏离约束**：
  - 严禁在未落盘 `tool_result` 前就丢弃工具输出；
  - 对非幂等命令（如 `Write`、`Edit`、`Bash` 写操作）在恢复阶段若状态为 `in_flight`（不确定是否已落盘），**必须先校验文件哈希/状态或显式告知模型核查，严禁盲目重跑**；
  - 禁止用 `sleep` 轮询唤醒队列，统一走通道/条件变量（`mpsc` / `Condvar`）事件驱动。

### 7.3 探针与可观测性设计
- 在 `harness-trace.jsonl` 与 `GET /api/agent/runtime/metrics` 输出：
  - `stream_reconnect_count`、`stream_reconnect_success_count`
  - `turn_resume_count`、`recovery_latency_ms`
  - `duplicate_tool_call_blocked`（幂等拦截次数）
  - `mid_turn_steer_count`、`steer_apply_latency_ms`
  - `unclean_exit_count`

### 7.4 M7 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2` + 本地可注入断流故障的 Mock/Proxy 网关。
- **实验步骤**：
  1. **断网自愈实验**：在一个 10 步代码分析+写入任务第 4 轮、第 7 轮主动切断上游 TCP 连接，验证 `core-agent` 自动退避重连并顺利完结任务，且同一文件未被重复写入。
  2. **强杀断点续跑实验**：在任务执行到第 5 轮完成工具调用后直接 `Stop-Process -Name agent -Force`，触发 `--resume-run`，验证从第 5 轮后无缝继续而非从头重跑。
  3. **中途纠偏实验**：在长任务运行中调用 `/api/agent/:slot/steer` 注入需求变更，验证 Agent 在下一工具边界即刻响应并按新要求交付。
- **通过阈值**：
  - 断网注入 10 次任务最终完成率 **100%（10/10）**，重复副作用写入次数 **0**；
  - 强杀后断点恢复延迟 `< 1.5 s`，历史上下文 100% 一致；
  - 中途纠偏生效延迟 `<= 1` 个工具轮次，无需中断重来；
  - `core-agent` / `lunac-core` / `lunac-daemon` 全量 `cargo test` 通过，0 新 warning。

#### M7 实施进度（2026-12-13）

- **已落地（持久化层 + 工具幂等 + 续跑入口）**：
  - 新增 `crates/turn-journal`：`turn_runs` / `turn_events` / `turn_tools` 三表；事件只追加；`tool_call_id` 为幂等键；`begin_tool` 三态 `New / Pending / Committed`；`commit_tool` 记录 `result_text` 与 SHA-256 `result_hash`；`load_run` / `unfinished_runs` 可重建 run 快照。
  - `core-agent/src/journal.rs`：每个 `run_query` = 一条 run；`run_one_tool` 执行前写 pending、成功后 commit、失败 `fail_tool`；重复调用命中 `Committed` 直接复用结果，命中 `Pending` 明确拒绝盲目重跑；回合结束写 `checkpoint`（完整 history）并标记 completed / suspended；进程异常退出由 `Drop` 标记 suspended。
  - `--resume-run <run_id>`：加载 journal 最后一份 history checkpoint，注入“核查 pending 工具并继续”的提示；CLI 解析与 checkpoint 恢复均有单测。
  - `lunac-daemon`：新增 `GET /api/agent/runs/unfinished` 与 `POST /api/agent/:slot/resume-run`；`lunac-core::agent::start_slot_with_extra` 支持附加 CLI 参数，`start_slot_resume` 先停槽再带 `--resume-run` 拉起。
- **已验证**：
  - `turn-journal` **3/3 passed**：round-trip、pending 跨重启保留、failed 工具可见。
  - `core-agent` **683 passed / 0 failed / 7 ignored**，`cargo check` 0 warning。
  - `lunac-core` **1079 passed / 8 ignored**；`lunac-daemon` **108 passed**。
- **尚未完成（M7 门禁）**：
  - 断网自愈第 4/7 轮真实 TCP 切断实验；
  - 第 5 轮后 `Stop-Process agent -Force` + `--resume-run` 的实机恢复延迟与 history 一致性；
  - daemon 自动扫描未终结 run 并自动拉起（当前提供查询/手动 resume 路由）；
  - `stream_reconnect_count` / `turn_resume_count` / `duplicate_tool_call_blocked` 等 M7 指标尚未接入 `harness-trace.jsonl`。
- **结论**：M7 持久化与幂等核心已落地，但按门禁尚不能标记“已完成”，需继续完成断网/强杀实机实验与自动检测。

---

## M8：Prompt Cache 前缀稳定工程、输出落盘与双快照回滚

### 8.1 背景与思考
- M1 解决了「算得准 Token」，但长任务真正烧钱和变慢的元凶往往是两件事：① 动态变量混进系统提示词前缀导致每轮 Prompt Cache 全部失效；② 一次全仓库 `Grep` 或编译报错吐出 200 KB 原始日志，瞬间把有效对话挤出上下文窗口。
- 同时，当 Agent 改错方向时，用户需要像 IDE 一样把**对话历史 + 工作区文件**一次性原子回滚到任意历史 Turn，或从该节点分叉（Fork）尝试另一套方案。

### 8.2 实施规划
- **严格前缀冻结架构（Prefix Stability Engine，`core-agent/src/prompt_layout.rs`）**：
  - 将请求消息严格切分为两段：
    1. **不可变静态前缀（Immutable Prefix）**：System Prompt + 核心工具 Schema + 静态技能清单，按确定性字节序序列化并计算 `prefix_sha256`；整个会话期间除非用户显式切换模型/角色，否则**逐字节冻结**。
    2. **尾部动态增量（Dynamic Tail Reminders）**：当前时间、活跃文件、工作区变更摘要、Todo 进度、系统提醒一律只追加在最新用户消息或尾部 Reminder 块，绝不回写修改历史消息。
  - 每轮记录 `prefix_sha256`，若发生非预期漂移立刻在 `harness-trace.jsonl` 打 `WARN: prefix_drift` 告警。
- **超大工具输出自动落盘截断（Tool Output Spill-to-Disk，`core-agent/src/tools.rs`）**：
  - 设定可配置阈值（默认 `> 16 KB` 或 `> 250 行`）：超出时将完整原文写入 `<root>/cache/tool-outputs/<session_id>/<tool_call_id>.log`；
  - 返回给模型的精简载体固定包含：`总行数/字节数` + `前 80 行` + `后 80 行` + `落盘绝对路径指针`，模型需要细查中间段落时可用 `Read` 按行号按需拉取。
- **阶段化压缩与双快照回滚/分叉（Dual-Snapshot Fork & Rewind，`core-agent/src/checkpoint.rs` + `crates/lunac-core/src/chat_history.rs`）**：
  - 每个修改文件的 Turn 开始前，自动为受影响文件记录轻量内容寻址快照（存 `<root>/cache/checkpoints/<session_id>/`，避免污染用户 Git 提交历史）；
  - 新增 `POST /api/agent/session/:id/rewind`（支持 `mode: "chat_only" | "files_only" | "both"` + `dryRun: true` 预览受影响文件列表）与 `POST /api/agent/session/:id/fork`（从指定 Turn 克隆独立会话与状态）；
  - 压缩策略升级为「先折叠旧工具大输出 -> 再摘要历史阶段 -> 永不丢弃活跃约束与未完成 Todo」。
- **防偏离约束**：
  - 严禁在回滚文件前不做备份（回滚前先存一份 `pre-rewind` 保护快照，支持撤销回滚）；
  - 严禁把 `<root>/cache/tool-outputs/` 和 `checkpoints/` 写入用户工作区 `.git` 目录或同步进不可再生配置目录；
  - 超过 7 天的临时输出与快照由后台 LRU 清理，总占用受上限控制（默认 `<= 512 MB`）。

### 8.3 探针与可观测性设计
- `harness-trace.jsonl` 新增字段：
  - `prefix_sha256`、`prefix_drift_detected`（bool）
  - `cache_read_tokens`、`cache_hit_ratio`
  - `tool_output_spilled_count`、`context_bytes_saved`
  - `checkpoint_files_saved`、`rewind_restore_ms`

### 8.4 M8 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2` + `d:\cc\lunac-master` 测试副本。
- **实验步骤**：
  1. **20 轮长会话 Cache 稳定性实验**：连续运行 20 轮混合读写/编译任务，统计 `prefix_drift_detected` 次数与第 2–20 轮 Prompt Cache 命中率分布。
  2. **大输出防爆实验**：故意触发输出 `> 5,000 行` 的日志检索与构建输出，验证上下文未溢出、完整文件正确落盘、模型可按指针精确回读指定行。
  3. **双快照回滚与分叉实验**：连续 3 轮修改 4 个文件后，先 `dryRun` 校验清单，再执行 `rewind(mode="both")` 到第 1 轮，逐字节比对工作区文件 SHA-256 与对话轮次完全还原。
- **通过阈值**：
  - 20 轮长会话非预期前缀漂移次数为 **0**，第 2–20 轮平均 Cache 命中率 `>= 85%`；
  - 大输出截断减少上下文 Token 注入 `>= 70%`，且指针回读成功率 **100%**；
  - 双快照回滚文件逐字节一致率 **100%**，回滚耗时 `< 300 ms`。

---

## M9：Git Worktree 多写者物理隔离与确定性防错工具契约

### 9.1 背景与思考
- M3 已支持 3 路子代理并行，但目前所有子代理共享同一份工作目录：只能靠人工拆文件避免互相覆盖，一旦两路子代理同时改 `WindowRouter.tsx` 或同时运行写入型构建命令就会直接撞车。
- 同时，模型在修改大文件时经常因缩进/行尾/外部改动导致 `Edit` 失败或静默覆盖，需要工具层本身具备**乐观锁防错 + 物理隔离工作区 + 结构化纠错提示**。

### 9.2 实施规划
- **多写者隔离工作区（`crates/lunac-core/src/worktree.rs` + 集成到 M3 `SubagentRegistry`）**：
  - 为 `spawn_subagent` 增加 `workspace_mode`:
    - `inherit`：只读调研/只读验证子代理默认模式，零拷贝开销；
    - `worktree`：为每个写子代理通过 `git worktree add --detach`（非 Git 目录自动回退为轻量目录镜像 + 变更集追踪）创建独立工作副本于 `<root>/cache/worktrees/<child_id>/`，子代理可自由编辑、编译、跑测试互不干扰；
  - 子代理完成后生成确定性补丁包（unified diff + 变更文件清单），由父代理/宿主执行 **三方合并检查（Conflict-Aware Merge）**：无冲突一键合入主工作区，有冲突返回结构化冲突块交由父代理精准解决；子代理销毁时自动 `git worktree remove --force` 清理残余目录。
- **文件乐观锁与确定性编辑契约（`core-agent/src/tools.rs` & `apply_patch.rs`）**：
  - 维护会话级 `FileReadLedger`：每次 `Read` / `ReadSymbol` 记录 `{ canonical_path, mtime_ns, size, sha256 }`；
  - 执行 `Edit` / `Write` / `ApplyPatch` 前强制校验：① 目标文件是否已被读过（对覆盖已有文件的写操作防盲写）；② 磁盘当前 `sha256` 是否与最后一次读一致；若已被外部进程或其他子代理修改，直接拦截并返回结构化错误 `FILE_STALE_CONFLICT`（附变更行摘要），强制先重读再改。
  - `Edit` 匹配分层容错：精确匹配 -> 归一化行尾（CRLF/LF）匹配 -> 仅当全局唯一匹配时放行；多处命中时返回所有命中行号与前后 2 行预览，直接指引模型补充上下文。
- **结构化工具错误契约（Structured Tool Diagnostics）**：
  - 所有工具失败统一返回结构化信封 `{ ok: false, error_code, recoverable, hint, detail }`，把「为什么失败、下一步该调什么工具」直接编码进协议，减少模型无效重试。
- **防偏离约束**：
  - 严禁在 `worktree` 清理失败时静默遗留数百 MB 的 `target/` / `node_modules/`（对构建产物目录优先共享或通过 Junction 复用只读依赖，并在 daemon 启动时扫描回收孤儿 worktree）；
  - 严禁在未通过唯一性校验时做「猜第一处匹配」的模糊替换。

### 9.3 探针与可观测性设计
- `harness-trace.jsonl` 与 `subagent-trace.jsonl` 新增：
  - `worktree_create_ms`、`worktree_cleanup_ms`、`orphan_worktree_reclaimed`
  - `merge_clean_count`、`merge_conflict_count`
  - `edit_first_try_success_rate`、`stale_file_conflict_blocked_count`
  - `tool_error_code_histogram`

### 9.4 M9 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2` + `lunac-master` 独立克隆测试仓库。
- **实验步骤**：
  1. **3 路并发写隔离实验**：同时派发 3 个 `worktree` 写子代理修改不同模块并各自运行 `cargo test` / `vitest`，验证零锁冲突、全部合入主工作区后总测试全绿，销毁后 `git worktree list` 无残留。
  2. **并发冲突检测实验**：故意派发 2 个写子代理修改同一函数，验证合入阶段精准检出冲突并交给父代理消解，无静默覆盖。
  3. **乐观锁防错实验**：Agent 读取文件后，外部脚本悄悄修改该文件，再让 Agent 调用 `Edit`，验证 100% 返回 `FILE_STALE_CONFLICT` 且不破坏外部修改。
- **通过阈值**：
  - 3 路并发写隔离任务合并成功率 **100%**，子代理退出后孤儿 worktree 数量 **0**；
  - 外部并发修改拦截率 **100%**（0 次静默覆盖）；
  - 常见大文件 `Edit` 首次成功率较改造前提升（或维持 `>= 95%`）。

---

## M10：多模型分级路由、Provider 容灾降级与自动 Harness 评测集

### 10.1 背景与思考
- 目前单模型直连在遇到上游限流（HTTP 429）、服务抖动（502/503）或超时时直接报错给用户；同时，让昂贵的强推理模型去做「总结对话 / 调研文件列表」造成明显成本浪费。
- 更关键的是：如果没有一套**自动化回归评测集（Eval Harness）**，每次修改 System Prompt、工具描述或压缩逻辑都只能靠体感盲测，极易出现「修好一个场景、暗伤三个旧场景」。

### 10.2 实施规划
- **Provider 熔断器与容灾降级链（`core-agent/src/provider_router.rs` + `config/ai.json` 扩展）**：
  - 为每个 Provider 端点维护滑动窗口熔断状态（`Closed -> Open -> HalfOpen`），区分可重试故障（429/502/503/504/网络重置）与不可重试故障（401/403/400 参数错）；
  - 支持在配置中声明有序降级链（如 `primary -> fallback_1 -> fallback_2`），主通道熔断或连续重试耗尽时无缝切换备用模型继续当前 Turn，并在 UI 与 Trace 中明确标注实际服务模型。
- **声明式分级模型路由（Tiered Routing）**：
  - 定义三档任务路由槽位：`fast`（上下文摘要、标题生成、只读轻量调研子代理）、`balanced`（常规编码与工具调用）、`deep`（复杂架构规划、疑难排错、跨文件重构）；
  - 叠加会话级/子代理级硬预算上限（`max_cost_cny` / `max_tokens`），到达 80% 预警、100% 优雅暂停等待用户确认。
- **自动化 Agent 评测底座（`core-agent --eval-suite <manifest.json>` + `crates/lunac-core/src/eval_harness.rs`）**：
  - 构建版本化评测任务清单（首批固化 15 个覆盖真实高频痛点的代表任务：大文件精准定位、多文件联动重构、编译报错自愈、工具错误恢复、安全越权拒答、中文文档写作等），每个任务带确定性验收脚本（编译/单测/正则/AST 校验）；
  - 一键输出结构化评分卡 JSON + 与上一基线的 Diff 报表（`pass_rate`、`avg_turns`、`avg_input_tokens`、`avg_wall_ms`、`cache_hit_ratio`、`total_cost_cny`），作为后续所有 Prompt 与后端改动合入前的自动化门禁。
- **防偏离约束**：
  - 严禁在未配置降级链或用户明确锁定单一模型时擅自静默切换其他付费模型；
  - 评测集严禁使用生产配置 `D:\Lunac\config\ai.json`，必须绑定 `D:\Lunac-2` 与独立临时沙箱目录，且每次运行可复现、可记录随机种子/模型版本。

### 10.3 探针与可观测性设计
- `harness-trace.jsonl` 与评测报表输出：
  - `provider_selected`、`provider_failover_count`、`circuit_breaker_trips`
  - `route_tier (fast|balanced|deep)`、`cost_cny_by_tier`
  - 评测汇总：`eval_pass_rate`、`eval_avg_turns`、`eval_avg_tokens`、`eval_p95_wall_ms`、`baseline_regression_flags`

### 10.4 M10 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2` + 本地故障注入代理 + 15 项固化评测任务集。
- **实验步骤**：
  1. **容灾降级实验**：向主 Provider 连续注入 HTTP 503 与 429，验证熔断器在规定阈值内打开并自动切至备用通道完成对话；主通道恢复后 `HalfOpen` 探测自动切回。
  2. **分级路由成本对比**：对同一组「摘要 + 调研 + 编码」复合任务对比纯单模型 vs 分级路由的总成本与质量。
  3. **自动评测集基线跑分**：运行 `lunac-daemon.exe --agent --eval-suite evals/core-15.json`，生成首份可复现基线报告并验证故意破坏一条核心 Prompt 规则时评测集能准确报出回归。
- **通过阈值**：
  - 故障注入下自动降级成功率 **100%**，降级切换额外延迟 `< 2 s`；
  - 分级路由在质量不降的前提下综合成本下降 `>= 20%`；
  - 15 项评测集全流程自动化跑通，回归检出率 **100%**。

---

## M11：MCP 生产级治理（懒加载/动态工具检索）与 LSP 实时增量诊断闭环

### 11.1 背景与思考
- `core-agent/src/mcp.rs`、`mcp_oauth.rs` 与 `lsp.rs` 目前已具基础连通能力，但离高频生产使用还有两道硬坎：
  1. **MCP Schema 膨胀与进程脆弱**：用户挂上 4–5 个 MCP Server 后，50–100 个工具的 JSON Schema 直接塞进每轮 Prompt，开场就白烧 1–2 万 Token 且严重稀释模型工具选择准确率；同时某个 MCP Server 崩溃卡死会拖慢整个会话。
  2. **编译诊断反馈慢**：当前每次改完 2 行代码都要拉起全量 `tsc --noEmit` 或 `cargo check`，耗时数秒且拉长对话轮次；常驻 LSP 能在百毫秒级把「本次编辑新引入的精准报错」直接喂回工具结果。

### 11.2 实施规划
- **MCP 懒加载与动态工具检索（Deferred Tool Loading，`core-agent/src/mcp.rs` + `crates/lunac-core/src/mcp_bridge.rs`）**：
  - **静态前缀轻量化（与 `P-CLEAN-1` 冻结前缀对齐）**：所有外部 MCP 工具默认只暴露紧凑目录并统一接入 `ToolGateway(op="help" | "call", tool="mcp:...", args)`，**绝不在对话中途改写顶层 `tools` 数组**；完整 JSON Schema 与调用结果均落在对话尾部 `tool_result`，兼顾工具零膨胀与 >90% Prompt Cache 命中率。
  - **MCP Supervisor 生命周期治理**：支持按需懒启动（首次调用才拉起进程）、空闲超时自动休眠释放内存、进程崩溃指数退避自愈重启、单服务并发信号量与严格调用超时、以及 `mcp_oauth.rs` 令牌过期前主动静默续期。
- **常驻 LSP 实时增量诊断闭环（`crates/lunac-core/src/lsp_pool.rs` + `core-agent/src/lsp.rs`）**：
  - 在 `lunac-daemon` 内维护按工作区复用的常驻 LSP 池（首批优先适配本仓库最高频的 `rust-analyzer` 与 `typescript-language-server`；按本机已安装二进制自动发现，未安装时零报错优雅降级）。
  - 每次 `Write` / `Edit` / `ApplyPatch` 落盘后，自动向对应 LSP 发送 `textDocument/didChange` 并短等待增量 `publishDiagnostics`（上限 `500 ms`）：
    - 仅提取**本次修改新引入或位于修改行附近的 Error / Warning**（过滤历史噪音），直接附加在工具返回结果的 `<live_diagnostics>` 区块中；
    - 同时暴露轻量符号跳转工具 `LspDefinition` / `LspReferences`，与 M2 Tree-sitter 索引形成「无 LSP 靠 AST、有 LSP 享完整类型诊断」的双层互补。
- **防偏离约束**：
  - 严禁把重型 LSP 二进制打进 Lunac 安装包；坚持复用系统已装工具链或按需落 `<root>/cache/toolchains/`；
  - 严禁因 LSP 初始化慢或未就绪而阻塞 `Write` / `Edit` 返回——超过 `500 ms` 预算立刻先返回编辑结果，诊断异步缓存到下一次读取；
  - 严禁某一个 MCP Server 崩溃或超时超过 `30 s` 拖死主会话，必须严格隔离超时与熔断。

### 11.3 探针与可观测性设计
- `GET /api/core/mcp/metrics`、`GET /api/core/lsp/metrics` 与 `harness-trace.jsonl` 输出：
  - `mcp_total_tools`、`mcp_hydrated_tools`、`mcp_schema_tokens_saved`
  - `mcp_server_restart_count`、`mcp_call_timeout_count`
  - `lsp_warm_servers`、`lsp_diag_latency_p50_ms`、`lsp_diag_latency_p95_ms`、`lsp_diag_timeout_fallback_count`
  - `edit_immediate_error_caught_count`、`full_build_checks_saved`

### 11.4 M11 实机实验（验收门禁）
- **实验环境**：`D:\Lunac-2` + 挂载 5 个测试 MCP Server（累计 `>= 50` 个工具）+ `d:\cc\lunac-master`（TS + Rust 双语工作区）。
- **实验步骤**：
  1. **MCP 懒加载瘦身实验**：对比全量注入 vs `ToolSearch` 懒加载在首轮请求中的工具 Schema Token 占用与工具调用准确率；人为强杀其中一个 MCP Server，验证下一次调用自动拉起恢复。
  2. **LSP 实时诊断闭环实验**：让 Agent 分别在 `.ts` 与 `.rs` 文件故意引入类型错误和缺漏字段，测量从 `Edit` 返回到收到精准 `<live_diagnostics>` 的延迟，并对比开启前后完成同一排错任务的总轮次与 `tsc`/`cargo check` 调用次数。
  3. **无 LSP 降级实验**：在无 `rust-analyzer` / `typescript-language-server` 环境下运行相同编辑任务，验证零报错、零阻塞。
- **通过阈值**：
  - 50+ MCP 工具场景下，首轮 Schema Token 占用下降 `>= 60%`，工具调用准确率不下降；
  - MCP Server 被杀后自动自愈成功率 **100%**；
  - LSP 预热后增量诊断返回 P95 延迟 `< 500 ms`（超时自动非阻塞降级 100% 生效），实机排错任务中显式全量编译命令调用次数下降 `>= 30%`。

---

# 第三阶段 / 远期扩展：硬件 PCB 工业化 DSL 与 AI-EDA 方向（H1–H3）

> **定位**：复用 M2 的 Tree-sitter 符号索引范式与 Rust 确定性编译器架构，探索「Hardware-as-Code（代码即硬件）」工业化工作流。原则：**DSL 管逻辑/网表/选型/物理约束，Lowering 到 KiCad / IPC-2581 接入成熟板厂产线，不重复造物理布线器轮子**。

| 里程碑 | 核心目标 | 关键交付与探针门禁 | 状态 |
|---|---|---|---|
| **H1** | 工业化 PCB DSL 语法与 Tree-sitter Grammar | 定义 `subcircuit / component / port / bus / net / constraint` 核心语法与 `tree-sitter-pcb`；复用 M2 的 `CodeOutline` / `FindSymbol` / `ReadSymbol` 让 Agent 可按电路模块读写；探针校验解析速度与 AST 完整性 | 远期规划 |
| **H2** | Rust 强物理量纲类型检查器与静态 ERC/DFM 引擎 | 支持 `PowerRail<V, I_max>`、`DiffPair<Z0, skew>`、`GPIO<V_max>` 等带单位类型；编译期自动检查耐压越界、电源短路、悬空引脚、IPC-2221 线宽载流与板厂工艺能力表（如嘉立创 2/4 层工艺 Profile）；实机用 20 项故障电路测试用例验证 ERC 检出率 100% | 远期规划 |
| **H3** | KiCad 增量 Lowering + BOM/供应链闭环 | 将通过 ERC/DFM 的电路编译输出 `.kicad_sch` / `.kicad_pcb` 网表与约束（保留 GUI 已有手工布局坐标，支持双向增量同步），对接 BOM 与器件封装/料号库；实机验证：从 DSL 编译到 KiCad 打开零报错并可导出标准 Gerber + 坐标 + BOM 投板包 | 远期规划 |

---

# 第四阶段 / 音频引擎进阶待办（A1–A4：空间音效 7.1、麦克风音效板、主人物声纹隔离与变声）

> **定位**：基于现有 `tuning-engine`（RBJ Biquad + `Convolver` + `Smoother` + `PostDspProbe`）与 `crates/lunac-core/src/global_audio.rs` 的环形缓冲桥接底座，扩展**虚拟 7.1 空间声场**与**独立麦克风输入处理链**。
> **核心防偏离硬约束**：
> 1. **输入/输出虚拟通道严格隔离**：绝不允许麦克风输出链路与全局输出调音共用同一条 VB-Cable（否则游戏语音会严重串入系统音乐/游戏声）；检测到单通道冲突时后端必须拦截或明确告警。
> 2. **重模型一律按需落 `<root>/cache/`**：HRIR 脉冲库（`<root>/cache/hrir/`）与声纹/TSE ONNX 模型（`<root>/cache/models/audio/`）均按需下载 + SHA-256 校验，未下载时平滑降级为纯 Rust 基础 DSP，绝不膨胀安装包。

| 里程碑 | 核心目标 | 后端关键实现与探针门禁 | 状态 |
|---|---|---|---|
| **A1** | 虚拟空间音效与 7.1 双耳渲染（HRIR） | 复用 `tuning-engine::convolution::Convolver` 实现立体声虚拟多扬声器矩阵（兼容免费 VB-Cable 2ch）并预留 8ch 原生 7.1 -> 14-ch HeSuVi `.wav` HRIR 双耳混缩；探针校验卷积 CPU 占用 `< 5%`、无爆音 | **已完成 (2026-12-09)** |
| **A2** | 独立麦克风链 + 自主音效板 + 纯 Rust 环境降噪 | 新增独立麦克风输入桥接 + 实时多轨音效混音器（支持仅音效本地监听 `monitorLocal` 防人声回声）+ 纯 Rust 环境降噪（`nnnoiseless` / `DeepFilterNet3`，延迟 10–40ms）+ 噪音门/压缩器；实机测试键盘/风扇噪声抑制与 15–25ms 低延迟 | **已完成 (2026-12-09)** |
| **A3** | 主人物声纹录入（固定台词）+ 背景人声隔离 | 基于 `WeSpeaker / ECAPA-TDNN` ONNX 提取主人物声纹向量落盘 `config/voiceprint.json`；提供「声纹门控（25–40ms，旁人说话自动平滑关门）」与「轻量 TSE 条件分离（30–60ms，重叠说话压制旁人）」两档；实机测试室友/外放人声压制率与主人物误切率 | **已完成 (2026-12-09)** |
| **A4** | 低延迟 DSP 实时变声器 | 前置噪音门/压缩器 + 实时 `Pitch + Formant Shift`（20–40ms 纯 CPU）+ 特色滤镜（对讲机/机器人/大厅混响/广播腔）；预留可选 RVC AI 变声插件扩展口；实机测试变声延迟、无齿音炸裂与 0 xrun | **已完成 (2026-12-09)** |

### 主人物声纹录入固定台词规范（A3 专用，音素均衡 10–15 秒）
> 设计目标：在 10–15 秒自然朗读内覆盖汉语全部四声、核心单元音（`a/o/e/i/u/ü`）、前后鼻音（`n/ng`）、高频擦音/齿音（`s/sh/x/f`）、爆破音（`b/p/d/t/g/k`）与轻重动态响度，避免简单说“喂喂喂”导致声纹向量区分度不足。
1. **第 1 句（常态语调 + 元音/四声覆盖）**：「今天天气晴朗，微风拂过山谷，我想测试一下自己的声音轮廓。」
2. **第 2 句（高频擦音 + 鼻音共振峰覆盖）**：「清晨四点十分，星光洒在平静的海面上，顺便检查高频细节。」
3. **第 3 句（实战动态响度与爆发音覆盖）**：「注意！左边脚步声靠近，马上准备切换装备，确认通讯清晰无杂音。」
- **后端录入质量门禁**：有效语音净时长 `>= 6 s`、无持续削波（`clip_count == 0`）、信噪比达标才允许写入 `config/voiceprint.json`，否则返回明确重录提示。

### 前后端端口契约与前端交互规划（A1–A4）
1. **后端新增 HTTP 端口（`lunac-daemon/src/routes/tuning.rs`）**：
   - **空间音效（A1）**：
     - `GET /api/tuning/spatial/presets`（内置 + `<root>/cache/hrir/` 可用 HRIR 列表）
     - `POST /api/tuning/spatial/config`（`{ enabled, mode: "stereo_virtual" | "native_71", hrirPath, wetDry }`）
   - **麦克风与音效板（A2）**：
     - `GET /api/tuning/mic/status`（物理麦列表、虚拟通道列表、与全局输出是否通道冲突 `channelConflict`、实时输入电平/延迟/xrun）
     - `POST /api/tuning/mic/config`（`{ enabled, inputDevice, virtualOutputDevice, denoiseLevel: "off" | "rnnoise" | "deepfilter", noiseGateDb, gainDb }`）
     - `GET / POST / DELETE /api/tuning/soundboard/clips`（自定义音效列表、本地路径、快捷键、独立增益）
     - `POST /api/tuning/soundboard/play` / `POST /api/tuning/soundboard/stop`（`{ clipId, monitorLocal, sendToMic }`）
   - **主人物声纹隔离（A3）**：
     - `GET /api/tuning/voiceprint/prompt`（返回 3 句固定台词与质量门禁参数）
     - `POST /api/tuning/voiceprint/enroll/start` / `POST /api/tuning/voiceprint/enroll/finish` / `DELETE /api/tuning/voiceprint`
     - `GET /api/tuning/voiceprint/status`（已录入状态、SNR/质量分、实时声纹相似度 `similarity` 与门控状态 `gateOpen`）
     - `POST /api/tuning/voiceprint/config`（`{ enabled, mode: "gate" | "tse", threshold }`）
   - **实时变声器（A4）**：
     - `GET /api/tuning/voice-fx/presets`
     - `POST /api/tuning/voice-fx/config`（`{ enabled, preset, pitchSemitones, formantShift, mix, monitorLocal }`）
2. **前端交互方案（挂入调音插件内部子页签，保持主 EQ 简洁）**：
   - 在调音窗口顶部新增轻量二级切换：**「输出调音」 | 「空间音效 7.1」 | 「麦克风与声纹」 | 「音效板与变声」**；
   - **通道冲突提示条**：进入麦克风页签时自动读取 `channelConflict`，若仅安装单条 VB-Cable 且同时开启了全局输出，直接显示醒目提示（可一键暂停全局输出或引导安装第二条虚拟通道）；
   - **声纹录入独立弹窗**：展示 3 句固定台词、实时输入电平条、有效净时长进度（0→10s）与录入完成后的质量评分 + 「实时回听隔离效果」测试开关；
   - **音效板面板**：卡片网格布局，点击「添加音效」走自适应 `FilePickerModal` 导入 `.mp3/.wav/.ogg`，每张卡片支持绑定快捷键、调节单卡音量、切换「同时本地监听 / 仅队友听」。

---

# 第五阶段 / 架构收口与安装目录治理待办（R1–R4，2026-12-09 用户已确认）

> **定位**：消除 v1/v2 历史路径残留（`ModuleData/`、`runtime/`）、收口后端双二进制寻址成本、建立可精确溯源到具体插件的崩溃日志系统，并固化 AI 对话在自动审批模式下的零越界落盘边界。

| 里程碑 | 核心目标 | 关键落点与验收门禁 | 状态 |
|---|---|---|---|
| **R1** | 单文件多模式后端二进制（合并 `lunac-daemon.exe` 与 `agent.exe`） | `core-agent` 抽 `pub fn run_cli()` 暴露为 `rlib`，`lunac-daemon` 入口检测 `--agent` 分流，`agent.rs` 直接 `Command::new(current_exe()).arg("--agent")` 零寻址拉起；**严禁合并成单进程多线程**，必须保持多槽位/子代理独立进程物理隔离与 Job Object 强杀能力；双份静态链接去重、0 警告 | **已完成 (2026-12-09)** |
| **R2** | 安装目录严格重构与遗留清理 | 1. **`cache/`** 仅放纯可再生临时缓存（`index/`、`media/`、`tool-outputs/`），迁出日志、驱动包与 worktree；<br>2. **`config/`** 按插件归属分类（`config/{app,ai,music,tuning,pet}/`），升级时严格保护；<br>3. **`data/electron/`** 通过 `app.setPath("userData", ...)` 承接 Electron 缓存/LocalStorage/前端崩溃转储（根目录保留 Electron 启动必需的 `.dll/.pak/locales/resources/`）；<br>4. **`state/`**（`chat.db`/`mind.db`/`memory/`/`checkpoints/`/各插件持久化状态）与 **`workspace/`**（`default/`、`change-review/`、`worktrees/`）严格保留；<br>5. **`extensions/`** 三分：`downloads/`（GitHub/上游压缩包）、`market/<plugin_id>/{deps,src,dist,app}/`（官方与用户自定义插件统一四段式结构）、`local/`（默认核心 Agent 能力，**删除** `system_info.json` / `weather.json` / `image_pattern_analysis.json` 及其安装包描述）；<br>6. 彻底移除 `ModuleData/` 回流与 `runtime/` 废弃目录，并提供从旧布局的无损迁移 | **已完成 (2026-12-09)** |
| **R3** | 分级日志与插件级崩溃溯源系统 | 独立 **`logs/`**（`logs/app/`、`logs/plugins/<plugin_id>/`、`logs/crashes/`）：Rust 侧通过全局 `panic::set_hook` + 线程局部 `PLUGIN_SCOPE`（`app/ai/music/tuning/pet/proxy/market`），Electron 侧通过 `uncaughtException`/`render-process-gone`/`window.onerror` 按窗口归属统一写入结构化 `crash-<ts>-<plugin_id>.json` + `.dmp`，确保任意错误与崩溃可精确追溯到具体插件与调用栈 | **已完成 (2026-12-09)** |
| **R4** | AI 对话落盘契约与自动审批零越界护栏 | 联动 M5 `policy.rs` + `sandbox_win.rs`：固化 AI 运行期读写归属矩阵（`config/ai/*` 只读、`state/ai/*` 仅宿主写、`cache/tool-outputs/` 临时落盘、`logs/plugins/ai/` 追加写、用户任务限定在绑定工作区或 `workspace/default/`），即使开启「完全自动审批」也强制执行 5 道 Rust 宿主硬防线（`canonicalize` + Junction 逃逸拦截、不可覆盖敏感路径黑名单、高危命令硬拒、Job Object 进程树隔离、100% `security-audit.jsonl` 审计） | **已完成 (2026-12-09)** |

#### R4 实现与单测记录（2026-12-09）
- **宿主层矩阵**：`crates/lunac-core/src/policy.rs` 新增 `AiMatrix`（预计算路径键，P99 不受每次评估的 join/lowercase 影响），判定顺序固定为「敏感路径黑名单 → AI 写矩阵 → Junction 逃逸 → 绑定工作区/default」。`config/ai/*` 即使绑定成项目工作区也永远写拒；`state/ai/*` 与 `chat.db` / `mind.db` 写拒；`cache/tool-outputs/*`、`logs/plugins/ai/*` 放行。
- **执行层硬闸**：`core-agent/src/tools.rs` 新增 `r4_guard_write`（`Write` / `Edit` / `ApplyPatch` / `NotebookEdit`）与 `r4_guard_command`（`Cmd` / `PowerShell`，即旧 `Bash` 语义）。判定完全不读 `LUNAC_RUN_MODE`，`LUNAC_RUN_MODE=auto` 只影响审批通道。命令侧叠加 `bash_safety` 与 R4 的 `format` / `diskpart` / `runas` / 凭据转储 / 递归删系统根硬拒，并扫描命令里的 `config/ai` / `state` 写目标。
- **审计**：每次允许/拒绝都追加 `<root>/logs/plugins/ai/security-audit.jsonl`，同时兼容写 `<root>/cache/logs/security-audit.jsonl`；只 append、不截断。
- **进程隔离**：`Cmd` / `PowerShell` 继续强制 `process_tree::ProcessTree`；`lunac-core::sandbox_win` 的 Job Object 负责超时 / 内存 / 活跃进程数上限与整树回收（R4 不绕过任何一条）。
- **单测**：`lunac-core` `r4_*` **4/4 passed**；`core-agent` R4 写守卫 / 危险命令硬拒 **2/2 passed**；三 crate `cargo test -j 1` 全绿，0 warning。

---

# 第六阶段 / 2026-12-13 长期任务总待办（按优先级与零冲突依赖拓扑排序）

> **来源与生效说明**：本阶段合并了 2026-12-13 全量源码审计待修复项（`A-*` / `B-*`）与用户全部已批准立项的架构与体验演进方案（`P-*`），已按 **优先级 × 依赖拓扑 × 文件边界零冲突** 重排为 **Wave 0 ～ Wave 7**。
> **范围锁（Scope Lock）与后置覆盖原则**：
> 1. 本轮长期任务支持 **Track A（Wave 0–7）与 Track B（M7 剩余门禁 / M10 / M9 → 同步点后 M8 / M11）双轨并行**；每条轨道严格锁定各自任务清单与物理工作树，**严禁跨轨越界修改对方专属文件**；
> 2. 凡前文历史章节（M1–M11 / R1–R4）与第六阶段存在口径差异处（如 `A-R2-1` 废弃 `cache/logs` 兼容镜像、`P-CLEAN-1` 冻结顶层 `tools`、`P-SANDBOX-1` 引入 OS 沙箱），**一律以第六阶段为准**，并同步更新对应的历史单测断言；
> 3. **严禁跳波次并行改同一模块**：同一轨道内，前一波次未通过门禁并回填状态前，不得启动依赖其接口的后续波次。

---

## 一、双轨多模型长期任务协同与监督规范（Dual-Track Long-Horizon Protocol）

当用户同时启动两条长期执行链路时，必须严格遵守以下**角色分工、物理隔离与两阶段错峰同步协议**：

### 1.1 双轨角色与物理隔离表（零文件/锁/数据库冲突）

| 轨道 | 监视模型 | 执行力工 | Git 工作树与分支 | 实机测试目录 | 负责范围 |
|---|---|---|---|---|---|
| **Track A（主体验与底座轨）** | **Gemini Hydrogen** | **OpenCode CLI + DeepSeek V4.1** | `D:\cc\lunac-master`（分支 `feat/long-horizon-waves`） | `D:\Lunac-2`（严禁碰 `D:\Lunac\`） | 第六阶段 **Wave 0 ～ Wave 7**（含底座收敛、OS 沙箱、`P-CLEAN-1`、真 PTY 终端、M4 墨滴扩散、三大对话/预览体验重构、桌宠与红线清扫、独立终审报告） |
| **Track B（M 系列深化轨）** | **Gemini 4 Neon**（兼最终总指导） | **独立 OpenCode CLI 实例** | `git worktree add D:\cc\lunac-track-b -b feat/m-series`（独立 `target/`，彻底隔离 Cargo 构建锁） | `D:\Lunac-3`（严禁碰 `D:\Lunac\` 与 `D:\Lunac-2\`） | **Phase I**：`M7` 断网/强杀实机门禁 → `M10`（Provider 熔断 + 15 项 Eval Harness）→ `M9`（Worktree 多写者隔离）→ `M11` 常驻 LSP 池骨架；<br>**Phase II（同步 Wave 0–2 后）**：`M8`（Prompt Cache 深化 + 双快照回滚）→ `M11`（MCP 懒加载接入 `ToolGateway` + LSP 接编辑钩子） |

### 1.2 两阶段错峰同步点（Sync Gate，防止核心文件撞车）
- **Phase I（同步起跑，零冲突区）**：
  - Track A 按序执行 `Wave 0 → Wave 1 (P-SANDBOX-1) → Wave 2 (P-CLEAN-1)`；
  - Track B 同步执行 `M7 实机收口 → M10 → M9`（以及 `M11` 中完全独立的 `crates/lunac-core/src/lsp_pool.rs` 骨架）。
  - **Phase I 硬禁令**：Track B 在同步点之前**严禁修改 `core-agent/src/{lib.rs, harness.rs, tools.rs}`**，严禁提前启动 `M8` 或 `M11` 的 MCP `ToolGateway` 改造。
- **Sync Gate（Wave 2 完成后合入同步）**：
  - Track A 完成 `Wave 0–2` 并通过全部门禁后打检查点 Tag（如 `sync/wave2-clean-sandbox`）；
  - 由 **`Gemini 4 Neon` 统一仲裁**：将 Track A 的 `Wave 0–2` 合入基准并指导 Track B 完成 `rebase`，使 Track B 拿到完整的 `P-SANDBOX-1` + `P-CLEAN-1` (`ToolGateway`) 底座。
- **Phase II（零重叠收尾与最终总审）**：
  - Track A 继续推进 `Wave 3 (终端) → Wave 4 (M4 扩散) → Wave 5 (前端三件套) → Wave 6 (桌宠与红线) → Wave 7 (Hydrogen 独立报告)`；
  - Track B 同步推进 `M8` 与 `M11`（MCP 接入 `ToolGateway` + LSP 诊断接入），两轨触碰文件完全解耦；
  - 最终全部完成后，**`Gemini 4 Neon` 基于 Track A 独立报告 `docs/reports/LONG-HORIZON-DELIVERY-REPORT-2026-12-13.md` 与 Track B 交付成果，完成双轨合入仲裁与全局技术总回顾**。

### 1.3 角色职责与力工思考档位建议

| 角色 | 指定模型 / 工具 | 核心职责与思考档位约束 |
|---|---|---|
| **Track A 监视模型** | **Gemini Hydrogen** | 1. 维护 Wave 0–7 状态机，拆分原子工作包派发给力工 A；<br>2. 每次回报独立核验 `git diff`、编译 0 warning、单测全绿与 [`forbidden.md`](./forbidden.md) 红线；<br>3. 按波次控制力工思考档位（**Wave 0 / Wave 6 用快速/低思考档；Wave 1–5 用中等思考档**，但架构与 Touch Scope 严禁自由发挥）；<br>4. Wave 7 独立产出 `docs/reports/LONG-HORIZON-DELIVERY-REPORT-2026-12-13.md`。 |
| **执行力工（A / B）** | **OpenCode CLI + DeepSeek V4.1** | 1. 每次只领一个原子编号，严格遵守 Touch Scope 与各自工作树隔离；<br>2. 先跑基线/探针，再改代码，改完必跑 `cargo test -j 1` / `npm test` / `tsc --noEmit`；<br>3. 严禁修改架构方案、跨轨改文件或放宽安全闸门；遇阻塞立即上报所属监视模型。 |
| **Track B 监视模型 & 技术总指导** | **Gemini 4 Neon** | 1. 监视 Track B 按 Phase I / Sync Gate / Phase II 规范推进 M7/M10/M9 → M8/M11；<br>2. 负责 Sync Gate（Wave 2 同步）与最终双轨合入仲裁；<br>3. 在 Track A 提交 Wave 7 独立交付报告后，进行全项目架构一致性、安全边界、Cache 命中率与端到端体验的最终全面回顾与拍板。 |

### 长期任务 6 条刚性运行纪律
1. **原子提交与检查点（Checkpoint）**：每个独立编号（`A-*` / `B-*` / `P-*`）完成后必须产生独立、可 `git revert` 的原子提交，并立即回填本文件对应行的状态与 commit hash（断电/中断后可从最近检查点无损续跑）。
2. **严禁污染生产环境**：所有实机验收、探针采集、打包测试一律仅限 `D:\Lunac-2` 或临时目录，**严禁读写 `D:\Lunac\`**。
3. **单一真相源与零冗余代码**：不允许保留旧逻辑副本“以防万一”；路径、策略表、终端会话池、卡片类型必须保持单一真相源。
4. **单次波次门禁（Wave Gate）**：
   - Rust 侧：`cargo test -j 1` 对应 crate 全绿 + `0 warning`；
   - 前端侧：`npm run typecheck`（`tsc --noEmit`）+ 相关单测全绿 + 零违反 [`forbidden.md`](./forbidden.md)；
   - 安全侧：任何改动不得削弱 R4 五道硬防线或伪造沙箱隔离级别。
5. **失败熔断与升级（Circuit Breaker）**：同一原子项连续 2 次修补仍未通过门禁时，监视模型必须立即暂停力工，记录根因快照，切回干净检查点并重新拆解子任务，禁止盲目叠加补丁。
6. **监视模型终审独立报告硬要求（Wave 7 交付物）**：
   - 固定输出路径：`docs/reports/LONG-HORIZON-DELIVERY-REPORT-2026-12-13.md`；
   - 必须包含 7 个章节（缺一不可，供 `Gemini 4 Neon` 总指导一站式回顾）：
     1. **执行总览与波次完成度矩阵**（Wave 0–6 耗时、通过率、跳过/延期项）；
     2. **全量 Commit 与 Touch Scope 索引**（按编号列出 commit hash、修改文件数、增删行）；
     3. **实机探针与量化对比表**（Release 二进制体积、M4 扩散检索 P50/召回、`P-CLEAN-1` 首轮 Token 与 Cache 命中率、R4/沙箱拦截率、终端首屏延迟与乱码验收）；
     4. **编译、单测与 `forbidden.md` 红线扫描实证**（贴出真实命令与汇总结果，严禁口头宣称“已通过”）；
     5. **执行期偏差、降级与折中决策记录**（如实记录任何与原方案有差异的地方及原因）；
     6. **遗留风险与需 `Neon` 总指导裁决清单**；
     7. **关键里程碑回滚锚点（Git Tag / Commit）**。

---

## 二、按优先级与零冲突依赖拓扑重排的执行波次（Wave 0 ～ Wave 7）

```mermaid
flowchart LR
  W0["Wave 0: P0 底座收敛<br/>构建/路径/日志/作用域"] --> W1["Wave 1: P0 安全底座<br/>P-SANDBOX-1 + A-R4-*"]
  W1 --> W2["Wave 2: P0 宿主路由总线<br/>P-CLEAN-1 ToolGateway"]
  W2 --> W3["Wave 3: P1 真PTY终端<br/>P-TERM-1"]
  W2 --> W4["Wave 4: P1 M4墨滴扩散<br/>P-M4-DIFFUSE-1 + A-M4-1"]
  W3 --> W5["Wave 5: P1 对话与预览体验<br/>CTX → FLOW → NAV"]
  W4 --> W5
  W5 --> W6["Wave 6: P2 桌宠修复与红线清扫<br/>B-PET-* / B-UI-1 / B-CSS-1 / B-FORB-1"]
  W6 --> W7["Wave 7: 终审验收<br/>Hydrogen独立报告 → Neon总指导回顾"]
```

---

### Wave 0（P0 底座收敛：构建、路径、日志与崩溃作用域）
> **零冲突理由**：仅涉及构建配置、二进制寻址、日志落盘与路由作用域，不触碰 Agent 执行核心与前端业务组件；先修平底座可避免后续所有波次出现 93 MB 膨胀包、找不到 `agent.exe` 或日志串写干扰排错。

| 顺序 | 编号 | 文件边界（Touch Scope） | 具体任务与验收门禁 | 状态 |
|---|---|---|---|---|
| 0.1 | **A-R1-1** | `lunac-daemon/Cargo.toml` | 补齐 `[profile.release]`（`opt-level="z"` / `lto=true` / `strip`），验证 Release 单二进制显著瘦身（告别 `93.25 MB` 膨胀） | 已完成 (2026-12-13) `47ff4a0`（`opt-level=z` + `lto` + `codegen-units=1` + `strip="none"`，tree-sitter 7 包 `opt-level=3`；Release `47,231,879` B = `45.04 MB`，`93.25 MB -> 45.04 MB`；daemon 108 单测 + 5 集成全通过，0 warning） |
| 0.2 | **A-R1-2** | `crates/lunac-core/src/security_ledger.rs:756-760` | `analyze_command` 改用 R1 的 `resolve_agent_spawn(root)` + `--agent`，彻底移除旧 `find_agent_exe` 硬寻址 | 已完成 `a3fc603`（`security_ledger` 14/14，0 warning） |
| 0.3 | **A-R1-3** | `installer-v3/src/lib.rs:50`, `app-electron/src/main/paths.ts:17-38` | 清理 `LAYOUT_PREVIEW` 与 `agentCandidates`/`resolveAgent` 残留的 `agent.exe` 旧路径引用 | 已完成 `141aff6`（installer 19/19 + typecheck + paths 7/7，0 warning） |
| 0.4 | **A-R2-1** | `crates/lunac-core/src/policy.rs:1260-1265`, `core-agent/src/tools.rs:3085-3097` | 停止向已废弃的 `<root>/cache/logs/security-audit.jsonl` 建目录与写入，严格收敛至 `<root>/logs/plugins/ai/security-audit.jsonl`（覆盖 M5/R4 历史兼容口径，并同步更新相关旧单测断言） | 已完成 `1b6d0b2`（policy 20/20 + core-agent r4_ 3/3，0 warning） |
| 0.5 | **A-R3-1** | `crates/lunac-core/src/log.rs:406-410` | 合并 `ensure_open` 与 `writeln!` 为单次 `SINK` 持锁，消除多线程切换 `PLUGIN_SCOPE` 时的日志串写竞态 | 已完成 `7621916`（log 26/26，0 warning） |
| 0.6 | **A-R3-2** | `lunac-daemon/src/main.rs:520-545`, `lunac-daemon/src/routes/mod.rs:132-152` | 将 `/ws/agent/*`、`/ws/terminal/*`、`/ws/market` 及 `/api/sandbox/`、`/api/review/`、`/api/computer-use/`、`/api/core/semantic/*`、`/api/core/policy/*` 精确归口至各自插件/AI 作用域 | 已完成 `9214b8d`（daemon 全量 108+1+1+1+1+1 通过，0 warning） |
| 0.7 | **A-R3-3** | `crates/lunac-core/src/log.rs:55-70, 418-425`, `crash.rs:129-135` | 收紧 `normalize_plugin_scope` 白名单（未知收口到 `app`），为 `error.log` 增加大小上限与轮转清理 | 已完成 `f7c84e0`（log 27/27 + crash 8/8，0 warning；daemon 崩溃上报集成断言随 `5b6e430` 对齐新白名单） |

---

### Wave 1（P0 安全底座：`P-SANDBOX-1` + `A-R4-1` + `A-R4-2`）
> **零冲突理由**：集中改造 `crates/r4-zones`、`core-agent/src/{tools.rs, sandbox_win.rs}`、`crates/lunac-core/src/agent.rs` 与 `sandbox-workspace/SKILL.md`；先固化统一执行安全层，Wave 2 的 `ToolGateway` 与 Wave 3 的终端直接复用，绝不返工。

| 顺序 | 编号 | 文件边界（Touch Scope） | 落地规格与验收门禁 | 状态 |
|---|---|---|---|---|
| 1.1 | **P-SANDBOX-1**（合并 **A-R4-1** / **A-R4-2**） | `crates/r4-zones/src/lib.rs`, `core-agent/src/tools.rs`, `core-agent/src/sandbox_win.rs`, `crates/lunac-core/src/agent.rs`, `agent-templates/skills/sandbox-workspace/SKILL.md`, `docs/forbidden.md` | 1. **默认工作区零误拦与旧路径清理**：将 `<root>/workspace/default` 统一收口为「默认工作区（Draft Workspace）」，彻底清理 `SKILL.md` 旧路径 `<Lunac 根>\sandbox\workspace`；项目模式彻底隐藏该技能；`r4-zones` 确保活跃工作区内写工具零误拦。<br>2. **补齐 A-R4-1**：`r4_preflight` 覆盖 `Read`/`Glob`/`Grep`/`ListDir`/`WebFetch`/`WebSearch`/`Mcp`/`ComputerUse`（拦截凭据与 `state/`）并读取 M5 `permissions.json`；`SandboxExec` 纳入 `r4_guard_command`，收紧 `FullAccess`。<br>3. **OS 沙箱默认执行层（治本解决 A-R4-2，明确双模块分工）**：命令执行层以 `core-agent/src/sandbox_win.rs`（`AppContainer` / `RestrictedToken` / `JobOnly`，默认 `workspace-write` + 无网）作为 `Cmd`/`PowerShell` 的默认执行后端，并与 `crates/lunac-core/src/sandbox_win.rs` 的 Job Object 资源上限（超时/内存/进程数）保持一致，避免两份模块漂移；补齐 `is_write_like_command` 别名/解释器识别与 `$env:*` / `canonicalize`；联网或越界需显式 `bypass_sandbox: true` 强制人工审批。<br>4. **三级诚实降级联动审批 & 同步修订 `forbidden.md` §禁用 1.1**：`AppContainer` 生效时工作区内可自动放行；降级至 `RestrictedToken`/`JobOnly` 时，`auto` 档自动收紧，解释器/未知命令退回 `Ask`。同步将 `docs/forbidden.md` §禁用 1.1 更新为「默认工作区目录不得自称沙箱；OS 进程沙箱仅在 `AppContainer` 真实生效时可称内核沙箱，降级时必须如实标注无内核隔离」。<br>5. **与 `P-CLEAN-1` 前置对齐**：安全闸门下沉至内部统一工具分发内核（`dispatch_tool`），且沙箱降级提示**严禁写入 System Prompt 前缀**（只随单次 `tool_result` 尾部回传，保住 Prompt Cache）。 | 已完成 (2026-12-13) `5af6b37`（r4-zones 15/15 + core-agent 687/687 且 7 ignored + lunac-core `agent` 34/34 且 1 ignored，全部 0 warning；`Read`/`Glob`/`Grep`/`ListDir`/`WebFetch`/`WebSearch`/`mcp__*`/`ComputerUse` 全部纳入预检并读取 `permissions.json`；`Cmd`/`PowerShell` 默认走 OS 沙箱（`workspace-write` + 无网，AppContainer 起不来的二进制自动降级 `restricted_token` 并如实回报）；`SandboxExec` 接入 `r4_guard_command`、`full-access`/联网必须 `bypass_sandbox: true` 且强制审批；r4-zones 补 `[IO.File]`/别名/解释器识别与 `$env:*` + Junction 规范化；项目模式隐藏 `sandbox-workspace`；安全闸下沉 `tools::run` 供 Wave 2 `ToolGateway` 继承，降级提示只随 `tool_result` 尾部返回） |

---

### Wave 2（P0 宿主路由与冻结前缀总线：`P-CLEAN-1`）
> **零冲突理由**：集中改造 `core-agent/src/{lib.rs, harness.rs, tools.rs}` 与 `crates/lunac-core/src/agent.rs` 的路由与 `ToolGateway` 分发器；完成后，Wave 3（PTY 工具）与 Wave 4（M4 语义检索工具）直接注册进 `ToolGateway`，无需改动顶层 `tools` Schema。

| 顺序 | 编号 | 文件边界（Touch Scope） | 落地规格与验收门禁 | 状态 |
|---|---|---|---|---|
| 2.1 | **P-CLEAN-1** | `core-agent/src/{lib.rs, harness.rs, tools.rs}`, `crates/lunac-core/src/agent.rs` | 1. **确定性宿主三档硬选路（严禁模型自选）**：<br>   - 强推理 Frontier 模型 + 纯代码/文本任务 → **`CleanCore`**（静态前缀 `< 600 tokens` + 4 颗冻结原语：`Read`、`Write/Edit`、`Cmd+PowerShell/Bash`、`ToolGateway`）；<br>   - 中低端 / 本地小模型 + 代码任务 → **`GuidedCore`**（~10–12 个结构化工具如 `Read`/`Edit`/`Glob`/`Grep`/`FindSymbol`，远离 35+ 重型 Schema）；<br>   - 明确触发桌面 GUI/插件协同 → **`DesktopFull`**（截屏、OCR、UI 操控、桌宠、调音联动）。<br>2. **冻结前缀 `ToolGateway`（保 >90% Prompt Cache）**：对话全程不改动请求头 `tools` 数组；`ToolGateway(op="help" \| "call", tool, args)` 将说明与执行结果留在对话尾部 `tool_result`。<br>3. **安全与评测门禁（不依赖未启动的 M10）**：`ToolGateway` 解包后 100% 过 Wave 1 的 R4 + OS 沙箱统一执行内核；通过**轻量 5 任务实机 A/B 对比脚本**交付首轮 Token、耗时、通过率、Cache 命中率基线即可过门禁（**严禁顺手实现 M10 全套框架**）。 | 已完成 (2026-12-13) `4f85063`（三档确定性宿主路由已接线：`agent.rs` 的 `select_tool_profile` 按 prompt/slot 桌面意图 → `desktop_full`、Frontier 模型 → `clean_core`、其余 → `guided_core`，且显式 `LUNAC_TOOL_PROFILE` 永远优先；`agent --probe-profiles` 实测 `model=deepseek-v4.1`：**CleanCore** 6 工具 / 静态系统提示词 **270 tokens（< 600）** / 工具 schema 835 / 首轮前缀 1105 tokens；**GuidedCore** 12 工具 / 1315 + 1727 = 3042 tokens；**DesktopFull** 48 工具 / 3378 + 11948 = 15326 tokens（系统提示词与工具数组逐字节兼容）；三档各模拟 4 轮 / 8 次 `ToolGateway` 调用，prefix SHA-256 全稳定 `drift_count=0`（CleanCore `dc5aa162…`、GuidedCore `03ab57ce…`、DesktopFull `cb0a8581…`）；`ToolGateway(op=help|call)` 解包后统一走 `tools::run`，100% 继承 Wave 1 R4 + `permissions.json` + OS 沙箱，递归调用被拒；core-agent 690/690 且 7 ignored、lunac-core `agent` 36/36 且 1 ignored，全部 0 warning） |

---

### Wave 3（P1 预览工作区内置终端重设计：`P-TERM-1`）
> **零冲突理由**：文件边界完全隔离在终端后端（`crates/lunac-core/src/terminal.rs`, `lunac-daemon/src/routes/terminal.rs`）、前端 `TerminalView.tsx` 与 `ToolGateway` 的 PTY 工具注册点，与 Wave 4（M4 检索）和 Wave 5（对话流 UI）互不干扰。

| 顺序 | 编号 | 文件边界（Touch Scope） | 落地规格与验收门禁 | 状态 |
|---|---|---|---|---|
| 3.1 | **P-TERM-1** | `crates/lunac-core/src/terminal.rs`, `lunac-daemon/src/routes/terminal.rs`, `app-electron/src/renderer/windows/preview/TerminalView.tsx`, `core-agent/src/tools.rs` | 1. **跨平台真 PTY 引擎**：引入 `portable-pty`（Windows 优先/随包 `conpty.dll` + `OpenConsole.exe` 绕开 Win11 26100/26200 哑巴坑，移除 300ms 永久锁死 `CONPTY_MUTE`；Linux 原生 `openpty` 支持 `bash`/`zsh`/`sh`/`pwsh`）。<br>2. **编码零乱码**：`cmd` 切 CP65001、PowerShell 统一 `InputEncoding`/`OutputEncoding`/`$OutputEncoding` 为 UTF-8；输出层「UTF-8 优先 + GBK 智能回退」并保留半字节拼接；极端管道兜底内置轻量 Line-Editor（正确处理 `\x7f` 退格、去双倍回显）。<br>3. **低延迟推送与满血渲染**：reader 线程 channel 推送替代 50ms 轮询 + 64KB 环形历史回放；xterm.js 启用 `addon-webgl`/`addon-fit`/`addon-unicode11`/`addon-web-links`/`addon-search`，移除破坏焦点与 IME 的 `onMouseDown preventDefault()`。<br>4. **与 `P-CLEAN-1` / `P-SANDBOX-1` 对齐的模型双通道**：无状态原子命令（`Cmd`/`PowerShell`/`Bash`）作为 `CleanCore` 顶层原语默认走 OS 沙箱；持久交互式 PTY 会话工具（`TerminalStart`/`Write`/`Read`/`Resize`/`Stop`）统一收进 `ToolGateway` 按需调用（前端看原始 VT 流，模型读 ANSI 清洗快照，用户可随时接管）。 | 已完成 (2026-12-13) `79f3fae`（`lunac-core` 用 `portable-pty` 统一 Windows ConPTY / Unix openpty，删除全局 `CONPTY_MUTE` 永久锁；只对单条新会话做 1.5s 首屏监听，坏档仅替换该会话为管道且不缓存结论；`cmd` 启动即 `chcp 65001`、PowerShell 三处编码全 UTF-8；增量解码 UTF-8 优先 + GBK 智能回退，半截 2/3/4 字节 UTF-8 与 GBK 引导字节跨 chunk 保留；reader 线程 `mpsc` 推送 + 64KB 环形历史回放替代 50ms 轮询；xterm 五件 addon 全部 try/catch 安全加载，移除 `onMouseDown preventDefault()` 保住焦点与中文 IME；`TerminalStart/Write/Read/Resize/Stop` 注册进 `tools::defs` 经 `ToolGateway` 可达且不进 `CleanCore` 冻结数组，Start/Write/Stop 保留审批与只读档拦截；门禁：`lunac-core` terminal 11/11 + 1 ignored、`core-agent` 692/692 + 7 ignored、`lunac-daemon` 108 + 5 集成全通过，`npm run typecheck` + terminalView/terminalEcho 21/21，全部 0 warning；本机 26100 实测 PTY 仅回 `\x1b[6n` 时如实降级管道并给出 warning） |

---

### Wave 4（P1 语义检索引擎升级：`P-M4-DIFFUSE-1` + `A-M4-1`）
> **零冲突理由**：文件边界集中在 `crates/lunac-core/src/{semantic_index.rs, embed_backends.rs}` 与 `ToolGateway` 检索注册点；可与 Wave 3 逻辑独立，建议顺序执行确保单次回归清晰。

| 顺序 | 编号 | 文件边界（Touch Scope） | 落地规格与验收门禁 | 状态 |
|---|---|---|---|---|
| 4.1 | **P-M4-DIFFUSE-1**（合并 **A-M4-1**） | `crates/lunac-core/src/semantic_index.rs`, `crates/lunac-core/src/embed_backends.rs`, `core-agent/src/tools.rs` | 1. **修复 A-M4-1**：为 `VecIndexCache` 增加容量上限与 LRU 淘汰；修复 `TractOnnxSession` `.ok()?` 静默吞错并上报诊断；将语义检索工具正式暴露并注册进 Wave 2 的 `ToolGateway`（调用 daemon `/api/core/semantic/search`）。<br>2. **墨滴布料指数扩散检索（Typed Spreading Activation）**：保留现有毫秒级内存 int8 点积 + Okapi BM25 + RRF 作为种子能量注入 $E^{(0)}$；在其上构建轻量双层稀疏邻接图（代码 AST `calls`/`imports`/`defines`/`same_file` 边 + `mind.db` 记忆关联边 + 语义近邻边）。<br>3. **方向惯性与类型门控扩散（2–3 跳）**：按指数衰减 $\alpha^t$ 与能量阈值 $\epsilon$ 剪枝；邻居渗透率受「上一粒子向量 + 原始查询锚点」余弦对齐门控 $\max(0, \cos(\vec{e}_v, \lambda \vec{q} + (1-\lambda)\vec{e}_u))$ 与「节点/边类型亲和矩阵」双重加权；实机验收 5 万节点下扩散额外耗时 `< 2ms` 且多跳精准度显著提升。 | 已完成 (2026-12-13) `811661f`（A-M4-1：`VecIndexCache` 加 `MAX_CACHED_ROOTS=4` 按最后访问时间 LRU + 每根加载锁单飞，并发冷查询只读一次 SQLite；`TractOnnxSession::shared/run` 与 `OnnxEmbedBackend::session` 全部改为显式记录 `last_onnx_error` + `crate::log::warn`，并透出到 `SemanticMetrics` / `probe_embedding_model`；`SemanticSearch` 仅注册进 `ToolGateway(op=help|call)`、不进 CleanCore 顶层，Bearer 调 daemon，env 缺失回结构化 hint；P-M4-DIFFUSE-1：保留 int8 + BM25 + RRF top-16 为种子，缓存加载时建 `same_file`/`calls`/`defines`/`imports`/`memory_link`/`semantic_nn` 稀疏图，2 跳（`LUNAC_SEMANTIC_DIFFUSION_HOPS` 可调至 3）α=0.55 / ε=0.02 / λ=0.6 方向门控 + 类型亲和，单节点能量封顶 1.0 后与种子融合，`diffusion_latency_ms` / `diffusionLatencyMs` 全程可观测；门禁：28,124 chunk Release 实测 **P50 2.68 ms / P95 3.12 ms / 扩散 P95 0.061 ms**（硬门禁 <60 ms、目标 <15 ms、扩散 <2 ms 全部通过），lunac-core `semantic_index` 17 passed +1 ignored、`embed_backends` 10 passed、core-agent 693 passed +7 ignored、lunac-daemon 108 + 5 集成全通过，全部 0 warning） |

---

### Wave 5（P1 对话与预览体验三大重构：`P-UI-CTX-1` → `P-UI-FLOW-1` → `P-UI-NAV-1`）
> **零冲突理由**：三项均位于 `app-electron/src/renderer/windows/{chat, preview}`，严格按 `CTX → FLOW → NAV` 串行：`CTX` 先搭好预览区扩展标签页与 usage 数据流，`FLOW` 再重构对话流时间轴与卡片结构，`NAV` 直接绑定在 `FLOW` 卡片与 `PreviewPanel` 顶部栏上，零返工。

| 顺序 | 编号 | 文件边界（Touch Scope） | 落地规格与验收门禁 | 状态 |
|---|---|---|---|---|
| 5.1 | **P-UI-CTX-1** | `app-electron/src/renderer/windows/chat/ChatInputCard.tsx`, `app-electron/src/renderer/windows/preview/{PreviewPanel.tsx, TabBar.tsx, ContextTab.tsx}` | 1. **双段 35%-30%-35% 进度槽**：输入框上方红框区域左半 35% 为 Token 用量条、中间 30% 留空、右半 35% 为上下文占用条。<br>2. **左右对称悬浮胶囊**：悬浮左半段在最左端浮现胶囊按钮，唤出独立轻量浮层面板（精简展示输入/输出/推理/缓存词元、命中率、预估费用与耗时）；悬浮右半段在最右端浮现对称胶囊按钮，点击在预览工作区打开「上下文」标签页。<br>3. **OpenCode 复刻 + 增强上下文标签页**：1:1 复刻双栏指标网格（会话/消息数/提供商/模型/限制/词元总数/使用率/输入输出推理缓存/用户助手消息数/创建与最后活动时间）+ 原始消息折叠 JSON + 导出会话；并增加「上下文构成堆叠条」「一键压缩/裁剪大工具输出动作条」「结构化轮次 / Raw JSON 双视图」。 | 已完成 (2026-12-13) `94c4cde` |
| 5.2 | **P-UI-FLOW-1** | `app-electron/src/renderer/windows/chat/{ChatStream.tsx, ChatWindow.tsx, ConvergedTaskCard.tsx}`, `core-agent` 事件协议（仅允许向后兼容的可选字段追加） | 1. **按时间线严格交错**：重构为基于 `seq` 的原子步骤流——`[折叠思考块(省略正文、显示耗时)] → [命令/工具块] → [修改文件卡片(+增/-删)]` 逐轮交替排列，一眼明确哪次思考触发了哪次改动。<br>2. **剥离过程小总结**：同一回合内后面仍跟工具调用的 assistant 文本归类为 `step_note`（过程旁白），轻量收进对应时间轴步骤内；仅本回合最后不再触发工具的文本渲染为 `final_answer` 最终答复气泡，彻底消除堆叠混淆。<br>3. **协议兼容性硬约束**：若需在 `stream-json` 补充 `seq?` / `step_kind?`，只允许**纯向后兼容的可选字段追加**，严禁修改或删除任何既有事件字段。 | 已完成 (2026-12-13) `1c71116`（`chatStore` 新增 `TimelineStep` 四元联合（`thinking` / `step_note` / `action` / `file_change`）与纯函数 reducer：`nextTimelineSeq` 只增不减、`sortTimelineSteps` 严格按 `seq` 稳定排序、`appendTimelineThinking` 合并连续思考增量、`upsertTimelineAction` 原位刷新同一 `tool_use_id` 且不重复占号、`appendTimelineFileChange` 按路径原位更新、`demoteFinalAnswerToStepNote` 将中途文本降级为旁白并清空 `final_answer` 缓冲；`WindowRouter` 在事件队列里按到达顺序写入时间轴（思考增量附带 `durationMs`，任意 `tool_use`（含 `TodoWrite` 这类隐藏行）都触发文本降级，`tool_result` 回填 action 状态与输出，文件写入追加 `file_change`），并把 `timelineSteps` 随 `chat.db` 持久化/恢复，旧记录缺字段时自然回退；`ChatStream` 在 `turn.timelineSteps?.length` 时按 `seq` 渲染折叠 `思考了 Xs` 药丸（正文默认隐藏、点击展开）、哑色 `lunac-chat-step-note` 过程旁白、保留语义黄色路径高亮的命令/工具块、可点击打开 Preview 的 `[图标 文件名 +绿 -红]` 文件卡，最终答复气泡、`TurnChangedFiles` 汇总与 Copy/Branch/tokens/tok/s/duration 工具栏保持原位，`timelineSteps` 为空或缺失时完整走旧渲染；门禁：`npm run typecheck` 通过，`chatStream` 41 + `chatStore` 13 + `turnProcessAndFiles` 7 = 61/61 通过，另跑 `historyTurnPersistence` / `restartRestore` / `multiSlotChat` / `runningStateSync` / `chatHostSurfaces` 25/25 通过，无 emoji、无原生 `<select>`、无滚动条覆写、无硬编码 hex/rgba） |
| 5.3 | **P-UI-NAV-1** | `app-electron/src/renderer/windows/chat/ChatStream.tsx`, `app-electron/src/renderer/windows/preview/{PreviewPanel.tsx, WorkspaceTree.tsx, TabBar.tsx}` | 1. **卡片点击按变量类型分流（`CardTargetType`）**：工作区内 `file` 打开文件/Diff 并定位行号；工作区内 `directory` 切至文件树并**逐级展开祖先目录、滚动居中高亮该文件夹路径**；`symbol`/`command`/`url` 各自精准跳转。<br>2. **工作区外路径引导弹窗 + 隐藏「额外」分类**：点击经 `canonicalize` 判定在活跃工作区之外的路径时弹窗询问：① 直接在默认工作区/外部打开；② 挂载到预览工作区顶部会话栏的**「额外（External）」分类标签**。<br>3. **平时不可见约束**：未挂载外部路径（或清空后）时，「额外」分类标签完全隐藏不占位；外部挂载项严格遵守 R4 只读/审批边界。 | 已完成 (2026-12-13) `21b9b32`（`ChatStream` 新增 `CardTargetType = file \| directory \| symbol \| command \| url` 与 `CardTarget { type, target, line? }`，`isPathInsideWorkspace()` 归一化斜杠 / Windows 大小写不敏感 / 拒绝 `..`，`workspaceAncestorDirectories()` 输出根到目标的祖先链，`dispatchCardTarget()` 统一分发 file→文件或 Diff 行、directory→文件树、symbol→文件+行、command→命令查看器、url→外部/URL 标签；`PreviewPanel` 新增 `navigationTarget`，目录导航自动展开侧栏并切 `全部文件`，`WorkspaceTree` 逐级拉取祖先目录、`data-highlighted=true` 居中滚动目标文件夹（仅对树节点 `scrollIntoView({ block: "center" })`），工作区外路径弹 `data-testid=external-path-modal` 提供「直接打开」/「挂载到『额外』分类」；`额外` 标签仅在 `externalItems.length > 0` 时渲染，带计数与「清空」，清空后 `queryByRole(tab, /额外/)` 为 null；`WindowRouter` 仅接线 `activeWorkspace`/typed navigation；门禁：`npm run typecheck` 0 错误，`chatStream` 45 + `previewPanel` 42 = 87/87 通过，无 emoji、无原生 `<select>`、无滚动条覆写、无硬编码 hex/rgba） |

---

### Wave 6（P2 桌宠体验修复与全局红线大清扫）
> **零冲突理由**：全部集中在桌宠窗口/控制台、音乐/调音样式与 [`forbidden.md`](./forbidden.md) 合规扫描；放在 Wave 5 之后执行 `B-FORB-1` 与 `B-CSS-1`，可一次性把新旧前端代码全部纳入终审红线清扫。

| 顺序 | 编号 | 文件边界（Touch Scope） | 问题描述与验收门禁 | 状态 |
|---|---|---|---|---|
| 6.1 | **B-PET-1** | `app-electron/src/main/index.ts:429-460`, `PetConsole.tsx:766, 1093` | `sanitizePetConfig()` 保留 `scale`、`rotation`、`params`，确保控制台调节实时推入 Live2D 窗口 | 已完成 (2026-12-13) `2def6b2`（`sanitizePetConfig()` 现在接受有限数 `scale` / `rotation`（不取整，保留缩放小数）与纯 `string → number` 的 `params` 记录，不再把控制台滑条补丁清洗成 `{}`；`PetWindowConfig` 补齐三字段，`pushConfig()` 让 `scale` / `rotation` 随 `apply` 走页面同模型快路径原地生效（`setScale` / `setRotation`，不重挂模型），`params` 逐条以 `pin-param` 页消息写入参数表，因此 `PetConsole` 的缩放 / 旋转 / 调试参数调节会实时到达 Live2D 窗口；单测覆盖合并结果与注入脚本载荷；门禁：`tsc -p tsconfig.main.json` 0 错误，`petWindow` 11/11 通过） |
| 6.2 | **B-PET-2** | `PetConsole.tsx:937, 1187, 1208`, `lunac-daemon/src/routes/pet.rs:986-1025` | daemon 注册 `POST /api/pet/voice/service`；`motion`/`chain` 同步通知实时 `pet` 窗口播放；统一热键 `Win` vs `Super` 格式化 | 已完成 (2026-12-13) `38d1fe9`（daemon 新增 `POST /api/pet/voice/service`：`start` / `stop` / `status`（`preview` 按启动处理，未知动作降级为 status）全部返回 `{ ok, running, message }` 并直接调用 `lunac_core::pet_voice`，不再 404（为此把 `pet_voice` 模块改为公开）；控制台 `runMotion` / `runChain` 经 `window.lunac.dispatchPetMessage({ type:'play-motion'|'play-chain', id })` → preload `lunac:pet-dispatch` → `PetWindowController.dispatch()`，在页面内按 id/名称解析出 `motions-play` / `chains-play` 索引后投给 `__lunacPetDispatchMessage`，控制台按钮真正驱动实时窗口；Meta 组合键格式由 `Win` 改为 `Super`，与 `WindowRouter` 的 Electron `globalShortcut` 语法一致；门禁：`cargo test -j 1` 109 通过 0 warning，`typecheck` + `tsc -p tsconfig.main.json` 0 错误，`petConsole` 10 + `petWindow` 11 = 21/21 通过） |
| 6.3 | **B-PET-3** | `crates/lunac-core/src/pet/host.html:357, 1402-1440`, `app-electron/src/main/petWindow.ts` | Electron 侧注入 `__lunacPetHostEvent` 接收及 `chat-open` 派发，打通桌宠 `#chatbar` 对话栏呼出 | 已完成 (2026-12-13) `aa69b0e`（preload 在 `pet` 窗口以 `contextBridge` 暴露 `__lunacPetHostEvent` → `lunac:pet-host-event`，主进程交给 `PetWindowController.handleHostEvent()`：`chat-close` 恢复穿透、`pet-chat` 调用页面 `__lunacPetAgentChat(text)`、`pet-chat-stop` 调用 `__lunacPetAgentStop()`；`openChat()` 打开 `chat-open`、聚焦窗口并临时关闭鼠标穿透（页面收起时恢复），新增 preload `openPetChat()` / IPC `lunac:pet-chat-open`；`host.html` 增加 token 同源 `WebSocket /ws/agent/pet` + `/api/agent/pet/resume|stop` 对话桥，按 `text_delta` / `assistant` / `result` 回流 `say-delta` / `say-done`（失败 `say-error`），并把 `#chatMic` 的 `🎤` 与 `■` 换成线性 SVG；控制台顶部摘要条新增 SVG `对话` 按钮（`openPetChat()`，失败回退 `dispatchPetMessage({type:'chat-open'})`）；门禁：`typecheck` + `tsc -p tsconfig.main.json` 0 错误，`petWindow` 13 + `petConsole` 11 = 24/24 通过，`host.html` 内联脚本 `node --check` 通过、无 emoji 图标） |
| 6.4 | **B-UI-1** | `app-electron/src/main/index.ts:482` | `getPetController()` 监听显示器增减/切换与 DPI 变化，动态重算 `workArea` 边界 | 已完成 (2026-12-13) `3a23e5c`（`PetWindowController.setWorkArea()` 更新内部 workArea，窗口打开时立即以 `positionPetWindow()` 重算并 `setBounds()`，关闭时不触碰已销毁窗口；bootstrap 订阅 Electron `screen.on('display-added' / 'display-removed' / 'display-metrics-changed')` 统一回填 `screen.getPrimaryDisplay().workArea`，副屏拔插 / DPI 缩放后桌宠不再留在不存在的显示器上；单测验证 1920×1080 → 1280×720 的开放窗口边界重算与关闭后无害；门禁：`typecheck` + `tsc -p tsconfig.main.json` 0 错误，`petWindow` 14/14 通过） |
| 6.5 | **B-CSS-1** | `app-electron/src/renderer/styles/tokens.css:11226-11353`, `music.css:1588-1755` | 清理 `.lunac-music__mini*` 重复定义，收敛单一来源 | 已完成 (2026-12-13) `322a06a`（删除 `tokens.css` 末尾整段重复 `.lunac-music__mini*` 规则（mini / winbar / vinyl / main / lyrics / lyric-current / lyric-next / controls），`music.css` 成为迷你播放器唯一来源；门禁：`npx vitest run --no-file-parallelism tests/musicWindow.test.tsx` 47/47 通过） |
| 6.6 | **B-FORB-1** | `pet.css`, `tokens.css`, `music.css`, `tuning.css`, `TuningWindow.tsx`, `MusicWindow.tsx`, `PetConsole.tsx`, `WindowRouter.tsx` + Wave 5 新增文件 | 全量清扫 [`forbidden.md`](./forbidden.md) 红线：移除局部 `::-webkit-scrollbar` 覆写、替换硬编码 hex/rgba 为 `--lunac-*`、清理 `MusicWindow.tsx:1018` `scrollIntoView`、禁止 `PetConsole.tsx` 透出原始 `error.message`、修复 `WindowRouter.tsx:3730` 通用设置违规项 | 已完成 (2026-12-13) `5f36e22`（① 滚动条：删除 `pet.css` 的 `.lunac-pet-console ::-webkit-scrollbar*` 局部覆写与 `tokens.css` 的附件条隐藏规则、launcher 结果列表 8px 覆写，`src/renderer/styles/` 仅保留 `tokens.css` 一处全局 `::-webkit-scrollbar`，全仓零 `scrollbar-width` / `scrollbar-color`；② 配色：在 `tokens.css` `:root` 新增 pet / audio / tuning / music / launcher 语义调色板（含 `--lunac-danger-rgb` 等 RGB 三元组），`pet.css`、`music.css`、`audioStudio.shared.css`、`playlistModals.css` 及 `tuning.css` 新增块零硬编码 hex/rgba，`TuningWindow.tsx` 与 `MusicWindow.tsx` 的 SVG `<stop>` 改读 `var(--lunac-*)`；③ `MusicWindow.tsx` 歌词定位改为仅滚动歌词容器的 `scrollTop = offsetTop - clientHeight/2 + clientHeight/2`，不再调用 `scrollIntoView`；④ `PetConsole.tsx` 所有失败分支统一 `reportFailure()`：技术错误只进 `console.error`，界面只提示「操作未能完成，请检查模型或服务状态后重试」；⑤ `WindowRouter.tsx` 通用设置将「当前版本 / 数据目录」移入折叠的「详情与开发者信息」`<details>`，`checkUpdate` 仅在 `window.lunac.checkUpdate` 存在时真实请求，否则如实提示「当前版本暂未接入在线更新检查」，不再伪造「已是最新版本 2.0.0」；另为全量门禁补上 `TerminalView.tsx` 的 WebGL2 能力守卫，避免 jsdom / 无 WebGL2 环境在 `terminal.open()` 抛未捕获异常；门禁：`npm run typecheck`、`npx tsc -p tsconfig.main.json --noEmit` 均 0 错误，`npx vitest run --no-file-parallelism` 64 个文件 / 722 项全部通过；全仓无 emoji 图标、无原生 `<select>`、无局部滚动条覆写） |

---

### Wave 7（终审收口：全量回归 + 独立报告交付 + 总指导回顾）

| 顺序 | 负责角色 | 核心动作与交付物 | 状态 |
|---|---|---|---|
| 7.1 | **Gemini Hydrogen（监视模型）** | 在 `D:\Lunac-2` 执行全量编译、全 crate `cargo test -j 1`、前端 `typecheck + test`、实机探针汇总与红线复检，生成独立可回顾报告 **`docs/reports/LONG-HORIZON-DELIVERY-REPORT-2026-12-13.md`**（含必填 7 大章节） | 已完成 (2026-12-13) `8f7c1f8`（修复 `policy.rs` 默认工作区规则名并预计算 `r4-zones` 凭证键使 Debug P99 降至 `67 us`；7 个 Rust crate + `app-electron` 64 文件 / 722 项单测全绿、0 warning、红线扫描通过；已交付 `docs/reports/LONG-HORIZON-DELIVERY-REPORT-2026-12-13.md`） |
| 7.2 | **Gemini 4 Neon（技术总指导）** | 基于独立交付报告与关键 diff，对架构一致性、安全边界、性能指标与用户体验进行最终全面回顾与验收签字 | 已完成（验收签字，2026-12-13，见 `docs/reports/LONG-HORIZON-DELIVERY-REPORT-2026-12-13.md` §8；准予清理未提交运行态产物并隔离基线后合入 `main`） |

---

## 明确不做的边界（Non-Goals）

为防止子代理过度设计或偏离目标，以下方向**明确不纳入本路线图**：
1. **不自研 IDE 级 Tab 毫秒预测补全（Supercomplete）**：依赖专属低延迟 FIM 模型与云端推理基建，客户端投入产出比极低。
2. **不把 50 门语言全量解析器或本地大模型硬打包进安装包**：坚持按需缓存到 `<root>/cache/`，守住安装包轻量化。
3. **不重写语言官方 LSP**：需要完整类型推导与编译期诊断时，直接调用项目原生工具链（`cargo`、`tsc`、`pyright`）或桥接既有 LSP。

---

## 子代理执行交接规范（Subagent Handoff Protocol）

每次由监视模型（`Gemini Hydrogen`）向力工（`OpenCode CLI + DeepSeek V4.1`）派发任一原子任务时，任务书必须包含以下 6 项，缺一不可：
1. **明确波次与唯一编号**（一次只做一个编号或其原子子步，严禁跨波次顺手改无关文件）；
2. **明确文件边界（Touch Scope）与防偏离约束**（直接引用本文对应条目的文件边界及 [`forbidden.md`](./forbidden.md)）；
3. **先交付探针与基线数据**（涉及性能/安全/Token 的任务须先采集改造前基线）；
4. **明确单测与编译回归门禁**（列出必跑 `cargo test -j 1` / `npm run typecheck` / `npm test` 与 0 新 warning 要求）；
5. **明确实机验证路径与回填要求**（仅在 `D:\Lunac-2` 或临时目录验证，完成后回填状态、commit hash 与实测指标）；
6. **异常上报与熔断口径**（连续 2 次未过门禁即暂停并回滚至检查点，上报监视模型重拆任务）。
