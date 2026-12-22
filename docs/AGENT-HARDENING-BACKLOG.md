# Lunac Agent 工程化根治待办清单（交付主对话执行）

> **目标**：抛开底层模型上限，用确定性工程门禁 + 真实运行态冒烟 + 结构减负，根治当前 Agent 在独立运行时的三大系统性短板（跨层漏环、单测覆盖不到的运行态假交付、模糊需求叠补丁）以及两处暗伤（自身巨石文件、长任务不可观测）。
> **实施原则**：遵循 [`docs/COMMANDER-PLAYBOOK.md`](file:///D:/cc/lunac-master/docs/COMMANDER-PLAYBOOK.md) 与 [`docs/forbidden.md`](file:///D:/cc/lunac-master/docs/forbidden.md)；不新增冗余工具，专注收口与防回归。

---

## P0｜方案 1：全链路静态闭环门禁（升级 `core-agent/src/quality_gates.rs`）

在现有 4 项静态检查（TSX↔CSS、forbidden、Preload↔IPC、UI 提醒）基础上，新增 3 条零模型成本的确定性检查：

- [x] **G1-1 `route-consumer-closure`（Blocking）**
  - **范围**：`lunac-daemon/src/routes/*.rs`、`crates/lunac-core/src/*.rs`
  - **规则**：检测到改动新增或修改 `/api/...` 路由路径时，静态扫描 `app-electron/src/`（排除 `tests/`）是否至少存在 1 处真实调用；无消费者直接拦截收口并列出孤儿路由。
  - **根治问题**：防止再次出现「后端写了 `/api/pet/proactive/drain` + 单测全绿，但前端/主进程无人调用」。
  - **验收**：`cargo test -j 1 -p core-agent quality_gates` 新增孤儿路由拦截与正常放行两条单测。

- [x] **G1-2 `ps1-and-bom-gate`（Blocking）**
  - **范围**：`scripts/*.ps1`、以及在 `.ts` / `.rs` 中构造 PowerShell 脚本字符串的函数（如 `hotUpdate.ts`）
  - **规则**：
    1. 禁止向 Node/Rust 读取的 JSON 写入处使用 PowerShell 5.1 `Set-Content -Encoding UTF8`（必须用无 BOM UTF-8）；
    2. 禁止生成的 PowerShell 脚本块内出现 `^\s*//` C 风格注释；
    3. 修改 `.ps1` 文件时自动跑 PowerShell `[System.Management.Automation.Language.Parser]::ParseFile` 校验零语法错误。
  - **根治问题**：彻底杜绝 UTF-8 BOM 导致 `current.json` 静默回退与换壳脚本语法错。
  - **验收**：单测覆盖 BOM 写入拦截、`//` 注释拦截、合法无 BOM 放行。

- [x] **G1-3 `single-owner-ipc`（Warning → 渐进 Blocking）**
  - **范围**：`app-electron/src/renderer/**/*.tsx`
  - **规则**：扫描同一组件内是否存在 ≥2 个 `useEffect` 同时调用同一宿主窗口副作用 IPC（如 `resizeLauncher`、`setBounds`、`setAlwaysOnTop`），命中即告警并要求收口为单一调度函数。
  - **根治问题**：防止窗口尺寸/布局继续靠叠加互搏 `useEffect` 打地鼠。
  - **验收**：单测验证多 `useEffect` 命中告警、单调度入口放行。

---

## P0｜方案 2：双层真实运行态冒烟焊入 Agent 收口流程

让 Agent **必须过真实运行态检查才能宣布完成**，不再凭 jsdom 单测绿灯交差：

- [x] **G2-1 L1 运行态冒烟自动接入 `core-agent` 收口钩子**
  - **范围**：`core-agent/src/hooks.rs` / `core-agent/src/lib.rs`、`app-electron/scripts/smoke-runtime.mjs`
  - **规则**：当本轮改动涉及 `app-electron/`、`crates/`、`lunac-daemon/` 或 `scripts/hot-deploy.ps1` 时，收口门禁强制自动执行 `npm run check:runtime-smoke`（无 BOM 清单 + 资源完整 + 隔离端口 `lunac-daemon.exe` 真实 HTTP 闭环）；失败直接打回模型修复。
  - **验收**：在 `core-agent` 单测与实机跑一次 `--agent` 验证失败拦截与通过放行。

- [x] **G2-2 L2 真 Electron 窗口级 UI 冒烟脚本（`scripts/smoke-electron-ui.mjs` + `npm run check:electron-smoke`）**
  - **范围**：新建 `app-electron/scripts/smoke-electron-ui.mjs`，登记到 `app-electron/package.json`
  - **规则**：在隔离临时 `LUNAC_DATA_DIR` 下真实拉起 Electron（绝不触碰用户正在运行的 `D:\Lunac\Lunac.exe`），自动验证 3 条高危真机路径：
    1. 实际加载的 renderer URL 命中 `current.json` 指定版本（抓静默回退 `app.asar`）；
    2. Launcher 窗口模拟 `setBounds` 拖大后等待 `500ms`，断言 `getBounds()` 未被弹回原尺寸（抓回弹）；
    3. 打开 Pet 透明窗依次触发 `say` + `collabOverlay` + `context-menu`，断言 `render-process-gone === 0`（抓 DWM 闪退）。
  - **验收**：本地实机跑通 `npm run check:electron-smoke` 全绿退出 `0`。

---

## P1｜方案 3：Harness 层写前契约门禁与规范自动注入

- [x] **G3-1 将 `COMMANDER-PLAYBOOK.md` 核心铁律注入 `core-agent` 固定系统提示词**
  - **范围**：`core-agent/src/prompt_layout.rs` / `core-agent/src/lib.rs`
  - **规则**：把 [`docs/COMMANDER-PLAYBOOK.md`](file:///D:/cc/lunac-master/docs/COMMANDER-PLAYBOOK.md) 中的核心不变量（四端闭环、DWM 安全红线、无 BOM UTF-8、单调度源、禁止强杀运行态）压缩成稳定摘要写入固定前缀，确保力工脱离大脑独立运行时也能自动生效。
  - **验收**：`prompt_layout` 单测断言前缀包含关键铁律且不破坏 `FrozenPrefix` 缓存稳定性。

- [x] **G3-2 跨层 / 复杂任务「写前 4 行契约」硬门禁**
  - **范围**：`core-agent/src/quality_gates.rs`、`core-agent/src/harness.rs`
  - **规则**：扩展现有 `Intent Convergence Gate`——当任务包含「重构 / 根治 / 闪退 / 闪烁 / 体验」或本轮准备同时修改跨层目录（`main/` + `renderer/` 或 `crates/`）时，在允许首次 `ApplyPatch` / `Write` 之前，强制要求先输出 4 行结构化契约：① 整条调用链端点 ② 单一状态源/不变量 ③ 改动边界文件 ④ 运行态验证命令。
  - **验收**：单测覆盖跨层未先出契约被提示/拦截、出完契约后放行。

---

## P2｜两处辅助暗伤收口（提升长任务稳定性与自举成功率）

- [x] **G4-1 长任务卡死早停 + 阶段进度摘要**
  - **范围**：`core-agent/src/harness.rs`、`core-agent/src/telemetry.rs`
  - **规则**：
    1. 同一编译/测试报错连续重复 2 次未消除、或连续 6 轮只读无任何写操作/新结论时，自动触发早停并输出阻塞摘要（不再空转 15–20 分钟）；
    2. 每完成一个阶段（读完/改完/测完）向 stderr/journal 打一行结构化阶段进度，方便外层观测。
  - **验收**：`harness` 单测覆盖重复报错早停与只读空转早停。

- [x] **G4-2 核心巨石文件安全切片**（已完成 `WindowRouter.tsx`：`SettingsHost`、`PluginHost`、`LauncherHost`，累计 `-997` 行；`host.html` 与 `core-agent/src/lib.rs` 后续按需续切）
  - **前端/桌宠侧**（主对话 Step 5 顺延）：继续拆分 `WindowRouter.tsx`（4600 行）、`crates/lunac-core/src/pet/host.html`（5400 行）、`PetConsole.tsx`（2700 行）。
  - **Agent 自身侧**（为后续自举铺路）：将 `core-agent/src/lib.rs`（1.05 MB）、`tools.rs`（782 KB）、`compaction.rs`（276 KB）按职责拆分为内聚子模块，单文件逐步压到可完整读懂的尺度。
  - **验收**：每批切片零行为回归，`cargo test` / `vitest` 全绿。

---

## P1｜音乐插件最大响度重构与调音分页解耦（对齐 Spotify 满格响度）

- [x] **M-1 与调音分页彻底解耦（消除双重 DSP 与负 Preamp 衰减）**
  - **范围**：`crates/lunac-core/src/player.rs`、`lunac-daemon/src/routes/music.rs`
  - **规则**：本地音乐播放器默认走独立直通输出链 `Decoder → MusicLoudnessStage → Output`，不再默认串联内嵌 `TuningSource`（避免全局 DSP 模式下本地音乐被内嵌链 + 虚拟声卡全局链连砍两刀，也避免调音页负 `PREAMP` 拉低音乐插件最大音量）。如需保留「跟随调音 EQ」可选项，默认关闭且在全局模式开启时强制旁路内嵌链。

- [x] **M-2 响度平衡改用「Spotify 响亮标准（-11 LUFS）+ 只抬弱不压强」**
  - **范围**：`app-electron/src/renderer/windows/plugins/localLoudness.ts`、`crates/lunac-core/src/player.rs`
  - **规则**：
    1. 默认响度目标从 `-14 LUFS` 提到 **`-11 LUFS`**（对齐 Spotify Loud 档，+3 dB）；
    2. 对本身 ≥ `-11 LUFS` 的现代曲目**不再往下砍增益（保持 ≥ `1.0`）**，仅靠后级限幅保护峰值；
    3. 弱音最大正向补偿从 `+12 dB`（×4.0）放宽到 **`+16 dB`（×6.3）**。

- [x] **M-3 音量条满档推力与透明包络限幅器升级**
  - **范围**：`crates/lunac-core/src/player.rs`
  - **规则**：
    1. 保持二次感知曲线，满档 `VOLUME_MAX_GAIN` 从 `2.0`（`+6 dB`）提升至 **`3.16`（`+10 dB`）**，出厂默认滑块位置调整为 `0.56`（`3.16 × 0.56² ≈ 1.0`，默认仍是 0 dB，56%–100% 全部是高响度推力区）；
    2. 将限幅软膝从 `0.7`（`-3.1 dB`）抬高至 **`0.85`（`-1.4 dB`）**、上限从 `0.89125`（`-1 dBTP`）微调至 **`0.95`（`-0.45 dBTP`）**，并改用轻量包络峰值限幅（攻击 3–5ms / 释放 80–120ms）替代纯瞬时 `tanh`，做到满格足够响、通透且零削波爆音。
  - **验收**：`cargo test -j 1 -p lunac_core --lib player` 与 `localLoudness` 单测全绿；实机 AB 对比 Spotify 100% 音量，且调整调音页 `PREAMP` / 开关全局模式不影响本地音乐最大响度。

---

## 推荐执行顺序（主对话接手后）

1. **第一批（P0 核心闭环）**：`G1-1` + `G1-2` + `G1-3`（升级 `quality_gates.rs` 并补全单测）
2. **第二批（P0 运行态硬验收）**：`G2-1` + `G2-2`（焊入 `smoke-runtime` 钩子 + 新增 `smoke-electron-ui.mjs` 并实机跑通）
3. **第三批（P1 音乐响度与调音解耦）**：`M-1` + `M-2` + `M-3`（解耦 `TuningSource`、`-11 LUFS` 只抬弱不压强、`+10 dB` 满档推力与透明包络限幅）
4. **第四批（P1 契约与提示词）**：`G3-1` + `G3-2`（注入 Playbook 铁律 + 写前契约门禁）
5. **第五批（P2 稳定性与减负）**：`G4-1`（卡死早停 + 进度摘要）→ `G4-2`（巨石文件分批切片）
