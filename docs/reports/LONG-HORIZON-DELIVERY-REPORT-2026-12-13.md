# Lunac Long-Horizon 演进交付报告（Wave 0 → Wave 7）

- **交付日期**：2026-12-13
- **分支**：`feat/long-horizon-waves`
- **监控/执行轨**：Track A 单轨全序推进（Wave 0 → Wave 7）
- **依据文档**：`docs/BACKEND-EVOLUTION-ROADMAP.md` §第六阶段 & `docs/forbidden.md`

---

## 1. 执行总览与波次完成度矩阵

| 波次 | 涵盖任务 | 状态 | 关键里程碑 / 门禁结论 |
|---|---|---|---|
| **Wave 0** | `0.1` (`A-R1-2`) ~ `0.7` (`A-R1-1`) | **已完成** | `security_ledger` 统一走 `resolve_agent_spawn --agent`；移除残留 `agent.exe` 与镜像审计日志；`log.rs` 单锁并发安全与 `error.log` 2 MiB 轮转；AI/WS 路由归因与 `PLUGIN_SCOPES` 白名单；`lunac-daemon` Release 体积缩减 **51.7%**（`45.04 MB`）。 |
| **Wave 1** | `P-SANDBOX-1` + `A-R4-1` + `A-R4-2` | **已完成** | `core-agent/src/sandbox_win.rs`（512 MiB / 8 进程 / 30s Job Object）成为 `Cmd`/`PowerShell` 默认 OS 沙箱后端；`r4_preflight` 覆盖 `Read`/`Glob`/`Grep`/`ListDir`/`WebFetch`/`WebSearch`/`mcp__*`/`ComputerUse`；`r4-zones` 拦截 `[IO.File]`、`StreamWriter`、别名、`$env:*` 与 NTFS Junction；安全降级仅在 `tool_result` 尾部诚实提示。 |
| **Wave 2** | `P-CLEAN-1` | **已完成** | 三档确定性路由（`CleanCore` / `GuidedCore` / `DesktopFull`）+ 冻结前缀 `ToolGateway(op=help\|call)`，`drift_count = 0`；首轮提示 token 由 `15,326` 降至 `1,105`（**-92.8%**）。已打里程碑标签 `sync/wave2-clean-sandbox`。 |
| **Wave 3** | `P-TERM-1` | **已完成** | `portable-pty` 跨平台 PTY；移除全局 `CONPTY_MUTE`；CP65001 + UTF-8/GBK 增量解码；`mpsc` 推送流 + 64 KB 环形回放；xterm 插件（`fit`/`webgl`/`unicode11`/`web-links`/`search`）与 IME 聚焦修复；`ToolGateway` 接入 `TerminalStart/Write/Read/Resize/Stop`。 |
| **Wave 4** | `P-M4-DIFFUSE-1` + `A-M4-1` | **已完成** | `VecIndexCache` LRU（`MAX_CACHED_ROOTS=4`）+ single-flight；暴露 `TractOnnxSession` `last_onnx_error`；`SemanticSearch` 接入 `ToolGateway`；2–3 跳带方向惯性有类型扩散激活（28,124 chunk Release P50 **2.68 ms** / P95 **3.12 ms** / 扩散 P95 **0.061 ms**）。 |
| **Wave 5** | `P-UI-CTX-1` → `P-UI-FLOW-1` → `P-UI-NAV-1` | **已完成** | 35%-30%-35% 双槽用量条、对称悬浮胶囊与 `ContextTab.tsx`；`seq` 有序 `TimelineStep` 与 `step_note`/`final_answer` 分离；`CardTargetType` 类型路由、父目录展开高亮、工作区外弹窗与隐藏 `额外` 标签页。 |
| **Wave 6** | `B-PET-1/2/3`, `B-UI-1`, `B-CSS-1`, `B-FORB-1` | **已完成** | `sanitizePetConfig` 保留 `scale`/`rotation`/`params`；`/api/pet/voice/service` 路由与实时动作/动作链分发、`Super` 热键；`#chatbar` + `/ws/agent/pet` 桥接；多屏动态 `workArea`；移除 `tokens.css` 重复 `.lunac-music__mini*` 规则并完成全量 `forbidden.md` 红线清理。 |
| **Wave 7** | 全量回归、红线扫描与交付报告 | **已完成** | 修复 `r4_user_writes_are_bounded_to_workspace_or_default` 规则名断言及 `red_team_11` P99（`2412 us` → **`67 us`**）；全量 7 个 Rust crate 与 `app-electron`（64 文件 / 722 测试）通过，0 warning。 |

