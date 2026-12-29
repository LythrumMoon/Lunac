# Lunac v3 Master Specification & Engineering Handbook

> **Single Source of Truth for Lunac v3** (Electron + Rust Daemon + Core Agent + Tuning Engine + Single-EXE WebView2 Installer).
> Read this file first in any new conversation. Hard redlines live in [`forbidden.md`](./forbidden.md); long-term cognitive architecture lives in [`unified-mind-architecture.md`](./unified-mind-architecture.md).

---

## 1. Architecture & Source Roots

| Directory | Role | Runtime / Artifacts |
|---|---|---|
| `app-electron/` | Desktop shell & React/TypeScript renderer (Launcher, AI Assistant, Preview Workspace, Embedded v2 AI Settings, Music Turntable, Peace Pro Tuning Console, Pet) | `Lunac.exe` (Electron 33 + Vite 6 + React 19) |
| `lunac-daemon/` | Loopback HTTP/WebSocket daemon wrapping `lunac-core` (chat, models, tools, skills, usage, mind, terminal PTY, computer-use, music, tuning) | `resources/lunac-daemon.exe` |
| `crates/lunac-core/` | Shared Rust domain logic (config, agent orchestration, SQLite history, `mind.db` cognitive graph, change review, usage/cost, tuning control plane, terminal, computer-use) | Rust library crate |
| `core-agent/` | Standalone self-developed AI agent engine (`stream-json` protocol, compaction, loop guard, `coding_core` 17-tool profile, bounded tool-JSON truncation self-recovery, 6144-token compaction summary cap, `reqwest` error-source chain logging, live `chat.db` session persistence) | `resources/agent.exe` |
| `tuning-engine/` | Zero-dependency RBJ Biquad + 1st-order DSP engine (10 filter kinds, graphic EQ, delay, channel copy, IR convolution, per-channel `if_else`) plus Phase 2 stereo chain (Balance/Damping, fractional Stereo Delay, Jan Meier / Chu Moy Crossfeed, Mid-Side Stereo Width, Auto Preamp limiter, live Peak/RMS meter, Equalizer APO / AutoEQ `.txt` import/export) | Rust library crate |
| `installer-v3/` | Frameless Rust + WebView2 standalone single-file SFX installer (5-page wizard, startup auto-discovery with path locking, native Windows `IFileOpenDialog`, `CREATE_NO_WINDOW` for every helper process, embedded `WebView2Loader.dll`, appended `payload.zip`, custom dark scrollbar) | `Lunac-<ver>-win-x64-installer.exe` |
| `scripts/` | Build & release pipeline (`build-release-v3.ps1`, **strictly 100% ASCII-only** for Windows PowerShell 5.1) | PowerShell scripts |

### Portable 5-Bucket Data Layout (CMD-091)
All runtime data lives under `<install-root>` (no hidden `%APPDATA%` scatter):
- `config/` — User configs (`ai.json`, `personas.json`, `tuning.json`, `tuning/presets/`, `pricing.json`, `settings.json`). **Never overwritten on upgrade.**
- `data/` — Persistent business data (`history/`, `mind.db`, `usage/`, `memory/`).
- `cache/` — Ephemeral caches (app index, clipboard DIB images `cache/media/clipboard/*.bmp`, thumbnails).
- `state/` — Runtime state (`checkpoints/`, `pending-install.json`, window bounds).
- `extensions/` — Installed CapabilityPacks (`abi: 3`), local skills, and user tools.
- `resources/` — Bundled binaries (`lunac-daemon.exe`, `agent.exe`, `pet/host.html`, assets).

---

## 2. Hard Redlines & Operational Rules

