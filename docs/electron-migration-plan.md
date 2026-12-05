# Lunac v3 Electron Migration Master Plan (Windows + Linux, Zero Rust Core Rewrite)

> **Status**: COMPLETE (`v2.0.0` cutover)  
> **Owner**: Autonomous Lunac Agent (sequential micro-work-order execution, 1 `EM-xx` per commit)  
> **Reference Implementation**: `app-flutter/` (kept 100% intact and read-only as visual/behavioral spec until `EM-24` cutover)  
> **Runtime Compatibility Guarantee**: 100% compatible with existing 5+1 runtime directory layout (`data / config / state / extensions / workspace / cache`), `config/ai.json`, `state/mind.db`, `state/chat.db`, and `core-agent` (`agent.exe`).

---

## 1. Visual & Interaction 100% Parity Guarantee

Every visual detail and interaction shipped through Lunac `v1.0.1`–`v1.0.6` is 100% reproducible in Electron (and significantly smoother, with `<1%` idle GPU and zero `flutter_windows.dll` multi-engine crashes):

| Feature Area | Exact Parity Specification (from `app-flutter/`) | Electron / Web Implementation |
| --- | --- | --- |
| **Windowing & Chrome** | Transparent frameless main search bar (no glass box); opaque rounded plugin windows (`78% x 80%` adaptive `2000x1140` on 2K); unified `40px` drag strip; Hide-on-Close window pool (`0ms` reopen, zero engine teardown crash) | Electron `BrowserWindow` (`transparent: true, frame: false` for launcher; `frame: false` + `-webkit-app-region: drag` + CSS `border-radius` for plugin windows); Hide-on-Close pool |
| **3-Tier Dark Theme & Custom Colors** | `surfaceNav` / `surface` / `surfaceRaised` elevation tokens; custom color overrides + **WCAG >= 4.5:1 auto-contrast guard** + live mini preview + background image | CSS custom properties (`--lunac-*`) synced from `appearance.rs` + shared WCAG contrast solver in TS |
| **Action Buttons** | `HoverRevealActionButton` (`28px` single icon -> `180ms cubic-bezier(0.33, 1, 0.68, 1)` symmetric border trace + pill expand + bright label, `lockedExpanded` support, left/bottom dropdown alignment) | Pure CSS transform/clip-path transition component (`HoverRevealButton.tsx`), GPU-composited `<0.5%` |
| **AI Header Advisory Center** | Isolated non-blocking `AdvisoryCenter` (0 coupling to approvals); top-left `AI 助手` animated alert pill (resting translucent highest-severity count circle -> hover expands icon+count + `150ms` hover-bridge cross-header severity breakdown table); `3s` top toast; top paged questionnaire overlay | React Portal overlay + Zustand `advisoryStore` + CSS transitions |
| **Chat Reading & Streaming** | `1400px` centered wide column; `14.5px` high-contrast Markdown (`line-height: 1.35`, `w700` bold, clickable file-path pills); completed turns render once (`React.memo` + cached HTML); lazy collapsed `执行过程 · N 项`; **zero 60fps spinners** | `markdown-it` + `shiki` + `katex` + virtualized list (`@tanstack/react-virtual`) + 60ms throttled tail store |
| **Multi-File Drawer & Intent Orchestrator** | `TurnChangedFilesDrawer` (`N files changed +X -Y v`, canonical path dedup, `M/A/D` badge, per-file `+N -M`, click opens Preview); `<5ms` Auto-Triage `IntentOrchestrator` with `5s` hover-pausable `ConvergedTaskCard` + burst follow-up coalescing + `ConvergedPlan <-> TodoWrite` sync | TypeScript `intentOrchestrator.ts` + `TurnChangedFilesDrawer.tsx` |
| **Session Rail & Parallel Slots** | `224px` persistent left rail (`新建对话` / `AI 设置` below 40px drag strip, live per-session task activity icons, file count chip, 1-click resume, auto-collapse `< 760px` or when Preview opens); parallel physically isolated `chat<N>` agent slots | `SessionSidebar.tsx` + per-slot WebSocket `/ws/agent/:slot` |
| **Docked Strip & Approvals** | `0px` flush-docked on-demand `待办 / 后台` pills; in-place approval & `AskUserQuestion` card keeping Stop button; centered scroll-to-bottom button; upward-scroll-only auto-load earlier turns | Sticky bottom flex container in `ChatWindow.tsx` |
| **Preview Workspace IDE** | 3-level `WorkspaceSessionTree` (`Project -> Session -> Files`); draggable tabs; syntax-highlighted editor + red/green Split Diff (never blocks with `"不是 AI 改的"`, graceful file fallback); Markdown preview with virtualized tables; interactive ConPTY/PTY terminal | **Monaco Editor + Monaco DiffEditor** + Markdown Preview + **`xterm.js`** (strictly superior to custom Dart widgets) |
| **Desktop Pet (Win + Linux)** | Live2D canvas + proactive voice/bubble + Pet Console (`#selPetPersona` synced with AI personas) | Reuse existing `app-flutter/rust/src/pet/host.html` directly inside a transparent Electron `BrowserWindow` (works on BOTH Windows & Linux!) |

---

## 2. Target Architecture & Tech Stack (Windows x64 + Linux x64/ARM64)

