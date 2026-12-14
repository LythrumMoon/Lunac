# Lunac v3.1+ Agent 卓越演进与体验闭环路线图（Phase 7 / E1–E10）

> **文档定位**：本文件承接已全部完工并归档的 [`docs/archive/BACKEND-EVOLUTION-ROADMAP-v3.0.md`](./archive/BACKEND-EVOLUTION-ROADMAP-v3.0.md)（M1–M11、A1–A4、R1–R4、Wave 0–7 与 Dogfood 1–5 均已合入 `main` `f19e762`），目标是将 Lunac Agent 从当前的 **8.4 / 10（准生产级自研引擎）** 推进至 **9.2+ / 10（一线旗舰桌面端 Agent 引擎）**。
> **适用对象**：技术总指导（`Gemini 4 Neon`）、监视模型（`Gemini Hydrogen` / `Neon`）、执行力工（**优先采用 Lunac 自身最新后端 `lunac-daemon --agent`** 进行 Dogfooding 实战，或按需派发 OpenCode CLI）。任何涉及本路线图的开发任务，开始前必须完整阅读本文及最高优先级硬禁令 [`forbidden.md`](./forbidden.md)。

---

## 0. 继承的核心架构原则与防偏离护栏（Inherited Hard Guardrails）

完整继承 `BACKEND-EVOLUTION-ROADMAP-v3.0` 经实战验证的 5 条核心铁律：

1. **能力密度与稳定性优先（控制面与执行面物理隔离）**
   - 保持 `lunac-daemon.exe`（常驻控制面/路由/状态）与 `lunac-daemon.exe --agent`（`core-agent` 独立子进程执行面）的进程解耦：单个会话崩溃或 OOM 绝不能拖垮主进程、音乐播放、快捷键搜索和其它并行会话。
   - 不硬编 50 门语言语法表、不硬编重型推理运行时；可选外部模型权重（ONNX / llama.cpp）统一落 `<LunacRoot>/extensions/market/ai/models/embedding/`，未安装时零报错、零启动阻塞、无缝降级。
2. **重资产 Cache-First，单一真相源**
   - 可重建重资产（浏览器组件、索引库、tool-outputs、checkpoints、worktrees）统一落 `<LunacRoot>/cache/<category>/`；
   - 路径、策略表（`r4-zones`）、上下文上限（`LUNAC_MAX_CONTEXT_TOKENS` → `system:init`）、会话标题（`chat.db`）、终端会话池保持**单一真相源**，严禁造第二套平行副本。
3. **可观测性先于功能（Probe-First Discipline）**
   - 硬性顺序：**先落地探针/指标与改造前基线（Baseline）→ 实现功能 → 跑实机实验对比数据**。无探针、无量化对比的提交视为未完成。
4. **实机实验门禁（Real-Machine Experiment Gate）**
   - 所有实机实验仅限测试安装目录 **`D:\Lunac-2`** 或临时目录运行，**严禁读写生产目录 `D:\Lunac\`**；
   - **独立端口隔离**：测试守护进程与子代理联调必须绑定独立隔离端口（如 `18965`，避开 Release 默认端口），绝不抢占或干扰用户正在使用的 Release 版 Lunac。
5. **零回归纪律**
   - Rust 侧：`cargo test -j 1` 对应 crate 全绿 + **`0 warning`**；
   - 前端侧：`npm run typecheck`（`tsc --noEmit`）0 错 + 相关 `vitest` 全绿 + **零违反 [`forbidden.md`](./forbidden.md)**；
   - 协议侧：对 `stream-json` 仅允许纯向后兼容的可选字段追加，严禁破坏既有 `chat.db` / `mind.db` 与便携目录布局。

---

## 一、长期任务协同与监督规范（Inherited Long-Horizon Governance Protocol）

### 1.1 角色分工（默认 Lunac 自身后端 Dogfooding 实战模式）

| 角色 | 指定模型 / 工具 | 核心职责与硬边界 |
|---|---|---|
| **技术总指导与监视模型** | **Gemini 4 Neon**（或 `Gemini Hydrogen` 协助日常巡检） | 1. 维护本路线图波次状态机，严格按 Wave A → Wave C 顺序拆分原子任务书；<br>2. 每次力工回报后独立核验 `git diff`、编译 0 warning、单测全绿与 [`forbidden.md`](./forbidden.md) 红线；<br>3. 拦截跨波次顺手大改、静默降级、跳过测试、触碰 `D:\Lunac\` 生产目录等漂移行为；<br>4. 全部波次完成后产出独立可回顾交付报告 `docs/reports/AGENT-EXCELLENCE-DELIVERY-REPORT.md`。 |
| **执行力工（首选）** | **Lunac 自身最新后端（`D:\Lunac-2\bin\lunac-daemon.exe --agent`）** + `deepseek-v4.1-flash`（原生直连 `https://opencode.ai/zen/go`） | 1. 每次只领一个原子编号（`E1`–`E9`），严格遵守文件边界（Touch Scope）；<br>2. 依托 `CleanCore` 冻结前缀 + OS 沙箱（4 GiB Job 上限 + 工具链只读执行）完成编码与自测；<br>3. 严禁修改架构方案、放宽 R4 安全闸门或跳过失败测试；遇阻塞立即上报监视模型。 |