1. **Production Data Protection**: NEVER read, write, or modify `D:\Lunac\config\ai.json` or any production data under `D:\Lunac\`. Real-machine test installs target `D:\Lunac-2` only.
2. **Zero Emojis**: Never put emojis in UI labels, buttons, code, comments, docs, or commit messages. Use inline SVG icons or clean text.
3. **PowerShell 5.1 Hygiene**: All `.ps1` build scripts (especially `scripts/build-release-v3.ps1`) MUST stay **100% ASCII-only** (PS 5.1 decodes BOM-less UTF-8 as GBK). Never use `&&` / `||` in PS 5.1.
4. **Security & Approval Invariants**:
   - Never claim OS-level sandboxing; Lunac enforces policy boundaries (approval tiers, workspace lock, `CMD_BLACKLIST`).
   - Dangerous commands always require explicit confirmation regardless of approval tier.
   - Never log raw API keys or credentials (mask to last 4 chars).
5. **Prefix-Cache Invariants**:
   - Keep system prompt static, tool definitions sorted by name, and skills sorted by key.
   - Refresh long-term memory snapshot **only** on real compaction boundaries (`prefix_reset_this_round`), never on pure `Elide`.
   - Every path appending into `history` must enforce a strict token/byte budget.
6. **Single Source of Truth**:
   - Tuning filters/presets/curve come from `lunac_core::tuning` via `/api/tuning/*`.
   - Model list & active model live in `config/ai.json` (never `localStorage`).
   - Built-in tool list (37 tools) comes from the backend registry.
7. **Windows PE Identity**:
   - `Lunac.exe` is patched offline via `resedit` (`after-pack.js`) with multi-res `icon.ico` + `FileDescription="Lunac"`.
   - `installer-v3`, `lunac-daemon`, and `core-agent` embed `icon.ico` + `VERSIONINFO` via GNU `windres` in `build.rs`.
   - `installer-v3` must have **zero** PE import dependency on `WebView2Loader.dll` (embedded via `include_bytes!`, extracted to `%TEMP%\lunac-installer-v3\` and loaded with `LoadLibraryW`).
8. **UI Copy & Placeholder Hygiene (Hard Redline)**:
   - NEVER hardcode the user's personal local filenames, local drive paths, or test asset names (e.g. `ui狐狸 1.png`) into UI placeholders, labels, or production source code.
   - NEVER clutter settings/console panels with verbose multi-line developer explanations of internal mechanics (such as spring-damper physics or CSS 9-slice internals). Keep UI self-explanatory with concise labels only.

---

## 3. UI & Module Specifications (Current Baseline)

### Launcher & Mascot
- Two-stage `Esc` (clear query -> hide window), real `/api/core/icon` app icons without path subtitle clutter, full Pinyin fuzzy search, double-click detailed search split view, silent deduplicated clipboard paste, auto-hide on plugin/app/file launch, recency top-4 + fixed AI/Web entries, right-click menu.
- 0-gap unified 4-corner left Paste Drawer aligned to results bottom with trash-icon clear.
- `CatMascot` L8 biological rhythm: calm 2.8s/3.6s frame cadence, 20-35s idle 70/20/10 transitions, 8-12s typing ear perk, 90s sleep + 20s cycle.

### AI Assistant, Preview Workspace & Embedded v2 AI Settings
- **Window & Shell**: Default `2000 x 1150` (clamped to 92% of display workArea), `250px` left conversation rail, functional Pin / Minimize / Close header controls, `+ 添加项目` workspace binder in sidebar top-right, slim context usage bar directly beneath composer, right-edge vertical pull-tab stack (`搜索` / `侧对话` / `预览`).
- **Conversation Stream**: Pure inline Antigravity-style Todo rendered directly in the message stream (no separate panel); multi-page `ApprovalDock` with allow-all / deny-all and per-item always-allow; iOS-style top notification banners that never repeat the same content and stay synced with the top-left status capsule; `SessionSidebar` distinguishes Running / Idle sessions; zero-copy `webUtils.getPathForFile` attachments rendered above the user bubble with in-chat image lightbox, file preview tabs and `打开文件目录`.
- **Preview Workspace**: Tree toggle icon in leftmost preview tab-bar slot (no animation, active highlight), seamless 4px mouse drag-resize tree (`180-420px`), 2-tab `会话` / `全部文件` switcher over the v2 file tree, Trae-style diff scrollbar, lifecycle-managed placeholder `工作区` tab (single unique instance), unique `计算机会话` tab, bottom `新建对话 / AI 设置` footer mirrored in both chat sidebar and preview tree, deduplicated terminal entry with multi-terminal tabs (`终端 1`, `终端 2`, `+`) & full English/Chinese IME input, real Computer Use tool session panel (`/api/computer-use/*`).
- **File Manager**: Standalone custom `1400 x 750` tabbed window; `FilePickerModal` selects through Explorer, context menu on entries, and a `PERMISSION_DENIED` native fallback when the shell refuses.
- **Embedded v2 AI Settings (`← 返回  AI 设置`)**: Opens in-window without unmounting chat state; v2 lightweight section-bar aesthetic (no heavy boxed category cards); standalone centered `+ 新增模型` modal with 10 mainstream provider/model presets, CLI/cURL/JSON command import, and live `POST /api/ai/models/test` connectivity probe; all 6 tabs (`模型`, `工具`, `能力与技能`, `人格`, `用量与成本`, `认知与演进`) wired to real daemon endpoints.

### Music Plugin & Peace Pro Tuning Console
- **Visual Language**: Obsidian Frosted Glass + Brushed Moonlight Silver + Muted Slate Moon-Silver-Blue (`#7f93aa` / `#9bb0c7`), custom background wallpaper passthrough + ripple click effects.
- **Turntable (`本地`)**: Left-shifted vinyl + brushed-silver tonearm (`~8.4%` left inset = `85px` at `1015px`), CNC brushed-silver 5% spindle, 30% cover editor, 65% liner-notes toggle, clockwise `rotate(30deg)` tonearm drop landing on 4:30-5 o'clock outer groove, left-to-right stacked top vinyls, widened liner-notes playlist, and default Now Playing + Lyrics panel when playlist is collapsed. Unified Pin/Min/Close header (`本地 | 调音 | Spotify`) and layered moonlight-silver/slate-blue floating console bar.
- **Tuning (`调音`)**: Peace Equalizer-inspired Pro Parametric EQ (no A/B blind test) backed by real `lunac_core::tuning` (`/api/tuning/*`): master Preamp/Bass/Treble + DSP power toggle, preset sidebar, 10-band parametric matrix (Hz / vertical fader / dB / Q / 10 RBJ filter-kind SVG picker / per-band power), interactive 240-point logarithmic SVG frequency response graph, and metallic-knob Effects Panel (delay knob, IR `.wav` convolution, L/R channel-copy matrix). Phase 2 (`tuning-engine`) adds Balance / L-R Damping, fractional Stereo Delay, Jan Meier / Chu Moy Crossfeed, Mid-Side Stereo Width, Auto Preamp limiter, a live Peak/RMS meter, and Equalizer APO / AutoEQ `.txt` import/export.
- **Convert & Pet Console**: File conversion plugin and the `pet-console` plugin window follow the same shell conventions (unified Pin/Min/Close header, zero emoji labels).

### Installer v3 Flow
- **5-page wizard**: welcome/detection, install location, component selection, options, progress/summary. Startup auto-discovery scans logical drives plus `%LOCALAPPDATA%` and, on a hit, locks the install root so the wizard opens on "覆盖更新".
- Native Windows `IFileOpenDialog` (`FOS_PICKFOLDERS`) for folder selection; all spawned helper processes use `CREATE_NO_WINDOW`.

---

## 4. Build, Test & Agent Workflow

### Standard Verification Commands
- **Frontend typecheck**: `cd app-electron; npm run typecheck`
- **Frontend tests (memory-safe)**: `cd app-electron; npx vitest run --maxWorkers=2`
- **Daemon tests**: `cd lunac-daemon; cargo test`
- **Installer tests**: `cd installer-v3; cargo test`
- **Core-agent tests**: `cd core-agent; cargo test`
- **Full single-exe release build**: `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-release-v3.ps1`

### OpenCode CLI Delegation Pattern
When delegating implementation batches to local OpenCode CLI:
```powershell
$cli = "C:\Users\15242\AppData\Roaming\ai.opencode.desktop\cli\2.4.3-x64\opencode-cli.exe"
"" | & $cli run --standalone --auto -m "opencode-go/deepseek-v4.1-flash" --title "<title>" "<prompt>"
```
Always pipe `"" |` to close stdin with EOF in non-TTY PowerShell, and pass `--standalone` to avoid OpenCode Desktop's server lock.

---

## 5. Active Backlog (Next Phase)

1. **Hands-On E2E UX & Backend Audit**: Drive the live AI Assistant UI via browser subagent against a sandboxed daemon (`D:\Lunac-2`), run real agent tasks, and produce a dual frontend/backend optimization pass.
2. **Tuning Engine Phase 2 DSP** (`tuning-engine` + `lunac-core`): implemented and shipping — Stereo Balance & L/R Damping, fractional Stereo Delay, Jan Meier / Chu Moy Crossfeed, Mid-Side Stereo Width, live Peak/RMS meter, Auto Preamp limiter, Equalizer APO / AutoEQ `.txt` import/export. Remaining item:
   - Multi-device automatic profile switching (WASAPI / APO)
3. **Unified Mind & Hands Evolution**: See [`unified-mind-architecture.md`](./unified-mind-architecture.md) for Stage 1-5 milestones.
4. **Agent 统一内核与防空转重构**（AI 插件打磨优先）：
   - 合并 `CleanCore` / `HeavyCore` 为单一 12 工具 Frozen Prefix 核心 + `ToolGateway(op="search")` 按需延迟加载，删除左上角 `.lunac-core-mode-pill` 模式切换胶囊。
   - 用 **65% 高水位线批量压缩** 替代 `FOLD_KEEP_RECENT_MSGS = 24` 滚动折叠，修复 KV-Cache 1:1 击穿。
   - 落地 **2 级硬性只读防空转闸门** 与 `Grep` 按文件命中分布汇总表，遏制百步级只读空转。
5. **桌宠模型显示窗前端创意升级**（排在 AI 插件打磨之后；先全量原型实测前端观感后再做取舍，严格零 Emoji、纯线性 SVG）：
   - **视线牵引 + 弧形光丝指认**：Live2D `ParamEyeBallX/Y` + `ParamAngleX/Y` 转向屏幕目标，联动 `collabOverlay.ts` 绘制 ~1.2s 虚线光丝与一键动作胶囊。
   - **无框呼吸字幕 ↔ 毛玻璃对话卡片双态切换**：日常低侵入字幕提示，交互时平滑展开为毛玻璃卡片。
   - **屏幕边缘磁吸潜行（Peek Mode）**：闲置时半身（~40px）贴边潜伏，悬停或触发主动反应时探身。
   - **环绕角色的线性 SVG 微交互轮盘（Radial Wheel）+ 呼吸声波状态光带**：环绕触发高频操作，光带实时反馈倾听/思考/播报状态。
   - **全桌面生态氛围共鸣**：零额外模型开销，联动音乐频谱节拍、AI 长任务/下载完成通知与深夜提醒。
6. **Telegram 插件后端接入**（复用现有 552 行 `TelegramWindow.tsx` 骨架，保留 `noforwards` 硬边界、系统代理与全局下载中心/音乐插件联动）：
   - **路线 A — Bot API（`@BotFather`，免 `api_id/api_hash`）**：手机远程指令控 Lunac、任务通知推送、转发文件/音频给 Bot 自动归档下载。
   - **路线 B — 独立隔离 `<webview>` 封装 Telegram Web K/A（免 `api_id/api_hash`）**：直接登录 `web.telegram.org/k/`，天然复用 Lunac 代理与 `will-download` 统一下载中心。
   - **路线 C — Rust `grammers` MTProto（需个人 `api_id/api_hash`）**：待凭据就绪后补全全频道检索、后台静默拉取与音视频直连音乐插件。
7. **AI 插件体验与全生态创新波次（Arena → R1 → R2 → R3 → 生态中枢）**：
   - **双模型同题对照（Arena Split Mode）+ 可视化分支时间线（Branch Mini-Map）**：同一提问并发双模型流式左右对照、点选胜出侧继续聊；侧栏/会话支持父子分支树指示器。
   - **批次 R1（对话流高对比重构 + 现代终端卡片 + PowerShell UTF-8 防乱码）**：清除残留 `HeavyCore` 徽章与空占位 `v`；正文提至 `14.5px / 1.72` 高对比暖白与壁纸磨砂护盾；命令输出默认纯文本/ANSI 不乱套代码高亮；Rust 侧强制 PowerShell UTF-8 消除 `鉁?` 乱码。
   - **批次 R2（语音 8 线程高速下载 + 16 GiB 解压 + Edge TTS + 桌宠控制台三分页重构）**：`POST /api/pet/voice/download` 接入 `download_hub` 8 线程分段断点续传与直连/镜像切换，放宽解压上限至 `16 GiB`，支持本地 zip 导入与 Edge TTS 零下载直通；重构「主动」「语音」「人格」三分页并把热键持久化归位「热键」页。
   - **批次 R3（桌宠 5 点创意原型 + Skydive 直接可用闭环）**：落地视线牵引+光丝指认、无框呼吸字幕双态、边缘磁吸潜行、线性 SVG 环绕轮盘+声波光带、桌面生态氛围共鸣；打通 `@当前窗口` / 轮盘「看屏幕」→ `visionModelId` 视觉模型槽位 → 光丝圈选与 `ComputerUse` 运行态条。
   - **跨插件自然语言编排 + 语音对讲 + `/命令` 工作流编排器**：统一网关原生调用音乐/调音/桌宠/下载中心；输入框线性麦克风按住说话；`/` 命令面板支持自定义参数槽位与一键沉淀。
   - **长期记忆与主动感知**：对话内「引用记忆」可悬停/修正/遗忘微徽章、私人本地资料库（Drop-to-Index 知识空间抽屉）、低功耗主动巡检与每日简报（Watchers & Digest）。
   - **日常高频质感**：动态桌面欢迎台（感知剪贴板/最近下载/活跃工作区）、侧栏全文搜索与星标置顶、回答一键导出（`.md` / `.html` / `.doc` / 打印 PDF / 精美长图）。
8. **软件方向：具身化实时认知内核、Skydive × 桌宠活体主动反应与轻量化裁剪演进（Embodied Runtime & Lite Profile）**：
   - **防云端缓存击穿的双层数据结构约束（≥ 97% Prompt Cache 红线）**：严格区分**本地可变状态板（Rust 内存 Latest-wins，高频刷新，0 云端开销）**与**云端只增上下文（Append-Only 三段式）**——段 1 永久冻结前缀（严禁放 `now()` 时间戳或可变状态）、段 2 仅在跨阈值/完成/中断时于末尾追加极短 `[Delta]`、段 3 沿用 65% 高水位线批量坍缩；高优中断采用「截断半句 + 末尾追加 `[Interrupt Delta]`」重发，确保前序数万 Token 缓存全额命中。
   - **Skydive × 桌宠活体主动反应试点（第一落地试验田）**：打通现有已建好但彼此孤立的三块底座（`crates/lunac-core/src/screen_diff.rs` 零空闲 `64×36` 灰度差分与 `dirty_roi`、`pet_proactive.rs` 主动反应引擎、`app-electron/src/main/collabOverlay.ts` 零空闲透明覆层），从“机械倒计时+静态模板”升级为四段式活体闭环：
     1. *连续观察窗（本地 0 Token）*：由前台窗口切换、键鼠节奏、离散业务事件与 `PerceptionGate` 门控驱动，在 Rust 内存维护 15–30 分钟滑动行为状态板（停留分布、切屏频次、活跃/停顿趋势、脏区 ROI）；
     2. *内部情感状态调制*：维护低维连续倾向变量（关心度、好奇度、勿扰度），随行为轨迹演化并在趋势转折点（如久坐刚停手、反复报错切屏、深夜收尾）触发；全屏/高频输入/隐私窗口自动拉满勿扰并毫秒静默撤回；
     3. *双轨保缓存表达*：低波动走 0 Token 视线微动作；跨情感阈值时向桌宠隔离会话末尾追加极短时段摘要 Delta（必要时仅附带局部 `dirty_roi` 裁剪图），产出「情感口语 + Live2D 表情动作 + 可选圈选点」；
     4. *空间与视线联动*：Live2D `ParamEyeBallX/Y` + `ParamAngleX/Y` 先转向 `dirty_roi`，再按需唤醒 `collabOverlay.ts` 展示 1.5s 柔和圈选（结束立即 `hide()` 保持 0% GPU），实现真正有温度、不打扰的活体陪伴。
   - **多速率信号量化与异步并发通路**：借鉴「信号与系统 / DSP」多速率范式，在 `lunac-daemon` 侧构建轻量前置信号量化层（抗混叠滤波、频域/包络特征、噪声方差与置信度透传），将高频反射、中频状态估计与低频语义规划拆为独立异步通路；未来端侧自控推理引擎（vLLM / Mini-SGLang）可进一步演进至 `AsyncLLM` / KV-Forking 连续内存视图。
   - **编译期 Feature 裁剪与「阉割 / 边缘网关版」取舍红线**：通过 Rust Cargo `features` 将 `lunac-daemon` 解耦为「不可砍核心脊柱（异步事件总线 + 时间戳状态板 + 工具/硬件动作网关 + 安全护栏 + 轻量 KV/SQLite + 内部状态向量）」与「可按需裁剪能力包（桌面 GUI / Live2D / Tree-sitter 代码索引 / 3 GB 本地 GPT-SoVITS / 重型图谱检索）」，支持一键编出几 MB 级无头边缘网关形态。

---

## 6. Vibe Coding 经验路线与工程沉淀

### 六条核心经验
1. **先拆巨石再派发**：超长单文件（如数千行 HTML/TSX）极易让轻量执行模型顾此失彼；模块边界越清晰，独立一次成功率越高。
2. **静态通过 ≠ 运行正常**：`typecheck` / `vitest` 只能兜底编译与局部逻辑，必须配套真实 Electron/daemon 冒烟自检（热包加载、接口实测、无进程崩溃）。
3. **大脑控架构，力工跑闭环**：方案权衡、契约边界与验收标准由强推理模型定死，再按小批次明确验收条件派发执行，避免反复返工消耗精力。
4. **Agent 性能优先治本**：优先保证 Prompt 前缀冻结（保缓存命中）、硬性只读步数闸门与精准工具输出，远比堆砌工具数量更有效。
5. **交互创意先做实机原型再取舍**：视觉与手感难以靠文字脑补，复杂前端创意先最小原型跑起来看真实效果再裁剪。
6. **文档即单一事实源**：踩过的坑、硬红线与待办统一归档进 `docs/`，防止跨会话遗忘和重复踩坑。

### 普适性铁律（阶段 0 追加）
- **核心引擎普适性**：`core-agent` / `indexer` / `lunac-core` 零项目特例硬编码；所有仓库特定规则通过 `.gitignore` / `AGENTS.md` / `.lunac/gates.json` 外部注入。
- **多语言与未知文件优雅降级**：AST / 符号大纲工具遇到不支持的语言、内嵌脚本或超长文件时，平滑降级至轻量通用大纲，严禁报错卡死。
- **高内聚拆分与双轨巨石评测**：新增模块单文件 ≤ 1,000 行；任何 Agent 核心引擎改动必须通过「本仓 + 外部异构项目」双轨巨石实战评测（T1–T5）。

### 单仓统一 Workspace 架构基线
- 根部 `Cargo.toml` 为唯一 workspace 根，9 个成员（`lunac-daemon` / `core-agent` / `indexer` / `tuning-engine` / `crates/lunac-core` / `crates/lunac-pet` / `crates/lunac-audio` / `crates/r4-zones` / `crates/turn-journal`）共用一份根 `Cargo.lock`；`installer-v3` 以 `exclude` 单独留在外面。
- 所有 `[profile.*]`（`opt-level = "z"` / `lto = "thin"` / `codegen-units = 1` / `strip = "none"` 与 tree-sitter、tuning-engine 的 `opt-level = 3` 加速包）只在根部声明，成员包内不再重复，避免 `profiles for the non root package will be ignored` 告警。
- 成员构建一律走根 manifest：`cargo build --manifest-path <repoRoot>\Cargo.toml -p <member> --release`（`scripts/hot-deploy.ps1` 的增量重编已对齐，`CARGO_TARGET_DIR` 仍复用 `lunac-daemon\target`）。

### 五步闭环工作流
`1. 澄清目标与硬边界` → `2. 切分最小可验证批次` → `3. 派发实现 + 静态/单测` → `4. 真实运行态冒烟与实机体验` → `5. 经验与待办回写 docs/`

### 个人演进路线
- **阶段 1（提效）**：用 AI 写单文件与修局部 Bug。
- **阶段 2（工程化）**：建立文档红线、自动化测试与发布脚本，稳定交付多模块桌面应用。
- **阶段 3（编排化）**：大脑规划 + 轻量力工分层协作，以清晰契约和自动验收换取高吞吐。
- **阶段 4（产品化）**：聚焦个人高频场景（AI 助手 + 桌宠 + 音频 + 信息流），把底座打磨到长期自用顺手、低维护成本。