---

## 2. 全量 Commit 与 Touch Scope 索引

按执行时间正序（分支 `feat/long-horizon-waves`，`a3fc603..HEAD`）：

| Commit | 波次 / 编号 | 摘要与主要 Touch Scope |
|---|---|---|
| `a3fc603` | Wave 0 / `A-R1-2` | `crates/lunac-core/src/security_ledger.rs` 改用 `resolve_agent_spawn` + `--agent` |
| `141aff6` | Wave 0 / `A-R1-3` | `installer-v3/src/lib.rs`、`app-electron/src/main/paths.ts` 移除过期 `agent.exe` 引用 |
| `1b6d0b2` | Wave 0 / `A-R2-1` | 停止写入旧版 `cache/logs/security-audit.jsonl` 镜像 |
| `7621916` | Wave 0 / `A-R3-1` | `log.rs` 将 `ensure_open` 与 `writeln!` 合并至单 `SINK` 锁 |
| `9214b8d` | Wave 0 / `A-R3-2` | AI 相关 HTTP 与 `/ws/{agent,terminal,market}` 路由归因至插件作用域 |
| `f7c84e0` | Wave 0 / `A-R3-3` | `PLUGIN_SCOPES` 严格白名单与 `error.log` 2 MiB 轮转 |
| `3507738` | Wave 0 Docs | 回填 `0.2`–`0.7` 状态与哈希 |
| `47ff4a0` | Wave 0 / `A-R1-1` | `lunac-daemon/Cargo.toml` 新增 `[profile.release]`（`opt-level="z"`, `lto=true`, `codegen-units=1`, `strip="none"`, `tree-sitter*` `opt-level=3`） |
| `5b6e430` | Wave 0 Test | 对齐 crash report 作用域断言与 `A-R3-3` 白名单 |
| `516cbf7` | Wave 0 Docs | 记录 `A-R1-1` 体积实测与路线图状态 |
| `5af6b37` | Wave 1 / `P-SANDBOX-1` | `core-agent/src/sandbox_win.rs`、`r4_preflight`、`r4-zones`、`SKILL.md` 与 `docs/forbidden.md` §禁用 1.1 |
| `f4cabae` | Wave 1 Docs | 回填 Wave 1 状态与哈希 |
| `4f85063` | Wave 2 / `P-CLEAN-1` | 三档主机确定性路由与冻结前缀 `ToolGateway` |
| `4997339` | Wave 2 Docs | 回填 Wave 2 状态与探针指标（里程碑标签 `sync/wave2-clean-sandbox`） |
| `79f3fae` | Wave 3 / `P-TERM-1` | `portable-pty`、UTF-8/GBK 增量解码、推送流、xterm 插件与 `ToolGateway` PTY 工具 |
| `549b242` | Wave 3 Docs | 回填 Wave 3 状态与哈希 |
| `811661f` | Wave 4 / `P-M4-DIFFUSE-1` | 有类型扩散激活、`VecIndexCache` LRU、ONNX 诊断透出与 `SemanticSearch` |
| `ea3d9c8` | Wave 4 Docs | 回填 Wave 4 状态与实测延迟 |
| `94c4cde` | Wave 5.1 / `P-UI-CTX-1` | 双槽用量条、对称悬浮胶囊与 `ContextTab.tsx` |
| `feda231` | Wave 5.1 Docs | 回填 Wave 5.1 完成状态 |
| `1c71116` | Wave 5.2 / `P-UI-FLOW-1` | `seq` 有序 `TimelineStep` 与 `step_note`/`final_answer` 分离 |
| `13edf86` | Wave 5.2 Docs | 回填 Wave 5.2 完成状态 |
| `21b9b32` | Wave 5.3 / `P-UI-NAV-1` | `CardTargetType` 路由、父目录展开高亮、工作区外弹窗与隐藏 `额外` 标签页 |
| `3679dc8` | Wave 5.3 Docs | 回填 Wave 5.3 完成状态 |
| `2def6b2` | Wave 6 / `B-PET-1` | `sanitizePetConfig` 保留 `scale`、`rotation` 与 `params` |
| `38d1fe9` | Wave 6 / `B-PET-2` | 新增 `/api/pet/voice/service`、实时动作派发与 `Super` 热键格式 |
| `aa69b0e` | Wave 6 / `B-PET-3` | 桌宠 `#chatbar` 与 `/ws/agent/pet` 主机事件桥接 |
| `3a23e5c` | Wave 6 / `B-UI-1` | 显示器/DPI 变更时动态重算桌宠 `workArea` |
| `e5902b1` | Wave 6 Docs | 回填 `B-PET-1/2/3` 与 `B-UI-1` |
| `322a06a` | Wave 6 / `B-CSS-1` | 清理 `tokens.css` 重复的 `.lunac-music__mini*` 规则 |
| `5f36e22` | Wave 6 / `B-FORB-1` | 修复样式、`PetConsole`、`MusicWindow`、`TuningWindow` 与 `Settings` 的 `forbidden.md` 违规项 |
| `080e5ca` | Wave 6 Docs | 回填 `B-CSS-1` 与 `B-FORB-1` |
| `8f7c1f8` | Wave 7 / Fix | 对齐 `crates/lunac-core/src/policy.rs` 默认工作区规则断言，并预计算 `r4-zones` 凭证键与 `Policy` 区域上下文使 Debug P99 降至 `67 us` |