```text
+-------------------------------------------------------------------+
|  Electron Shell (app-electron/)                                   |
|  - Main Process (TypeScript): BrowserWindow pool, Tray,           |
|    GlobalShortcut, IPC, Auto-Updater, spawns lunac-daemon         |
|  - Renderer SPA (React 19 + TypeScript + Vite + Zustand + CSS)    |
|    - Monaco Editor & DiffEditor (Preview / Code / Diff)           |
|    - xterm.js (Interactive Terminal via WS)                       |
|    - markdown-it + shiki + katex (Chat & MD Preview)              |
|    - Reused pet/host.html (Transparent Pet BrowserWindow)         |
+--------------------------+----------------------------------------+
                           | Localhost HTTP JSON-RPC + WebSocket
                           | (127.0.0.1:<ephemeral-or-8789> + Bearer Token)
+--------------------------v----------------------------------------+
|  lunac-daemon (Rust binary wrapping existing lunac_core crate)    |
|  - 0% rewrite of the 60 existing Rust modules (345 exports)       |
|  - Exposes HTTP /api/<domain>/<action> + WS /ws/{agent,term,ev}   |
|  - Direct ownership of: mind_graph, mind_embed, capability_pack,  |
|    change_review, chat_history, chat_settings, usage, appearance, |
|    sandbox, terminal, proxy, music, pet, ocr, convert, memo, etc. |
+--------------------------+----------------------------------------+
                           | Spawns isolated agent slots (chat0..N)
+--------------------------v----------------------------------------+
|  core-agent (agent.exe / agent) — 100% UNCHANGED                  |
+-------------------------------------------------------------------+
```

### Why Local HTTP + WebSocket Daemon (`lunac-daemon`) Instead of N-API / C-FFI?
1. **Zero C-ABI / N-API ABI Fragility**: No Electron version rebuild headaches (`node-gyp` / `electron-rebuild`), works out of the box across Electron upgrades and Windows/Linux x64/ARM64.
2. **Zero Rewrite of 345 Existing Rust Functions**: `app-flutter/rust` already serializes every result to UTF-8 JSON; `lunac-daemon` simply links `lunac_core` as a Rust library dependency and routes `/api/<domain>/<action>` directly to the existing Rust functions.
3. **Zero Polling Timers**: Agent SSE events, PTY terminal streams, advisory alerts, background task updates, and music state push over WebSocket — eliminating Flutter's 6 `Timer.periodic` loops.
4. **Future Headless / ARM64 Embedded Bonus**: The exact same `lunac-daemon` + built `renderer/dist` static bundle can run headless on any Linux/ARM64 device and open in a browser with zero Electron overhead.

---

## 3. Repository Layout (Coexistence Strategy)

```text
D:\cc\lunac-master\
  core-agent\           # UNCHANGED (Gen-5/Gen-6 Rust agent)
  indexer\              # UNCHANGED
  app-flutter\          # UNTOUCHED read-only visual/logic reference until EM-24
    rust\               # Shared Rust library (`lunac_core`) linked by lunac-daemon
  lunac-daemon\         # NEW: thin Rust HTTP+WS server wrapping `lunac_core`
    Cargo.toml
    src\
      main.rs           # Auth token, port binding, graceful shutdown, parent PID watchdog
      auth.rs           # Ephemeral bearer token & loopback enforcement
      routes\           # Domain routers (core, agent, chat, sandbox, settings, plugins...)
      ws.rs             # WebSocket hubs (agent slots, terminal PTY, live events)
  app-electron\         # NEW: Electron + Vite + React + TypeScript desktop app
    package.json
    electron-builder.yml
    src\
      main\             # Electron main process (window pool, tray, shortcuts, daemon lifecycle)
      preload\          # Minimal contextBridge (window controls, daemon port+token)
      renderer\
        styles\         # CSS tokens, 3-tier dark surfaces, WCAG contrast guard
        api\            # Typed HTTP + WS client (`daemonClient.ts`, `wsClient.ts`)
        stores\         # Zustand stores (chat, sessions, advisory, preview, settings, theme)
        components\     # Shared UI (HoverRevealButton, WindowHeader, SplitPane, Modal, Toast)
        windows\
          launcher\     # Transparent search bar + file paste drawer
          chat\         # AI Workbench (Sidebar, Flow, Markdown, Drawer, Orchestrator, Dock, Advisory, SideChat)
          preview\      # WorkspaceSessionTree, Draggable Tabs, Monaco Editor/Diff, MD Preview, xterm.js
          settings\     # Global Settings + Appearance + AI Settings (5 panes + Mind Graph)
          pet\          # Pet Console + Live2D BrowserWindow host
          plugins\      # Music, Proxy, Tuning, OCR, Convert, Memo, PluginConsole, Market
```

---

## 4. Phased Autonomous Execution Plan (`EM-01` .. `EM-24`)

> **Rule for Autonomous Lunac Agent**: Execute **strictly ONE `EM-xx` item per turn/commit**. Before starting an item, read the corresponding reference file(s) in `app-flutter/` for exact visual/behavioral parity. After passing that item's verification commands, mark `[x]` in this file, append a 1-line commit hash + verification summary, and commit cleanly before moving to the next item.

### Phase 0 — Rust `lunac-daemon` Core Server (No Flutter Changes)

- [x] **`EM-01` — Scaffold `lunac-daemon` Crate & Authenticated HTTP/WS Server** (verified)
  - **Scope**: `lunac-daemon/{Cargo.toml,src/{main.rs,auth.rs,ws.rs}}`, root `Cargo.toml` (if workspace).
  - **Verified**: `cargo test --manifest-path lunac-daemon/Cargo.toml` (13/13); `cargo test --manifest-path app-flutter/rust/Cargo.toml agent::` (17/17, 1 ignored); `RUSTFLAGS="-D warnings" cargo check --manifest-path app-flutter/rust/Cargo.toml` (0 warnings).
  - **Requirements**:
    - Link `app-flutter/rust` (`lunac_core`) without breaking `app-flutter` build (keep `crate-type = ["cdylib", "rlib"]` in `app-flutter/rust/Cargo.toml` if needed).
    - Bind `127.0.0.1:0` (or `--port <N>`), print one JSON handshake line to stdout (`{"port":...,"token":"...","pid":...}`), require `Authorization: Bearer <token>` on all HTTP/WS routes, exit cleanly when stdin closes or parent PID exits (no orphan daemons).
    - Implement `GET /health` (`200 {"status":"idle"}`) and `WS /ws/events`.
    - Cross-platform clean (`#[cfg(windows)]` guards where Win32-only modules exist so Linux `cargo check` compiles).
  - **Verify**: `cargo test --manifest-path lunac-daemon/Cargo.toml` + `cargo check --manifest-path app-flutter/rust/Cargo.toml` (0 warnings).

