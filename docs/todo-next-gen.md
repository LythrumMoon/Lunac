# Lunac Next-Gen Backend & Unified Mind TODO（已提权为重点待办）

> **优先级：重点待办（Priority Track，2026-12-03 提权）**
> 详细蓝图、Edge 边界治理 4 条硬不变量、阶段量化达标指标与双轨实机实验规范见：[unified-mind-architecture.md](./unified-mind-architecture.md)
> 纪律：每完成一个阶段并达到阶段指标后，先执行 **Lunac 独立实机实验（30% 固定回归 + 70% 轮换异构压力题，不再强绑 `opencode-cli` 对照）**，分析实机数据并复盘重构方向，再进入下一阶段。

---

## Stage 1 — Lean Harness & Core Loop 收口（当前冲刺）

- [x] **1.1 长期架构蓝图 + Edge 边界治理 + 阶段量化指标留档**：[unified-mind-architecture.md](./unified-mind-architecture.md)
- [x] **1.2 Phase-1 Harness 雏形（`CMD-083`）**：`core-agent/src/harness.rs` 三层生命周期、`SessionEvent` 溯源、5 阶段管线、前缀防漂移指纹、快慢回路硬隔离。
- [x] **1.3 `D:\test` 4 轮对照基线 + P0/P1 优化（`CMD-084`）+ Trial 5/6 复测**：缓存命中率 `95.59% / 96.58%`、未命中输入 `-28%~-43%`、并发子任务从 0% 收口提升至 100% 收口（-131s）。
- [x] **1.4 P2 收口（`CMD-085`）**：
  - 删除 6 个负收益本地小模型模块（`decide.rs` / `curation.rs` / `query_rewrite.rs` / `capability_route.rs` / `safety_prescreen.rs` / `content_safety.rs`，减重 ~160 KB），保留确定性 `bash_safety.rs` 与 `second_review.rs` / `memory_candidates.rs`。
  - 让 `SYSTEM_PROMPT` 随 `ToolProfile::CodingCore` 同步裁剪（`16,677 chars` → `6,895 chars`，**-58.7%**），剔除无头模式无关的桌面 GUI/桌宠/截图/定时任务规则。
- [ ] **1.5 Stage 1 达标实机验收（双轨实验）**：跑 1 道全新异构排障/重构压力题，采集 `harness-trace.jsonl` 校验 Stage 1 量化门禁，并与用户复盘讨论后再进 Stage 2。

---

## Stage 2 — 管线统一、`ModelTransport` 抽象与 `main.rs` 拆分（Stage 2A/2B 已落地并实机验证）

- [x] **2.1 治理单步思考输出失控 + 抽离 `ModelTransport` 与 `ModelCapabilities` 协议层（`CMD-086`、`CMD-087`）**：新增 `transport.rs`（`ModelCapabilities::infer`、`RequestTuning`、`FailoverChain`）与 `main.rs` 截断 `tool_use` 自动恢复（最多 2 次/轮）。
- [x] **2.2 可拆卸启发层与核心工具防呆（`CMD-086`）**：`HeuristicsConfig`（`LUNAC_HARNESS_HEURISTICS=0` 可一键拆卸）、确定性剥离 `| more`/`| less`、`repeat_read_nudge`。
- [x] **2.3 拆分 `core-agent/src/main.rs` 第一刀（`CMD-087`）**：抽离 4,567 行 `compaction.rs`（64 条单测），`main.rs` 从 26,000+ 行降至 **16,750 行**（后续可继续抽离 `loop_runner` / `subagent_exec`）。
- [x] **2.4 回合断点持久化底座（`CMD-086`）**：`TurnCheckpoint` 原子落盘（`LUNAC_CHECKPOINT_FILE`）实机验证逐 step 刷新。
- [x] **2.5 Stage 2 实机复验（`D:\test\stage2b-ood-01`）**：`tuning-engine` 峰值限幅器从 Stage 1 的编译报错/Stage 2A 的截断报错推进至 **111/111 单测全绿（+15 新 DSP 测试）、0 warnings、0 次 `| more`、13 次 `ApplyPatch` / 0 次零散 `Edit`**。

---

## Stage 3 — 统一认知底座（`Node + Edge`）与慢回路演化（Stage 3A 后端内核已完成）