---

## 3. 实机探针与量化对比表

| 探针项 | 基线 / 对照值 | 演进后实测值 | 变化幅度 / 门禁结论 |
|---|---|---|---|
| `lunac-daemon.exe` Release 体积 | `97,776,800 B`（`93.25 MB`） | `47,231,879 B`（`45.04 MB`） | **-51.7%**（达标） |
| `core-agent --probe-profiles`（`deepseek-v4.1`） | `DesktopFull`：48 tools / `15,326` tokens | `CleanCore`：6 tools / `270` prompt tokens / `1,105` first-turn tokens | 首轮 token **-92.8%**，`drift_count = 0` |
| M4 Release 检索门禁（28,124 chunks） | — | P50 **`2.68 ms`** / P95 **`3.12 ms`** / 扩散激活 P95 **`0.061 ms`** | 远优于延迟门禁 |
| `policy::tests::red_team_11`（Debug 模式） | `2,412 us`（超标） | **`67 us`** | **36x** 提速，稳居 `< 1,000 us` 门禁内 |
| `core-agent --version` 身份标识 | — | `agent 0.2.0 (lunac self-developed agent core, P1)` | 身份标识完整 |

---

## 4. 编译、单测与 `forbidden.md` 红线扫描实证

所有 Rust crate 均使用 `D:\cc\toolchains\mingw64\bin` 前置 `PATH` 与 `cargo test -j 1` 执行，**0 compilation warnings**：

| 模块 / 检查项 | 命令口径 | 实测结果 | 备注 |
|---|---|---|---|
| `crates/r4-zones` | `cargo test -j 1`（`8f7c1f8` 后重跑） | **15 passed, 0 failed, 0 ignored** | 含 Junction 逃逸、`$env:*` 与引号分词 |
| `crates/lunac-core` | `cargo test -j 1 -- --test-threads=1`（`8f7c1f8` 后重跑） | **1095 passed, 0 failed, 8 ignored** | `live_spawn_emits_stream_json` 等 8 项需本机产物而标记 ignore |
| `tuning-engine` | `cargo test -j 1` | **146 passed, 0 failed** | — |
| `indexer` | `cargo test -j 1 --all-features` | **51 passed, 0 failed, 1 ignored** | — |
| `installer-v3` | `cargo test -j 1` | **19 passed, 0 failed** | — |
| `lunac-daemon` | `cargo test -j 1` | **109 unit + 5 integration passed, 0 failed** | — |
| `core-agent` | `cargo test -j 1 -- --test-threads=1` | **693 passed, 0 failed, 7 ignored** | 含 `r4_`、`sandbox_win` 与 `ToolGateway` 门禁 |
| `app-electron` | `npm run typecheck` / `tsc -p tsconfig.main.json --noEmit` / `npx vitest run --no-file-parallelism`（`080e5ca` 后） | **0 type errors；64 files / 722 tests passed** | `8f7c1f8` 未改动 `app-electron` |
| `forbidden.md` 红线扫描 | 前端样式与 DOM/选择器静态扫描 | `select=0`, `scrollbar_std=0`, `webkit_scrollbar_rules=4`（仅全局 `tokens.css` 规则）, `music_scrollIntoView=0` | 无新增原生 `<select>` 与局部滚动条样式违规 |