- [x] **`EM-02` — Daemon Routes: Core, Search, Settings, Appearance, AI Settings & Mind Graph** (verified)
  - **Scope**: `lunac-daemon/src/routes/{core.rs,settings.rs,mind.rs}`.
  - **Verified**: `cargo test --manifest-path lunac-daemon/Cargo.toml` (13 unit + 1 real-endpoint `em02` integration test, `LUNAC_DATA_DIR` temp root); `RUSTFLAGS="-D warnings" cargo check --manifest-path app-flutter/rust/Cargo.toml` (0 warnings); `cargo test --manifest-path core-agent/Cargo.toml compaction` (73/73, 1 ignored).
  - **Requirements**:
    - Expose JSON endpoints wrapping existing `lunac_core` functions for:
      - Search / App launch / Recency / Clipboard / System catalog / Workspace picker;
      - Settings / Appearance / Themes / Custom colors / Auto-start / Hotkey;
      - AI Settings / Models / Personas / Skills / MCP / Blacklist / CapabilityPacks (`abi: 3`) / Usage & Cost / Silent `pricing.json` updater (`PRICING_UPDATING` atomic guard);
      - Mind Graph (`retrieve`, `proposals`, `review_proposal`, `embed_stats`, `reindex`).
  - **Verify**: Integration tests in `lunac-daemon` hitting real endpoints against a temp `LUNAC_DATA_DIR` (`cargo test --manifest-path lunac-daemon/Cargo.toml`).

- [x] **`EM-03` — Daemon Routes & WS: Parallel Agent Slots, Chat History, Sandbox, ChangeReview & Terminal PTY** (verified)
  - **Scope**: `lunac-daemon/src/routes/{agent.rs,sandbox.rs,terminal.rs}`, `lunac-daemon/src/ws.rs`.
  - **Verified**: `cargo test --manifest-path lunac-daemon/Cargo.toml` (13 unit + `em02` + `em03` real-endpoint/WS integration tests); `RUSTFLAGS="-D warnings" cargo check --manifest-path app-flutter/rust/Cargo.toml` (0 warnings); `cargo test --manifest-path core-agent/Cargo.toml compaction` (73/73, 1 ignored). Terminal WS test uses `LUNAC_TERMINAL_PIPES=1` for deterministic pipe-mode echo; production still prefers ConPTY.
  - **Requirements**:
    - Expose `chat_history` (list/get/upsert/delete/export) and parallel `agent` slots (`chat0..N`: start/send/stop/respond_approval/resume) streaming SSE events over `WS /ws/agent/:slot` (with `LUNAC_SESSION_TRACE` enabled by default).
    - Expose `sandbox` (tree/read/write/mkdir/rename/delete/workspace) & `change_review` (snapshot/diff/revert with canonical Windows/POSIX keys + structured `code: "no_snapshot"`).
    - Expose interactive PTY (`terminal.rs` on Win ConPTY / Linux PTY) over bidirectional `WS /ws/terminal/:id`.
  - **Verify**: Integration tests for agent slot lifecycle, change_review diff + missing-snapshot fallback, and terminal WS echo (`cargo test --manifest-path lunac-daemon/Cargo.toml`).

---

### Phase 1 — Electron Multi-Window Shell & Design System

- [x] **`EM-04` — Scaffold `app-electron/` (Electron + Vite + React 19 + TS + Vitest)** (verified)
  - **Scope**: `app-electron/{package.json,tsconfig.json,vite.config.ts,electron-builder.yml,src/main/{index.ts,windowPool.ts,daemon.ts,paths.ts},src/preload/index.ts,src/renderer/main.tsx}`.
  - **Verified**: `npm run typecheck` (tsc --noEmit, exit 0); `npx vitest run` (3 files / 11 tests passed, vitest 3.2.7); `npm run smoke` built main + preload + renderer, spawned `lunac-daemon` without extra env, and printed `SMOKE_OK 200 {"status":"idle"}` from the authenticated `/health` endpoint.
  - **Requirements**:
    - Spawn `lunac-daemon` in Electron main process, parse `{port, token}` handshake, pass to preload securely via `contextBridge` (`contextIsolation: true, nodeIntegration: false`).
    - Implement `WindowPool` in `src/main/windowPool.ts`: Hide-on-Close for `launcher`, `chat`, `settings`, `pet`, and secondary plugin windows (`0ms` reopen, notifies renderer `window:visibility` to clear heavy caches on hide; destroys only on app quit).
    - System tray + global hotkey (`Alt+Space` / user-configured) + single-instance lock (`app.requestSingleInstanceLock()`).
    - Linux + Windows frameless window compatibility (`transparent: true` only for `launcher` and `pet`; opaque rounded for `chat`/plugins).
  - **Verify**: `npm run typecheck` (`tsc --noEmit`), `npm test` (`vitest run`), headless Electron smoke launch connecting to `lunac-daemon /health`.