- [x] **3.1 `library.db` 升级为 `Node + Edge` 认知图谱（`CMD-088`）**：新增 `crates/lunac-core/src/mind_graph.rs`（零新 crate，与 `library.db` 共库向后兼容，FTS5 trigram 索引），统一 `Persona / Episode / Semantic / Procedure(Skill) / Capability(Tool)` 五类节点。
- [x] **3.2 落实 Edge 边界治理 4 条硬不变量（`CMD-088`）**：强类型 6 类有向边白名单、`ai`/`pet`/`project` 作用域防火墙、`allowed_tools` 权限单调不提权、LTC 动态时间常数 $\tau$ 衰减与 `contradicts` 截断（13/13 单测全绿，200 节点 + 400 边多跳检索 `<= 30ms`）。
- [x] **3.3 后台慢回路沉淀接口与人类主权确认闸门（`CMD-088`）**：`consolidate_episode`（Titans 惊奇度 `>= 0.65` 写入 `mind_proposals`，永不静默篡改活跃人格/技能）+ `review_proposal_json` + 4 个 `ffi_str_guard` FFI 接口（338/338 100% 守卫覆盖）。
- [x] **3.4 Stage 3B（前后端全链路已接通，`CMD-089`、`CMD-114`）**：`chat_history.rs` 保存/删除会话与 `chat_settings.rs` 保存人格已 fail-open 接通 `mind_graph`；AI 设置页新增「认知与演进」面板（`mind_graph.dart` / `ai_settings_mind_pane.dart`），落地人类主权提案审批 UI（`mind_proposals` 批准/拒绝）、端侧向量覆盖率与重建入口、以及默认关闭的可选自举演进开关。
- [ ] **3.5 Stage 3 双轨实机验收（含跨会话复用提速 >= 20% 与 0 跨作用域泄漏）与复盘**

---

## Stage 3.5 — 安装目录统一规范重构（Pre-Stage-4，极简 5+1 顶层结构）

- [x] **3.5.1 更新 `paths.rs` 与 `migration.rs` 至终态目录布局（`CMD-091`）**（`data / config / state / extensions / workspace / cache`，详见 [unified-mind-architecture.md](./unified-mind-architecture.md) Section 8）：
  - `state/` 合并原 `runtime/` + `plugin-data/`（`mind.db`、`chat.db`、`memory/`、`checkpoints/`、`apps/`）；
  - `extensions/` 合并原 `plugins/` + `Modules/` + `plugin-data/ai/extensions/`（`market/` + `local/`）；
  - `workspace/` 合并原 `sandbox/` + `plugin-data/sandbox/`；
  - `cache/` 收纳 `logs/`、`webview2/`（迁出原 `plugin-data/pet/webview2`）、`staging/`、`downloads/`、`index/`；
  - `config/ai.json` 路径不变，升级无损自动迁移并清理空旧目录；同步更新 Inno/NSIS 卸载保护清单。

---

## Stage 4 — 造手架构（Windows UIA）与插件市场 / 造手工厂重构

- [x] **4.1 重构插件市场与工具链为统一「造手工厂与能力市场」（`CapabilityPack`, `abi: 3`，`CMD-092`）**
  - 统一打包 App Adapter + AI Tools + AI Skills + Sidecar/UI + 全部前置依赖清单。
  - **原子事务安装器**（Stage → Range 断点续传 → 全量 SHA-256 校验 → 预检 → 原子切换/失败全回滚），彻底消除依赖拉取不完全与半残状态。
  - **自适应多区域镜像竞速**（3 秒并行 HEAD 测速选最快源 + 自动感知本机 `native_proxy` + 断点续传），同时解决中国境内超时与境外下载慢问题。
- [x] **4.2 补齐 L2 操作系统语义手（Windows UI Automation / Native Win32，`CMD-093`）**
  - 原生 Rust 读取任意桌面窗口控件树（`uia_hand.rs` + `DesktopUi` 工具），配合 `Effect Class`（`ReadOnly` / `ReversibleWrite` / `IrreversibleExternal`）与 `Observe-After-Act` 状态差分回执及连续 2 次零变化熔断。
- [x] **4.3 打通「造手工厂」自合成闭环与 `Node + Edge` 自动挂载/卸载（`CMD-092`）**
  - `extensions/local/<id>/` 与 `extensions/market/<id>/` 安装时自动挂载 `Capability`/`Procedure` 节点及 `pack:<id>:` 前缀边界边；卸载时原子清理目录与图谱边（0 悬空边）。