### 1.2 长期任务 6 条刚性运行纪律
1. **原子提交与检查点（Checkpoint）**：每个编号（`E1`–`E9`）完成后必须产生独立、可 `git revert` 的原子提交，并立即回填本文件对应行状态与 commit hash。
2. **严禁污染生产环境**：一切实机部署、回归、压测仅限 `D:\Lunac-2` 或临时目录，**严禁触碰 `D:\Lunac\`**。
3. **范围锁（Scope Lock）**：本阶段仅执行 **Wave A ～ Wave C（`E1`–`E9`）**，**严禁顺手启动 Wave D（远期 `H1`–`H3`）**。
4. **单波次门禁（Wave Gate）**：Rust `cargo test -j 1` + `0 warning`；前端 `npm run typecheck` + `vitest` 全绿 + `forbidden.md` 零违规；涉及 UI 改动必过实机 Browser / Electron 截图验收。
5. **失败熔断与升级（Circuit Breaker）**：同一原子项连续 2 次修补仍未过门禁时，立即暂停力工、记录根因快照、回退至干净检查点并重新拆解，禁止盲目叠加补丁。
6. **终审独立报告硬要求**：全部波次完成后产出独立交付报告，强制包含 7 大章节：执行总览与完成度矩阵、全量 Commit 与 Touch Scope 索引、实机探针与量化前后对比、编译/单测/红线扫描实证、偏差与折中透明记录、遗留风险与待裁决清单、关键回滚锚点。

---

## 二、冲刺 9.2+ 执行波次总览（Wave A ～ Wave D）

```mermaid
flowchart LR
  WA["Wave A (P0): 实机闭环与终验<br/>E1 同步打包 → E2 桌面真机ACL/PTY → E3 边角清瑕"] --> WB["Wave B (P0): 后端王牌前端可视化<br/>E4 M8回滚/分叉 → E5 M9 Worktree面板 → E6 M10路由配置"]
  WB --> WC["Wave C (P1): 真模型评测基线与性能压测<br/>E7 core-15真模型跑分 → E8 并行只读提速 → E9 真LSP/3路写压测 → E10 墨水渗透实机A/B"]
  WC --> WD["Wave D (P2 远期保留): H1–H3 硬件 PCB DSL（不顺手启动）"]