- [x] **`EM-05` — Design Tokens, 3-Tier Dark Theme, WCAG >= 4.5:1 Contrast Guard & Shared Chrome** (verified)
  - **Scope**: `app-electron/src/renderer/{styles/tokens.css,stores/themeStore.ts,utils/contrast.ts,components/{HoverRevealButton.tsx,WindowHeader.tsx,Toast.tsx}}`.
  - **Verified**: `npm run typecheck` (tsc --noEmit, exit 0); `npx vitest run` (7 files / 41 tests passed) covering WCAG contrast math + auto-guard, theme overrides/reset, `HoverRevealButton` hover/locked/active/disabled states, 40px `WindowHeader` controls, and `Toast` auto-dismiss.
  - **Requirements**:
    - Port exact 3-tier dark surfaces (`surfaceNav`, `surface`, `surfaceRaised`), accent/status colors, borders (`0.5px` / `0.14` alpha dividers), and custom color overrides with WCAG >= 4.5:1 auto-contrast guard (`contrast.ts` + unit tests).
    - Build `HoverRevealButton.tsx` matching Flutter's `HoverRevealActionButton` (`28px` icon -> `180ms cubic-bezier(0.33, 1, 0.68, 1)` border trace + pill expand + `lockedExpanded` prop).
    - Build `WindowHeader.tsx` (`40px` drag strip, unified min/pin/close controls, zero emojis).
  - **Verify**: `npm run typecheck` + Vitest tests for WCAG contrast guard & `HoverRevealButton`.

