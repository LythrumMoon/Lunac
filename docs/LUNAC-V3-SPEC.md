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