---

## 5. 执行期偏差、降级与折中决策记录

1. **双轨并发 → Track A 单轨串行**：原计划 Track A / Track B 并行推进；在 Wave 0 末尾因 `A-R1-1` OpenCode CLI 进程树完工后僵尸滞留阻塞后续 `--standalone` 实例，用户指示暂停 Track B 并行，改由 Track A 单轨按序推进 Wave 1 → Wave 7，并启用全内联任务书与 60s 完工回收看门狗。
2. **`CONPTY_MUTE` 移除与 Windows 11 管道回退**：Wave 3 移除全局 `CONPTY_MUTE`，在支持原生 ConPTY 的环境中直接走 `portable-pty`；对受限/无交互句柄场景保留标准管道回退路径，并在 `tool_result` 尾部透明标注，不污染 System Prompt。
3. **`core-agent` 与 `lunac-core` 单测并发度约束**：部分测试涉及环境变量（`LUNAC_TOOL_PROFILE` 等）或临时工作区竞争，统一采用 `-- --test-threads=1` 串行运行以消除跨线程假阳性。
4. **`red_team_11` P99 根因修复而非放宽阈值**：在 Debug 模式下 `red_team_11` 原耗时 `2,412 us`，根因是每次 `Policy::evaluate` 重复构造 `r4_zones::Context`（含 4 次环境变量查询）并在 `credential_rule` 内重复执行 9 次 `canonicalize` 系统调用。通过在 `Context::new` 预计算凭证键、`Policy` 预缓存 `zones`/`default_key` 与有界（512 项）`canonical_cache` 并新增 `classify_canonical`，实测 Debug P99 降至 **`67 us`**，同时完整保留 `red_team_03` NTFS Junction 逃逸拦截语义。

---

## 6. 遗留风险与需 `Neon` 总指导裁决清单

1. **工作区原有未提交基线（Pre-existing Dirty Baseline）**：仓库中除本次 `feat/long-horizon-waves` 提交的 33 个 Wave 提交外，仍保留了一批执行前即存在的未提交改动（含 `app-electron` 若干音频/预览新文件、`crates/turn-journal/`、`lunac-daemon/state/`、`crates/lunac-core/src/global_audio.rs` 等）。执行全程严格遵守只 `git add` 本次波次文件而未干扰该基线；**请 Neon 裁决**后续合入 `main` 前是将基线拆分为独立前置提交还是先 `stash` 再合并 `feat/long-horizon-waves`。
2. **`tokens.css` 全局 `webkit_scrollbar_rules=4`**：红线扫描中 `app-electron` 局部样式已清零，仅全局 `tokens.css` 保留 4 条通用主题滚动条声明；**请确认**是否维持全局主题声明豁免。
3. **16 项 `#[ignore]` 集成测试（`lunac-core` 8 项 + `core-agent` 7 项 + `indexer` 1 项）**：涉及需要已打包的二进制产物或外部模型/实机句柄，后续发布流水线打包 `D:\Lunac-2` 后建议补充一轮 `--ignored` 实机冒烟。

---

## 7. 关键里程碑回滚锚点（Git Tag / Commit）

- **Wave 0 基线收敛完成**：`516cbf7`（`docs(wave0): record A-R1-1 commit and release size`）
- **Wave 1 沙箱对齐完成**：`f4cabae`（`docs(wave1): record P-SANDBOX-1 commit and verification`）
- **Wave 2 洁净路由里程碑（Tag）**：`sync/wave2-clean-sandbox` → `4997339`（`docs(wave2): record P-CLEAN-1 commit and probe metrics`）
- **Wave 3 终端 PTY 完成**：`549b242`（`docs(wave3): record P-TERM-1 commit and verification`）
- **Wave 4 语义扩散完成**：`ea3d9c8`（`docs(wave4): record P-M4-DIFFUSE-1 commit and verification`）
- **Wave 5 UI 演进完成**：`3679dc8`（`docs(wave5.3): record P-UI-NAV-1 commit and verification`）
- **Wave 6 桌宠与红线清零完成**：`080e5ca`（`docs(wave6): record B-CSS-1 and B-FORB-1 commits and verification`）
- **Wave 7 最终代码收敛**：`8f7c1f8`（`fix(wave7): align default-workspace policy test and precompute r4-zones/policy paths for <1ms P99`）