```

---

### Wave A（P0 实机闭环与最后毛刺清零）
> **目标**：把 `main`（`f19e762`）最新成果同步到 `D:\Lunac-2` 并在真实 Electron 桌面进程下跑通 AppContainer 与 ConPTY 终验，消除所有已知边角小瑕。

| 顺序 | 编号 | 文件边界（Touch Scope） | 具体任务与验收门禁 | 状态 |
|---|---|---|---|---|
| A.1 | **E1** | `D:\Lunac-2` 发布同步 + `app-electron/src/renderer/windows/preview/ContextTab.tsx`（如需） | 基于 `main` 最新提交（含 `a013ace` 自动上下文窗口 + `46fdd6a` 直接 CLI `CleanCore` & 4 GiB 沙箱/工具链只读）重新构建 Release `lunac-daemon.exe` 与前端并覆盖 `D:\Lunac-2`；实机验证 `deepseek-v4.1-flash` 自动识别 `1,000,000` 上下文上限且 `ContextTab` 的 **`系统前缀` 非零**。 | 待启动 |
| A.2 | **E2** | `core-agent/src/sandbox_win.rs`, `crates/lunac-core/src/terminal.rs`, `app-electron/src/renderer/windows/preview/TerminalView.tsx`（仅在实机发现问题时定点修补） | 在**真实桌面用户态 Electron 进程**下执行两项真机终验并落盘证据：<br>1. **AppContainer 真机 ACL 终验**：确认 `AppContainer` 级别生效（非 `restricted_token` 降级），验证 `PATH` 工具链只读执行通过且向工作区外写文件被内核 `ACCESS_DENIED` 硬拦截；<br>2. **真 ConPTY 终验**：在预览区终端实测 `cmd` / `pwsh` 中文输入法（IME）、Backspace 退格、方向键历史、无乱码与无重影。 | 待启动 |
| A.3 | **E3** | `app-electron/src/renderer/windows/WindowRouter.tsx`, `app-electron/src/renderer/stores/chatStore.ts`, `app-electron/src/renderer/windows/chat/ChatStream.tsx`, `.gitignore` | **对话流体验与后台性能收口**：<br>1. **思考秒数清零修复**：修复 `eventHasToolUse` 清除 `thinkingStartedRef` 后终态 `assistant` 帧传入 `0` 覆盖已有 `durationMs`（`0 ?? last`）导致历史块全显示 `思考了 0.0s` 的问题；<br>2. **呼吸灯仅亮活跃项**：`ChatTimeline` 仅对 `running && 当前最后一步为 thinking` 的胶囊传 `running={true}`，历史已完成思考块与进入工具执行后的思考块一律静止；<br>3. **后台渲染 CPU 降耗**：窗口不可见（`document.hidden`）或无新增文本时暂停 `useThrottledActiveText` 无效 `setInterval` 轮询，并对历史已完成时间线步骤做 `React.memo` 隔离，降低后台 CPU 占用；<br>4. **边角清瑕**：消除错误卡片报错文案在详情框内外重复渲染；将 `crates/turn-journal/target/` 等子 crate `target/` 纳入 `.gitignore`。 | 已完成（`f3e3754`） |
| A.4 | **E3.5** | `core-agent/src/{harness.rs, lib.rs, tools.rs, sandbox_win.rs}`, `app-electron/src/renderer/windows/chat/{usageTelemetry.ts, ChatStream.tsx}`, `app-electron/src/renderer/windows/preview/ContextTab.tsx`, `app-electron/src/renderer/windows/WindowRouter.tsx`, `app-electron/src/renderer/stores/chatStore.ts`, `app-electron/src/renderer/styles/chat-wave-a1.css` | **方案 B 极简提速 + 实时上下文同步 + 仿 Antigravity 结构化折叠**：<br>1. **CleanCore 方案 B**：`CLEAN_CORE_TOOL_NAMES` 补齐原生只读原语 `Grep`/`Glob`（6→8），修复 Windows 沙箱 `Cmd`/PowerShell UTF-8 与 `PATH` 摩擦，系统提示补 2 行并行只读引导；<br>2. **执行中上下文实时同步 + 路线透明化**：`usageTelemetry.ts` 补齐 `usage_delta` 短键 `in/out/read/create` 实时解析；`system:init` 追加 `tool_profile` 并在 `ContextTab` 展示 `路由档位`；<br>3. **仿 Antigravity 三层结构化折叠与全终态自动折叠**：将平铺时间线升级为「顶层汇总头 → 自动意图分组（探索/修改/验证）→ 高可读单行摘要」，并在 `completed` / `paused` / `stopped` / `exited` / `error` 全部终态自动折叠（含 `userToggled` 防打扰锁）。 | 已完成 |

---

### Wave B（P0 后端王牌能力前端可视化闭环）
> **目标**：M8、M9、M10 后端能力已 100% 就绪，本波次将其全部接入前端 UI，让用户真正一键享用“原子回滚/分叉、并行 Worktree 冲突消解、多模型容灾与分级路由”。

| 顺序 | 编号 | 文件边界（Touch Scope） | 具体任务与验收门禁 | 状态 |
|---|---|---|---|---|
| B.1 | **E4** | `app-electron/src/renderer/windows/chat/{ChatStream.tsx, TurnRewindModal.tsx}`, `WindowRouter.tsx`, `daemonClient.ts` | **M8 双快照 Rewind / Fork 前端闭环**：<br>1. 对话流每轮工具栏接入「回滚到此轮」按钮，先调用 `POST /api/agent/session/:id/rewind`（`dryRun: true`）在弹窗中清晰预览受影响文件列表，用户可选 `仅对话` / `仅文件` / `对话与文件同时回滚`，并支持基于 `pre-rewind` 保护快照的一键「撤销本次回滚」；<br>2. 对话流「分支（Fork）」按钮正式接通 `POST /api/agent/session/:id/fork`，克隆独立会话与快照状态并切入新分支会话。<br>门禁：`vitest` 覆盖 `dryRun` 预览 + 回滚 + Fork，`tsc --noEmit` 0 错，Browser 实机验收通过。 | 已完成 |
| B.2 | **E5** | `app-electron/src/renderer/windows/preview/{PreviewPanel.tsx, WorktreePanel.tsx}`, `lunac-daemon/src/routes/agent.rs` | **M9 并行子代理 Worktree 监控与冲突消解面板**：<br>1. 在预览区/任务抽屉展示活跃 `worktree` 子代理列表、隔离路径、变更文件数与合并状态；<br>2. 当 2 路写子代理触发 `ConflictReport` 时，前端以结构化冲突卡片呈现冲突文件与块摘要，支持一键交由主代理消解或查看差异。<br>门禁：单测 + 模拟冲突实机渲染通过，零 `forbidden.md` 违规。 | 已完成 |
| B.3 | **E6** | `app-electron/src/renderer/windows/settings/`, `crates/lunac-core/src/agent.rs`, `lunac-daemon/src/routes/settings.rs` | **M10 多模型分级路由与容灾降级链设置面板**：<br>1. AI 设置弹窗支持配置 `fast` / `balanced` / `deep` 三档模型槽位、有序容灾降级链（`primary -> fallback_1 -> fallback_2`）与会话硬预算上限（`max_cost_cny` / `max_tokens`，80% 预警、100% 暂停）；<br>2. 发生故障切换时在对话流/状态提示中诚实标注当前实际服务模型与触发原因（严禁静默切换）。<br>门禁：配置保存/回读单测全绿 + 故障注入 UI 状态标注实机验收通过。 | 已完成 |

---

### Wave C（P1 真模型评测基线与高负载性能跃升）
> **目标**：建立基于真实模型 API 的长期量化回归基线，压缩长任务耗时，并在真实大型仓库下压测并发写与常驻 LSP。

| 顺序 | 编号 | 文件边界（Touch Scope） | 具体任务与验收门禁 | 状态 |
|---|---|---|---|---|
| C.1 | **E7** | `crates/lunac-core/src/eval_harness.rs`, `evals/core-15.json`, `scripts/run-live-eval-core15.mjs`, `docs/reports/eval-baseline-core15.json` | **M10 真模型 API 自动化基准跑分**：<br>1. 针对 `evals/core-15.json` 跑通真实模型（OpenCode Go `deepseek-v4.1-flash`）15 项端到端基线，产出首份真实评分卡 `docs/reports/eval-baseline-core15.json`（`pass_rate=26.67%` 严格全校验 / 4/15 全过、4 项仅差 1 条字面校验，`avg_turns=10.33`，`avg_tokens=52,804`，`p50=71.0s`，`p95=183.3s`，`cache_hit_ratio=84.09%`，`total_cost_cny=¥0.396`）；<br>2. 固化为后续所有 Prompt / 工具 / 路由改动的自动化回归门禁。 | 已完成 |
| C.2 | **E8** | `core-agent/src/{lib.rs, tools.rs, sandbox_win.rs}` | **Agent 执行提速与防死循环优化**：<br>1. `Grep`/`Glob` 默认跳过 `backups`/`_attic`/`toolchains`/`node_modules`/`target`/`.git`/`dist` 等噪声目录（显式 `path` 仍可搜）；<br>2. 沙箱工具链 `rc=5` 受限时在工具输出尾部附透明诊断提示，斩断 `electron.exe` 600s 绕行死循环；<br>3. `CleanCore` 精简 2 条大工作区聚焦与模糊需求前置收束纪律。 | 已完成 |
| C.2b | **E8.5** | `core-agent/src/{sandbox_win.rs, tools.rs, lib.rs}`, `crates/r4-zones/`, `app-electron/src/renderer/windows/chat/` | **业界化沙箱解耦与跨工作区 Ask 审批升级（对标 Claude Code / Codex）**：<br>1. **完全放行 / 自动档切用户态 + 4 GiB Job 限额**：默认不套会屏蔽 `Program Files\nodejs` 与 `Git\cmd` 的 AppContainer，彻底实现 `node`/`npm`/`vitest`/`git`/`cargo` 原生直跑（0 `rc=5`、0 绕行死循环、0 首次 37s ACL 改写），并严守 `forbidden.md` §1 诚实标注「用户态限额（无内核隔离）」；<br>2. **AppContainer 升级为可选「高安全内核隔离」模式**（运行不可信仓库时开启），受限时支持弹 Ask 审批卡降级用户态重跑；<br>3. **跨工作区读写不再一刀切硬拒**：除敏感密钥目录（`config/`、`.ssh/`、`.env`）与 `CMD_BLACKLIST` 毁灭命令外，白名单/审批档下跨工作区写入走 **Ask 审批卡**（支持「允许本次 / 本会话允许该目录」），完全放行档靠模型安全边界 + M8 双快照兜底。 | 已完成 |
| C.3 | **E9** | `crates/lunac-core/tests/e9_worktree_lsp_stress.rs`, `docs/reports/e9-stress-test-report.md` | **真实大仓长稳压测（M9 3 路真并发写 + M11 真 LSP 热池）**：<br>在 `D:\cc\lunac-master` 独立克隆副本上实测：M9 3 路真并发写 **3/3 干净合入、0 Git/锁冲突、0 孤儿残留**，2 路同行冲突准确产出 `ConflictReport`；M11 真实进程池冷启动 `92 ms`、20 次增量诊断 **P50 `14 ms` / P95 `15 ms`**、`100 ms` 超时非阻塞降级 `101 ms` 返回，报告落盘 `docs/reports/e9-stress-test-report.md`。 | 已完成 |
| C.4 | **E10** | `crates/lunac-core/src/semantic_index.rs`, `crates/lunac-core/tests/ink_diffusion_ab.rs`, `docs/reports/ink-diffusion-ab-eval.md` | **M4 墨水渗透（Typed Spreading Activation）真实大仓 A/B 实机试验与激活**：<br>在 `D:\cc\lunac-master`（622 文件 / 17,333 chunks）20 组跨文件查询上实测：`hops=2` Recall@10 `16/20 -> 17/20`（目标命中 `23/40 -> 25/40`，额外拉回 3 个跨文件符号、扩散 P50 `6.95 ms`），同时暴露 MRR `0.4122 -> 0.3766` 与 26 条噪声，报告已落盘 `docs/reports/ink-diffusion-ab-eval.md`。 | 已完成 |

---

### Wave D（P2 远期保留方向，独立立项前不启动）

| 编号 | 主题 | 说明 | 状态 |
|---|---|---|---|
| **H1–H3** | **硬件 PCB 工业化 DSL 与 AI-EDA 方向** | 承接自 `BACKEND-EVOLUTION-ROADMAP-v3.0` 第三阶段（Tree-sitter PCB Grammar、Rust 物理量纲 ERC/DFM、KiCad 增量 Lowering + BOM 闭环），保持远期独立规划，**严禁在本阶段顺手启动**。 | 远期规划 |

---

## 明确不做的边界（Inherited Non-Goals）

1. **不自研 IDE 级 Tab 毫秒预测补全（Supercomplete）**：依赖专属低延迟 FIM 模型与云端推理基建，客户端投入产出比极低。
2. **不把 50 门语言全量解析器或本地大模型硬打包进安装包**：坚持按需缓存到 `<root>/cache/` 或 `extensions/market/ai/models/`，守住单二进制轻量化。
3. **不重写语言官方 LSP**：需要完整类型推导与编译期诊断时，直接调用项目原生工具链（`cargo`、`tsc`、`pyright`）或复用 M11 常驻 LSP 池。

---

## 子代理 / Dogfood 力工交接规范（Inherited Subagent Handoff Protocol）

每次由监视模型向力工（首选 `D:\Lunac-2\bin\lunac-daemon.exe --agent`）派发任一原子任务（`E1`–`E9`）时，任务书必须包含以下 6 项，缺一不可：
1. **明确波次与唯一编号**（一次只做一个编号或其原子子步，严禁跨波次顺手改无关文件）；
2. **明确文件边界（Touch Scope）与防偏离约束**（直接引用本文对应条目的文件边界及 [`forbidden.md`](./forbidden.md)）；
3. **先交付探针与基线数据**（涉及性能/安全/Token 的任务须先采集改造前基线）；
4. **明确单测与编译回归门禁**（列出必跑 `cargo test -j 1` / `npm run typecheck` / `vitest` 与 0 新 warning 要求）；
5. **明确实机验证路径与回填要求**（仅在 `D:\Lunac-2` 或临时目录验证，完成后回填状态、commit hash 与实测指标）；
6. **异常上报与熔断口径**（连续 2 次未过门禁即暂停并回滚至检查点，上报监视模型重拆任务）。