- [x] **`EM-06` — Typed Daemon Client (`daemonClient.ts`) & Live WebSocket Multiplexer** (verified)
  - **Scope**: `app-electron/src/renderer/api/{daemonClient.ts,wsClient.ts,types.ts,canonicalPath.ts}`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (10 files / 62 tests passed) covering reconnect/backoff, per-slot isolation, 4000-event bound, buffer replay, `DaemonClient` requests and `canonicalPath`; `cargo test --manifest-path lunac-daemon/Cargo.toml` (14 unit + `em02` + `em03` + `em06` integration tests). Renderer WebSockets authenticate with `?token=` (WS only) and HTTP now answers CORS preflight, verified by `em06`.
  - **Requirements**:
    - Strongly typed HTTP + auto-reconnecting WebSocket client with per-slot event subscription and bounded buffer (4000 events max for background parallel slots, matching Flutter `AgentChannel`).
    - Canonical cross-platform path normalizer (`canonicalPath.ts`: Windows lowercase + `\`, POSIX preserve case + `/`).
  - **Verify**: `npm run typecheck` + Vitest tests for reconnect, slot isolation, and `canonicalPath`.

---

### Phase 2 — Core AI Workbench (100% Visual & Functional Parity)

- [x] **`EM-07` — Chat Store, Parallel Session Rail & Activity Indicators** (verified)
  - **Scope**: `app-electron/src/renderer/{stores/chatStore.ts,windows/chat/SessionSidebar.tsx}`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (12 files / 80 tests passed) covering parallel slot non-crosstalk (distinct `chat1..N`, activity/file isolation, other sessions keep running), retry preserving modified files/count, and the 224px rail with 40px drag strip, activity glyphs, file chip, one-click resume and auto-collapse.
  - **Requirements**:
    - Port multi-session state machine (`running / waiting_approval / resumable / completed`), per-slot isolation (`chat0..N`), switching/creating sessions while another runs, and retry-without-reverting-files (`e57a686` parity).
    - Build `224px` `SessionSidebar.tsx` (`新建对话` & `AI 设置` below `40px` drag strip, live per-session task activity icons, file count chip, 1-click resume, auto-collapse `< 760px` or when Preview opens).
  - **Verify**: `npm run typecheck` + Vitest tests for parallel slot non-crosstalk & retry preservation.

- [x] **`EM-08` — High-Performance Chat Stream, Render-Once Markdown & Lazy Process Collapse** (verified)
  - **Scope**: `app-electron/src/renderer/windows/chat/{ChatStream.tsx,ChatMarkdown.tsx,TurnProcessCollapse.tsx,TurnChangedFilesDrawer.tsx}`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (15 files / 98 tests passed) covering clickable path pills, lazy collapse with 0 child DOM nodes when closed, canonical changed-file dedup, 60ms active-tail throttling, 1400px reading column, footer metrics, upward-only earlier-turn loading and Scroll to Bottom.
  - **Requirements**:
    - `1400px` centered wide reading column; `14.5px` bright Markdown (`line-height: 1.35`, `font-weight: 700` bold, clickable file-path pills opening Preview, native browser text selection).
    - Completed turns memoized (`React.memo` keyed by `turnId:rev`) and cleared on session switch/hide; active tail throttled at `60ms` (~16fps); zero 60fps spinning animations.
    - Lazy `执行过程 · N 项` collapse bar (renders 0 DOM nodes when collapsed).
    - Antigravity-style `TurnChangedFilesDrawer` (`N files changed +X -Y v`, canonical path dedup, `M/A/D` badge, compact `+N -M` next to path, click opens Preview).
    - Upward-scroll-only auto-load earlier turns + horizontally centered `Scroll to Bottom` button + bright `[Copy] [Fork] · tokens · tok/s · elapsed` answer footer.
  - **Verify**: `npm run typecheck` + Vitest tests (deduped drawer, lazy collapse DOM count = 0, clickable path pills).

- [x] **`EM-09` — Input Card, Intent Orchestrator (`ConvergedTaskCard`), Docked Strip & In-Place Approvals** (verified)
  - **Scope**: `app-electron/src/renderer/windows/chat/{ChatInputCard.tsx,IntentOrchestrator.ts,ConvergedTaskCard.tsx,DockedStatusStrip.tsx,ApprovalDock.tsx}`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (18 files / 120 tests passed) covering orchestrator triage, 5s hover-pausable countdown, burst coalescing, deterministic TodoWrite seed, 6-line input card/BMP thumbs/effort pills/slash commands, dock pills, and tool + multi-page question approvals with Stop.
  - **Requirements**:
    - Raised input card (`minLines: 6` wide default, Persona quick-switcher top-left, image thumbnails incl. BMP support, bottom toolbar: `+`, Model + 4 inline Thinking Effort pills, Run Mode selector, Send/Stop button).
    - Port `<5ms` `IntentOrchestrator` (`direct` vs `orchestrated`), `5s` hover-pausable `ConvergedTaskCard`, automatic burst follow-up coalescing, checklist-only user bubble with hover-for-raw-prompt (`225d33c` parity), and `ConvergedPlan <-> TodoWrite` sync.
    - `0px` flush-docked on-demand `待办 / 后台` pills; in-place Approval & multi-page `AskUserQuestion` card keeping Stop button; slash commands (`/new`, `/sessions`, `/undo`, etc.).
  - **Verify**: `npm run typecheck` + Vitest tests for orchestrator triage, burst coalescing, and approval dock.

- [x] **`EM-10` — Isolated Advisory Center, Animated Top-Left `AI 助手` Pill & Side Chat** (verified)
  - **Scope**: `app-electron/src/renderer/{stores/advisoryStore.ts,windows/chat/{AdvisoryHeaderPill.tsx,AdvisoryOverlay.tsx,SideChatDrawer.tsx}}`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (21 files / 140 tests passed) covering critical > warning > info priority, category merge, 3s pausable toast, 150ms hover bridge, questionnaire paging, zero approval/chat coupling, and Side Chat stream/quote/stop/clear/sync.
  - **Requirements**:
    - Strictly isolated `AdvisoryStore` (zero coupling to tool approvals).
    - Top-left `AI 助手` animated pill: plain text when clear -> pop-in warning icon + text button on first alert -> resting translucent highest-severity count circle -> hover expands icon+count + `150ms` hover-bridge cross-header multi-row severity table; `3s` floating toast; top paged questionnaire overlay.
    - Side Chat drawer (`side_chat.dart` parity).
  - **Verify**: `npm run typecheck` + Vitest tests for severity priority, hover-bridge state, and zero approval coupling.

- [x] **`EM-11` — Assemble `ChatWindow` & Smooth Split Transition with Preview** (verified)
  - **Scope**: `app-electron/src/renderer/windows/chat/ChatWindow.tsx`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (22 files / 150 tests passed) covering sidebar/stream/advisory/input-dock assembly, left preview + right chat split (200ms), scroll offset preserved across preview toggles, controlled/uncontrolled preview, welcome prompt chips and approval replacement.
  - **Requirements**:
    - Wire Sidebar + ChatStream + AdvisoryHeader + Input/Dock + smooth `200ms` CSS flex split with Preview pane preserving exact scroll offset across preview toggle (`b79da57` parity) and welcoming empty-state prompt chips.
  - **Verify**: `npm run typecheck` + `npm test`.

---

### Phase 3 — Preview Workspace IDE (Monaco + Markdown + xterm.js)

- [x] **`EM-12` — Preview Shell, 3-Level Workspace Session Tree & Draggable Tabs** (verified)
  - **Scope**: `app-electron/src/renderer/windows/preview/{PreviewPanel.tsx,WorkspaceTree.tsx,TabBar.tsx}`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (24 files / 162 tests passed) covering the four locked left/bottom action menus, draggable tab reorder with a pinned workspace tab, tab close/empty quick actions, 3-level tree navigation, and persisted tabs across unmount/reopen.
  - **Requirements**:
    - Top-left 4 `HoverRevealButton` actions (`文件 / 终端 / 会话 / 侧栏`) with strict left/bottom dropdown alignment & `lockedExpanded`.
    - 3-level `WorkspaceSessionTree` (`Project -> Parallel Session -> Modified Files`) with `-`/`+` indicators and direct file open.
    - Draggable reorderable tab bar + persistent open-tab state across preview hide/reopen + empty-state quick actions (`打开文件` / `打开终端`).
  - **Verify**: `npm run typecheck` + Vitest tests for tab reorder & tree navigation.

- [x] **`EM-13` — Monaco Code Editor, Red/Green Split Diff & Markdown Preview** (verified)
  - **Scope**: `app-electron/src/renderer/windows/preview/{MonacoFileView.tsx,MonacoDiffView.tsx,MarkdownPreview.tsx}`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (26 files / 178 tests passed) covering missing-snapshot fallback with banner, split/inline red-green diff + hunk nav, Markdown KaTeX/anchors/tasks/virtualized tables and raw/preview toggle.
  - **Requirements**:
    - Integrate Monaco Editor (multi-language highlighting, large-file smooth scroll, dirty state + Save/Discard) and Monaco DiffEditor (inline/split red-green diff + hunk prev/next navigation + `Edit / Diff` toggle).
    - **Unblock Guarantee**: When `change_review` returns `no_snapshot` for any readable file on disk, ALWAYS fall back cleanly to `MonacoFileView` / `MarkdownPreview` with a subtle top info banner (`暂无本次会话 Diff 快照，当前以文件视图展示`) — never block preview!
    - Markdown Preview with virtualized tables, KaTeX, clickable anchors, and raw/preview toggle.
  - **Verify**: `npm run typecheck` + Vitest tests for missing-snapshot fallback and Markdown preview rendering.

- [x] **`EM-14` — Interactive Terminal (`xterm.js` + FitAddon + WebSocket PTY)** (verified)
  - **Scope**: `app-electron/src/renderer/windows/preview/TerminalView.tsx`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (28 files / 186 tests passed) with a real `lunac-daemon` PTY echo test (`echo lunac-em14-ok` over `/ws/terminal/:id`, 1.8s); `cargo test --manifest-path lunac-daemon/Cargo.toml` (17/17) after adding resize/input control frames.
  - **Requirements**:
    - Full ASCII + CJK IME + resize (`ResizeObserver` -> PTY cols/rows WS message) + copy/paste + theme-synced palette on both Windows ConPTY and Linux PTY.
  - **Verify**: `npm run typecheck` + automated PTY echo test via `lunac-daemon`.

---

### Phase 4 — Launcher Search Bar, Global Settings & AI Settings

- [x] **`EM-15` — Transparent Launcher Search Bar & Auto-Hide File Paste Drawer** (verified)
  - **Scope**: `app-electron/src/renderer/windows/launcher/{LauncherWindow.tsx,ResultList.tsx,PasteDrawer.tsx}`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (30 files / 201 tests passed) covering Up/Down/Page/Home/End/Enter/Esc navigation, MRU ordering, inline calculator, paste/drop attachments and the drawer auto-hiding while Global Settings is open.
  - **Requirements**:
    - Transparent frameless launcher (`Alt+Space` toggle, instant app/file/clipboard/calculator/plugin search, keyboard navigation, MRU ordering).
    - File paste/attachment drawer auto-hides whenever entering Global Settings (eliminating the Flutter regression permanently).
  - **Verify**: `npm run typecheck` + Vitest tests for keyboard nav & drawer auto-hide.

- [x] **`EM-16` — Global Settings (Appearance Live Preview) & AI Settings (5 Panes + Mind Graph)** (verified)
  - **Scope**: `app-electron/src/renderer/windows/settings/{SettingsWindow.tsx,AppearancePane.tsx,AiSettingsWindow.tsx,ModelsPane.tsx,ToolsMcpPane.tsx,SkillsPacksPane.tsx,PersonasPane.tsx,UsageCostPane.tsx,MindGraphPane.tsx}`.
  - **Verified**: `npm run typecheck` (exit 0); `npx vitest run` (31 files / 211 tests passed) covering all six AI panes, appearance live preview + contrast guard/reset, models CRUD, tools/blacklist/MCP, abi:3 pack receipts, persona counter/last guard, usage/pricing and mind proposals/reindex/bootstrap.
  - **Requirements**:
    - Appearance pane: background image picker, custom colors + WCAG >= 4.5:1 guard + live mini preview + 1-click Reset Default Theme.
    - AI Settings 5 categories:
      - Models (`+ 新增模型`, Edit/Delete, active marker);
      - Unified collapsible Tools / Blacklist / MCP pane;
      - Skills & `CapabilityPack (abi: 3)` install/uninstall with mounted node/edge receipts;
      - Personas (`AI / 桌宠 / 通用` scope badges, live `N / 8000` counter, last-preset guard);
      - Wide 3-section Usage & Cost dashboard + silent `pricing.json` update button;
      - Cognitive Graph (`mind_proposals` Human Sovereignty Approve/Reject, embedding stats/reindex, default-OFF self-bootstrap toggle).
  - **Verify**: `npm run typecheck` + Vitest tests for all 6 settings panes.

---

### Phase 5 — Secondary Plugin Windows & Cross-Platform Pet

- [x] **`EM-17` — Desktop Pet Window (Direct `host.html` Reuse) & Pet Console** (verified)
  - **Scope**: `lunac-daemon/src/routes/pet.rs`, `app-electron/src/main/petWindow.ts`, `app-electron/src/renderer/windows/pet/PetConsole.tsx`.
  - **Verified**: `cargo test --manifest-path lunac-daemon/Cargo.toml pet` (3/3); `npm run typecheck` (exit 0); `npx vitest run` (33 files / 219 tests passed) covering pet window geometry/click-through/controller and all six console tabs (persona, proactive, voice/ASR, hotkey resume).
  - **Requirements**:
    - Load existing `pet/host.html` + Live2D directly in a transparent click-through Electron `BrowserWindow` (eliminating WebView2 dependency — works identically on Windows & Linux!).
    - Port Pet Console synced with Persona presets (`#selPetPersona`), proactive settings, voice/ASR, and startup hotkey resume.
  - **Verify**: `cargo test --manifest-path lunac-daemon/Cargo.toml pet`, `npm run typecheck`, open/close Pet window with 0 crashes.

- [x] **`EM-18` — Music Player & Spotify Sheet** (verified)
  - **Scope**: `lunac-daemon/src/routes/music.rs`, `app-electron/src/renderer/windows/plugins/MusicWindow.tsx`.
  - **Verified**: `cargo test --manifest-path lunac-daemon/Cargo.toml music` (4/4); `npm run typecheck` (exit 0); `npx vitest run` (35 files / 230 tests passed) covering local/online tracks, playback controls, queues, lyrics seek, Spotify connect/config/playlists and persisted state.
  - **Requirements**: Local + online + Spotify playback controls, playlists, lyrics, persisted state across restarts.
  - **Verify**: `npm run typecheck` + Vitest tests.

- [x] **`EM-19` — Network Proxy & Audio/System Tuning Panels** (verified)
  - **Scope**: `lunac-daemon/src/routes/{proxy.rs,tuning.rs}`, `app-electron/src/renderer/windows/plugins/{ProxyWindow.tsx,TuningWindow.tsx}`.
  - **Verified**: `cargo test --manifest-path lunac-daemon/Cargo.toml proxy` (4/4) and `... tuning` (4/4); `npm run typecheck` (exit 0); `npx vitest run` (37 files / 239 tests passed) covering proxy start/stop, system-proxy backup/restore, rules/links/logs, tuning sliders/EQ/filters, presets, A-B and engine probe.
  - **Requirements**: Port proxy rules/system-proxy safe toggle (preserving backup safety) and tuning controls/probes.
  - **Verify**: `npm run typecheck` + Vitest tests.

- [x] **`EM-20` — Dual-Track OCR, File Convert, Memo & Plugin Console** (verified)
  - **Scope**: `lunac-daemon/src/routes/tools_misc.rs`, `app-electron/src/renderer/windows/plugins/{OcrWindow.tsx,ConvertWindow.tsx,MemoWindow.tsx,PluginConsoleWindow.tsx}`.
  - **Verified**: `cargo test --manifest-path lunac-daemon/Cargo.toml tools` (4/4); `npm run typecheck` (exit 0); `npx vitest run` (38 files / 247 tests passed) covering OCR track receipts/actions, convert tabs/targets/progress, memo draft/history/copy/delete/clear, and plugin console start/stop/stdio/HTTP/events.
  - **Requirements**: Dual-Track OCR (WinRT offline on Windows / cloud AI Vision on Windows & Linux), Convert, Memo, Plugin Console.
  - **Verify**: `npm run typecheck` + Vitest tests.

- [x] **`EM-21` — Plugin Market & Resource Hub UI** (verified)
  - **Scope**: `lunac-daemon/src/routes/market.rs`, `app-electron/src/renderer/windows/plugins/MarketWindow.tsx`.
  - **Verified**: `cargo test --manifest-path lunac-daemon/Cargo.toml market` (6/6); `npm run typecheck` (exit 0); `npx vitest run` (39 files / 254 tests passed) covering merged builtin/installed/index rows, mirror/index registry validation, install progress over WS with pause/cancel, resume-able pending downloads, atomic install/rollback and zip trailing-slash dir entries, plus Resource Hub import/delete.
  - **Requirements**: Mirror racing, atomic install/rollback progress over WS, zip trailing-slash safe extraction (`cf2e212` parity).
  - **Verify**: `npm run typecheck` + Vitest tests.

---

### Phase 6 — Packaging, Cross-Platform Linux Build, Verification & Cutover

- [x] **`EM-22` — Unified Build & Packaging Pipeline (`Windows NSIS` + `Linux AppImage/deb`)** (verified on Windows; Linux static-checked)
  - **Scope**: `app-electron/electron-builder.yml`, `scripts/build-release-v3.ps1`, `scripts/build-release-v3.sh`, `scripts/verify-v3.ps1`.
  - **Verified**: `scripts/verify-v3.ps1 -Full` (14 checks passed) produced `Lunac-2.0.0-win-x64-setup.exe` (102.9 MB) + `Lunac-2.0.0-win-x64-portable.exe` (102.7 MB) with `agent.exe`, `resources/lunac-daemon.exe`, `resources/WebView2Loader.dll`, `resources/pet/host.html` and `extensions/local/*.json` staged, no runtime buckets leaked; packaged `--smoke` reported `SMOKE_OK 200` and `config/ai.json` + `state/mind.db` + `state/chat.db` stayed byte-identical (SHA-256) over a v1-shaped 5+1 data dir. Same run: typecheck exit 0, Vitest 39 files / 254 tests, daemon 39 unit + 3 integration tests. Linux `build-release-v3.sh` static gates pass (AppImage + deb + x64/arm64, no host-killing); native Linux packaging was not executed here because this machine has no WSL distribution or container runtime.
  - **Requirements**:
    - Bundle `lunac-daemon` + `core-agent` (`agent.exe` / `agent`) + Electron app into clean portable + installer artifacts for Windows x64 and Linux x64/ARM64.
    - Keep `build-release-v3.ps1` strictly repo-scoped when stopping test processes (NEVER kill host `D:\Lunac` or ancestor PIDs!).
    - Preserve existing 5+1 runtime directory layout (`data / config / state / extensions / workspace / cache`) and verify `config/ai.json`, `state/mind.db`, `state/chat.db` untouched across silent upgrade from `v1.0.x` Flutter -> `v2.0.0` Electron.
  - **Verify**: `scripts/verify-v3.ps1 -Full` green on Windows; Linux build passes CI / WSL / Linux container check.

- [x] **`EM-23` — Full Parity & Stress Benchmark Gate** (verified)
  - **Scope**: `docs/electron-migration-plan.md` (benchmark sign-off table); prerequisite shell wiring in `app-electron/src/renderer/{main.tsx,windows/WindowRouter.tsx,windows/windowRoutes.ts}`, `src/preload/index.ts`, `src/main/{index.ts,windowPool.ts}`, `vite.config.ts`, `index.html`; `lunac-daemon/tests/em23.rs`.
  - **Verified**:
    - Renderer entry now routes `launcher / chat / settings / pet / preview / music / plugin:*`; preload exposes `openWindow / closeWindow / toggleWindow`; packaged `file://` HTML + relative asset base fixed (previously blank window).
    - GPU counters (`\GPU Engine(*)\Utilization Percentage`, 8 x 1s, packaged `Lunac.exe`): idle `0.000%` max `0.000%`; synthetic token stream through the real `ChatWindow` avg `2.339%`, max `2.571%`; stream DOM grew `118 -> 19888` chars while sampling.
    - Window stress (`--benchmark-windows`): 20 rounds x chat/preview/music/pet = 80 real create/destroy cycles, marker `BENCHMARK_WINDOWS_OK`, exit 0, 0 `.dmp`.
    - Parallel slots: `cargo test --test em23` PASS - two real `agent.exe` slots against a local SSE mock, 20/20 deltas per slot, 0 marker crosstalk.
    - Gen-7 trace: `cache/logs/harness-trace-gen7.jsonl` contains `session_ended` plus `repeat_read_hits`, `water_hold_peak_ratio`, `water_hold_by_guard`, `todo_scrub_count`.
    - `config/ai.json` SHA-256 `D77560FAFD70301A783ADB24C94EB58BCB97A46F0E8415FC6A3B1FE82902758E` unchanged across NSIS silent overwrite install into a seeded 5+1 directory; `state/mind.db`, `state/chat.db` and bucket sentinels also unchanged. Test install removed via the generated uninstaller.
  - **Mandatory Acceptance Gates**:
    - Idle GPU `< 1%`, active streaming GPU `< 4%` (down from 20% on Flutter);
    - Open/close `chat` + `preview` + `music` + `pet` windows `20x` sequentially: **0 crashes, 0 `.dmp` files**;
    - Parallel 2-slot real `agent.exe` turns simultaneously: **0 event crosstalk, 0 lost events**;
    - `harness-trace.jsonl` actively recording Gen-7 metrics;
    - `D:\Lunac\config\ai.json` SHA-256 bit-for-bit unchanged across overwrite install.
  - **Benchmark Sign-Off**:

| Gate | Measured | Threshold | Result |
| --- | --- | --- | --- |
| Idle GPU (packaged) | 0.000% avg / 0.000% max | `< 1%` | PASS |
| Streaming GPU (synthetic tokens in real ChatWindow) | 2.339% avg / 2.571% max | `< 4%` | PASS |
| Window open/close stress | 80 cycles, 0 crash, 0 `.dmp` | 20x each, 0/0 | PASS |
| Parallel 2-slot `agent.exe` | 20/20 + 20/20 deltas, 0 crosstalk | 0 / 0 | PASS |
| Gen-7 trace | `session_ended` + waterline/repeat-read keys | recording | PASS |
| Overwrite-install `ai.json` | SHA-256 unchanged | bit-for-bit | PASS |

- [x] **`EM-24` — Final Cutover & Archive `app-flutter/`** (verified, `v2.0.0`)
  - **Scope**: Move `app-flutter/` Dart/C++ shell to `archive/app-flutter/` while keeping shared Rust core cleanly promoted to `crates/lunac-core/`; update `README.md` and `docs/todo-next-gen.md`; tag `v2.0.0`.
  - **Verified**:
    - `app-flutter/rust` promoted to `crates/lunac-core` (theme assets moved into the crate and the `include_str!` path adjusted); the remaining Dart/C++ shell moved to `archive/app-flutter/`.
    - References updated: `lunac-daemon/Cargo.toml`, `electron-builder.yml` (pet host + WebView2Loader), `src/main/{paths,petWindow}.ts`, `tests/{paths,petWindow,terminalEcho}.test.ts`, `scripts/build-release-v3.{ps1,sh}`; `README.md` and `docs/todo-next-gen.md` describe the v3 layout and Stage 7 cutover.
    - `cargo test --manifest-path lunac-daemon/Cargo.toml`: 39 unit + 4 integration tests pass (including EM-23 slots/trace); `npm run typecheck` exit 0; Vitest 40 files / 256 tests.
    - `scripts/verify-v3.ps1 -Full`: 14 checks passed, rebuilt NSIS + portable from the new crate path, packaged smoke `SMOKE_OK 200`, `config/ai.json` / `state/mind.db` / `state/chat.db` unchanged.
    - Clean clone of tag `v2.0.0`: `npm ci` (Electron mirror) + `cargo build --release` for `agent.exe`, then `scripts/verify-v3.ps1 -Full` green - 14/14 checks, Vitest 40 files / 256 tests, daemon 39 unit + 4 integration tests, NSIS `102.9 MB` + portable `102.7 MB`, packaged `SMOKE_OK 200`, and `archive/app-flutter` references = 0 in runtime code/scripts.
    - Follow-up `7b38394`: clean clone exposed `WebView2Loader.dll` being read from the wrong target; it is now taken from `lunac-daemon/target/release` (the real dependency target), and `v2.0.0` was moved to that fixed commit.
    - Tag `v2.0.0` points at the fixed cutover commit (annotated).
  - **Verify**: Clean clone build & full `verify-v3` green with zero references to `archive/app-flutter/`.

---

## 5. Long-Running Autonomous Agent Operating Protocol

1. **One `EM-xx` Per Turn**: Never bundle two `EM-xx` items in one turn. Small, focused diffs keep prompt cache hit `> 90%` and prevent late-turn cognitive degradation.
2. **Read Reference First, Never Guess Visuals**: Before building any Electron component, read the corresponding `app-flutter/lib/search/*.dart` lines listed in Section 1/4 for exact strings, spacing, colors, and edge cases.
3. **Zero Regression to Live Host**: Until `EM-23`, never overwrite `D:\Lunac\` and never modify `D:\Lunac\config\ai.json`. Always test `app-electron/` + `lunac-daemon/` against an isolated temp `LUNAC_DATA_DIR`.
4. **Hard Redlines**:
   - Zero emojis in code, UI, or docs (use `lucide-react` / SVG icons).
   - Never break `app-flutter/` compilation while both coexist (`EM-01..EM-23`).
   - Never kill host `lunac.exe` or ancestor PIDs from any test/build script.
5. **Self-Updating State Machine**: After every green commit for `EM-xx`, check off `[x]` in Section 4 above and append `(<commit-hash>, verified)` on the item header so any future resumed session immediately knows the exact next `EM-xx`.

---

## 6. Post-Cutover Verification (2026-12-06)

| Gate | Command / Environment | Result |
| --- | --- | --- |
| Windows clean clone, tag `v2.0.0` | `git clone --branch v2.0.0`; `npm ci` (Electron mirror); `cargo build --release` (core-agent); `scripts/verify-v3.ps1 -Full` | PASS - 14/14 checks, 40 Vitest files / 256 tests, 39 daemon unit + 4 integration tests, NSIS + portable rebuilt, `SMOKE_OK 200`, data files unchanged |
| Linux native AppImage/deb | WSL distribution or Linux container | BLOCKED - `wsl -l -q` is empty and neither `docker` nor `podman` exists on this machine |
| Linux layout via Windows electron-builder | `electron-builder --linux --dir --x64` | BLOCKED - Linux build needs Linux `agent` / `lunac-daemon` binaries and a Linux Electron dist; the current Windows `electronDist` cannot be renamed to the Linux entry point |

Linux remains the only environment-gated release item. `scripts/build-release-v3.sh` static gates
(AppImage + deb, x64/arm64, no host-killing) remain green; a native Linux runner is required to
produce and smoke-test the AppImage/deb artifacts.