- [x] **4.4 Stage 4 实机验收（安装目录 5+1 清洁覆盖安装 + 原子安装回滚 + 桌面跨应用操作，`E2E-094`）**：`verify-v2.ps1 -Full` 11/11 全绿，覆盖安装至主机 `D:\Lunac` 并自动完成无损 v3 迁移（`moved=381, pruned=148`），顶层严格收口为 6 目录（`cache/config/data/extensions/state/workspace`），`D:\Lunac\config\ai.json` SHA-256 零改动，`GET /health` 200 `{"status":"idle"}`、0 ERROR。

---

## Stage 5 — 端侧量化混合检索与慢回路离线摘要

- [x] **5.1 端侧 int8 量化向量引擎与 FTS5 + RRF 混合检索（`CMD-095`）**：新增纯跨平台 Rust `mind_embed.rs`（256 维中英双语 `BuiltinHashInt8` 离线 `< 0.1ms` 量化投影 + 可插拔 `LUNAC_EMBED_URL` 本地/DirectML/Ollama OpenAI-compat 端侧模型，fail-open），在 `state/mind.db` 新增 `mind_embeddings` 表并接入 `mind_graph::retrieve`（RRF `k=60` 融合，保持 4 条边界不变量与 200 节点 `<= 30ms` 延迟，0 孤立向量），导出 `lunac_mind_embed_stats` / `lunac_mind_reindex_embeddings`。
- [x] **5.2 后台慢回路离线摘要引擎（`CMD-095`）**：`distill_offline_summary`（确定性提炼 `<= 320` 字 + 可选 `LUNAC_LOCAL_LFM_URL` 本地 4-bit LFM/Ollama 端点 fail-open），严格仅服务后台慢回路提案沉淀，绝不介入前台主模型决策。
- [ ] **5.3（远景）ARM64 嵌入式 Linux 交叉编译验证**（`mind_embed.rs` / `mind_graph.rs` / `capability_pack.rs` 均已保持纯跨平台 Rust，无 Windows 锁死）

---

## 自举遥测哨兵实时发现（Dogfooding Self-Iteration Backlog）

- [x] **S-1（已热修，`CMD-100B`）**：`ApplyPatch` 多文件写入时 `write_lock_for` 64 分片桶碰撞导致单线程 0%-CPU 永久自死锁 → 改为 `BTreeSet<usize>` 升序分片下标去重加锁 + 65 文件鸽巢回归测试（610/610 通过）。
- [x] **S-2（已自举修复，`CMD-104`）**：`core-agent/src/tools.rs` 新增 `READ_SPILL_THRESHOLD = 32_000` 与 `spill_threshold(name)`，`Read` 内联预算扩至 32k 字符匹配 800 行窗口，其余工具维持 12k（新增回归单测通过）。
- [x] **S-3（已自举修复，`CMD-104`）**：`core-agent/src/main.rs` 保留第 6 轮软提示，新增第 10 轮及之后每 6 轮强收敛提醒（写文件即复位，绝不硬停），`core-agent` **612/612 passed**、Release 0 warnings。
- [x] **S-4（已由 Gen-2 自举修复，`CMD-107`）**：`core-agent/src/main.rs` 新增 `should_recover_pre_tool_max_tokens`，当 `stop_reason == "max_tokens"` + 短过渡正文（`< 300` 字）+ 0 工具调用时自动有界续推，不再误判 `success` 提前收尾（已晋升 **Gen-3 `agent-stable.exe`**）。
- [x] **S-5（已由 Gen-3/Gen-4 纯自举修复，`CMD-112`、`CMD-113`、`CMD-115`、`CMD-116`）**：
  - `CMD-112`（晋升 **Gen-4**）：`core-agent/src/main.rs` 新增确定性外部依赖缓存探针护栏 `ExtDepProbeTracker`（连续 3/6/10 轮软纠偏、永不硬停）+ 工作区先例与编译器驱动发现规则，彻底根治单 `agent.exe` 独立运行时翻 `.cargo/registry` 盲搜超时问题。
  - `CMD-113`：`core-agent/src/ocr_image.rs` 新增原生 Windows WinRT `OcrImage` 工具（零新增 crate、离线输出正文与行级像素坐标框 `x/y/w/h`），纳入内置只读工具白名单（内置工具 45 件）。
  - `CMD-115`：Flutter 插件设置页接入 `CapabilityPack (abi: 3)` FFI 与能力包管理段（`capability_pack.dart` / `capability_pack_section.dart`），支持列出、本地原子安装（显示挂载节点/边回执）与原子卸载。
  - `CMD-116`（晋升 **Gen-5**）：`core-agent/src/tools.rs` + `main.rs` 落地后台命令运行中 `Start-Sleep`/`timeout`/`sleep` 轮询拦截护栏（`is_long_sleep_poll_command` + `set_background_probe`，`core-agent` `621/621` 全绿、0 warnings）。
- [x] **S-6（已由 Gen-5 纯自举落地至 `v1.0.5`，`CMD-117`–`CMD-128`）**：
  - `v1.0.2` (`CMD-117..118`)：`ExtDepProbeTracker` 升级 Option C（`3 -> Hint / 6 -> Strong / 10 (+6k) -> Handback`）；`lunac-rules` 并入 `lunac-plugins`；GitHub Release 真实热更新闭环验证（`v1.0.1 -> v1.0.2`）；预览工作区 Markdown 渲染。
  - `v1.0.3` (`CMD-119..122`)：`Read` 拦截图片并引导 `OcrImage`/`ImageMeasure`；`_busyWatchdog` 修复停止按钮卡死；按需 `待办/后台` 胶囊；60fps 虚拟化 Markdown 表格与多语言 VS Code 风格代码高亮。
  - `v1.0.4` (`CMD-123..126`)：独立非阻塞 `advisory_center`（左上角 `AI 助手` 动效提醒胶囊 + 悬浮跨栏分级汇总表）；`chat_markdown` 14.5px 高亮排版与可点击文件路径胶囊；零工具静默单文件 `pricing.json` 更新器；WCAG >= 4.5:1 自动对比度防瞎眼保护。
  - `v1.0.5` (`CMD-127..128`)：前段 `<5ms` 自动分流意图编排器（`intent_orchestrator.dart`，5 秒悬停暂停收敛任务卡 + 连续追问自动合并）与 `PRICING_UPDATING` 原子防重入锁。

---

## Stage 6 — Gen-6 中段轨迹治理器 & 4 天自主运行（Gen-7 训练前置，已交接 Lunac Agent）

> 详细分步指令与验收门槛见：[gemini-command.md](./gemini-command.md) 中的 `CMD-129`（`CMD-129A` / `CMD-129B` / `CMD-129C` / `CMD-129D`）。

- [ ] **6.1 `CMD-129A` — `ConvergedPlan <-> TodoWrite` 单一事实源**：将前段 `IntentOrchestrator` 拆解出的微工单直接注入 `TodoWrite` 初始清单并同步驱动底部贴边待办栏，实现前段收敛与中段执行状态统一。
- [ ] **6.2 `CMD-129B` — Per-Todo 节点上下文折叠/洗刷（根治后段智力下降）**：在 `core-agent/src/{compaction,main,harness}.rs` 实现确定性、零 LLM 调用的已完成子任务只读噪声折叠（保留改码 diff 与测试回执、冻结系统前缀 `prefix_drifts == 0`），每完成一个 Todo 释放 70%–80% 中间 `Read`/`Grep` 噪声。
- [ ] **6.3 `CMD-129C` — `mind_graph` 大文件结构索引卡（根治步数膨胀）**：针对 `>= 1,500` 行或高频读取大文件（如 `chat_panel.dart`、`main.rs`），慢回路自动沉淀 `<= 25` 行符号/行号索引卡（`mtime_ms` 失效刷新），后续任务直达精确行号区间。
- [ ] **6.4 `CMD-129D` — 4 天自主运行 Gen-7 遥测闭环与 `v1.0.6` 验收**：扩展 `harness-trace.jsonl`（10 MB 轮转）记录每回合 Todo 折叠节省、热点读文件与探针护栏命中数据，作为未来 **Gen-7** 演化分析的真实工作日志数据集。

---

## Stage 7 - v3 Electron cutover (EM-24)

- [x] **7.1 Source layout**: `app-flutter/rust` promoted to `crates/lunac-core`; the Dart/C++ Flutter shell moved to `archive/app-flutter/`. `lunac-daemon`, Electron build config and tests now resolve the shared core from the new crate path.
- [x] **7.2 Release chain**: `scripts/build-release-v3.ps1` / `scripts/build-release-v3.sh` / `scripts/verify-v3.ps1` are the only release and verification entry points. The v2 Flutter scripts stay as historical references next to the archived shell.
- [x] **7.3 v2.0.0 tag**: cutover commit tagged `v2.0.0`; clean-clone verification must not reference `archive/app-flutter/`.
