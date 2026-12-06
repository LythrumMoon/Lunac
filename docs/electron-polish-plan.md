# Lunac Electron v3 Visual-Closed-Loop & Real-Data Wiring Plan (`VP-01` .. `VP-06`)

> **Operating Mode**: Coordinator (Antigravity with live `browser` subagent multimodal visual QA) + Worker (`opencode-cli.exe`).
> **Why This Plan Exists**: `EM-01..EM-24` built real `lunac-daemon` routes and React components, but `app-electron/src/renderer/windows/WindowRouter.tsx` left all `*Host()` components wired to empty mock props (`<LauncherWindow results={[]} />`, dummy `ChatHost`), and visual styling has not yet passed real-pixel visual QA against `archive/app-flutter/`.
> **Hard Constraints**: Zero emojis in code/UI/docs; never modify `D:\Lunac\config\ai.json`; every `VP-xx` must pass `npm run typecheck`, `npx vitest run`, `cargo test` (if Rust touched), AND live `browser` visual inspection by Coordinator.

---

## `VP-01` — Real Daemon Wiring + Browser QA Bridge + Launcher & Chat Live Data (`Status: DONE — Browser Visual QA Verified`)
- **Scope**:
  - `lunac-daemon/src/main.rs` (add loopback CORS headers `Access-Control-Allow-Origin` for `http://localhost:*` / `http://127.0.0.1:*` + `OPTIONS` 204 preflight, and ensure `app_indexer` initializes/scans apps cleanly on startup)
  - `app-electron/src/renderer/main.tsx` (support URL query params `?window=<kind>&daemonPort=<port>&daemonToken=<token>` fallback when `window.lunac` preload is absent so Vite dev server + `browser` QA can inspect every window live against real `lunac-daemon`!)
  - `app-electron/src/renderer/api/daemonClient.ts` (add typed methods for `/api/core/{search,launch,recency,clipboard,workspace}`, `/api/settings/*`, `/api/chat/*`, `/api/sandbox/*`, `/api/change/*`, `/api/mind/*`, `/api/plugins/*` matching actual `lunac-daemon/src/routes/*.rs` paths)
  - `app-electron/src/renderer/windows/WindowRouter.tsx` (replace ALL hollow mock hosts with real `DaemonClient` + `WsClient` wiring!)
- **Exact Requirements**:
  1. **`LauncherHost`**:
     - On mount & query change (debounced 80ms), fetch real `/api/core/search?q=<query>` + `/api/core/recency`.
     - Always merge Lunac's built-in plugin entries (`AI 助手` -> `chat`, `预览工作区` -> `preview`, `桌面宠物` -> `pet-console`, `音乐播放器` -> `music`, `网络代理` -> `proxy`, `音频调优` -> `tuning`, `文字识别 OCR` -> `ocr`, `格式转换` -> `convert`, `便签` -> `memo`, `插件市场` -> `market`, `全局设置` -> `settings`) with real indexed Windows apps (`apps`) and system actions (`system`).
     - Activating a plugin opens its window (`window.lunac?.openWindow(...)` or switches route in browser QA mode); activating an app calls `POST /api/core/launch`; clicking Settings opens real `<SettingsHost />` inside `settingsContent`!
  2. **`ChatHost`**:
     - Wire to real `chatStore`, load `/api/chat/history` sessions into `SessionSidebar`, load `/api/settings/ai` models/personas, connect `WS /ws/agent/:slot`, and send real user turns via `POST /api/agent/send` (keeping benchmark stream hook intact).
     - Wire real `PreviewPanel` inside the split pane so clicking files in `TurnChangedFilesDrawer` opens real files/diffs from `/api/sandbox/*` and `/api/change/*`.
  3. **`PreviewHost`, `SettingsHost`, `PetHost`, `PluginHost`**:
     - Pass real `DaemonClient` (or live data hooks) so Settings loads/saves real appearance & AI settings, Preview loads real workspace tree & files, and secondary plugins load real daemon state instead of empty defaults.
- **Verification**:
  - `cargo test --manifest-path lunac-daemon/Cargo.toml`
  - `cd app-electron; npm run typecheck; npx vitest run`
  - Live `browser` visual inspection of `http://localhost:5173/?window=launcher` and `?window=chat` against live `lunac-daemon`.

---

## `VP-02` — Launcher & Global Settings 1:1 Visual Polish (`Status: DONE — Icon Migration + Browser Visual QA Verified`)
- **Reference**: `archive/app-flutter/lib/search/search_page.dart`, `archive/app-flutter/lib/search/settings_panel.dart`, `archive/app-flutter/lib/search/settings/settings_appearance_pane.dart`.
- **Requirements**:
  - Fix the giant empty black box: Launcher renders as a sleek floating search bar (`680px` wide, `56px` bar height, `#1A1A1F` surface, `1px solid rgba(255,255,255,0.10)`, `14px` radius, crisp elevation shadow). When empty, show a compact grid/list of recent apps + built-in plugin quick-launch chips (with crisp monochrome SVG icons, subtitles, and keyboard badges) — NO empty dark void!
  - Add IPC dynamic window-height resizing (`window.lunac.resizeLauncher(height)`) so Electron's transparent launcher window shrinks/expands cleanly to fit content.
  - Polish Global Settings sidebar + Appearance pane (theme presets, WCAG >= 4.5:1 live mini preview, clean typography & spacing).

---

## `VP-03` — AI Chat Workbench 1:1 Visual Polish (`Status: PENDING`)
- **Reference**: `archive/app-flutter/lib/search/chat_panel.dart`, `chat_session_sidebar.dart`, `chat_markdown.dart`, `advisory_overlay.dart`.
- **Requirements**:
  - Exact 3-tier dark elevation (`#141417` sidebar, `#1A1A1F` main chat canvas, `#232329` raised input card).
  - Polished `224px` session rail, `40px` unified header with animated top-left `AI 助手` advisory pill, `1400px` centered `14.5px`/`1.35` bright Markdown, clean Antigravity-style `TurnChangedFilesDrawer`, `0px` docked status strip, raised input card with top-left Persona selector + bottom toolbar (`+`, Model, 4 thinking effort pills, Run Mode, Send/Stop).

---

## `VP-04` — Preview Workspace IDE 1:1 Visual Polish (`Status: PENDING`)
- **Reference**: `archive/app-flutter/lib/search/sandbox_panel.dart`.
- **Requirements**:
  - Polished top-left 4 `HoverRevealButton` actions, 3-level `WorkspaceSessionTree`, draggable tabs, dark-themed Monaco Editor & DiffEditor (matching `#1A1A1F`), clean Markdown Preview, and dark-themed `xterm.js` terminal.

---

## `VP-05` — AI Settings & Secondary Plugin Windows Visual Polish (`Status: PENDING`)
- **Reference**: `archive/app-flutter/lib/search/ai_settings/*`, `pet_panel.dart`, `music_panel.dart`, `proxy_panel.dart`.
- **Requirements**:
  - Visual alignment of all 5 AI Settings panes (Models, Tools/MCP, Skills/Packs, Personas, 3-section Usage & Cost, Mind Graph) + Pet Console + Music/Proxy/OCR/Market panels.

---

## `VP-06` — Rebuild & Deploy Verified Electron v2.0.0 to `D:\Lunac-2` (`Status: PENDING`)
- **Requirements**:
  - Rebuild `lunac-daemon.exe` & `app-electron` via `scripts/verify-v3.ps1 -Full`.
  - Install/stage into `D:\Lunac-2` and verify real-machine launch with live apps, plugins, chat, preview, and settings (keeping `D:\Lunac\config\ai.json` untouched).

---

## `VP-07` — Built-in Preview Browser Pane + Visual Pointer & Minimal Thinking HUD (`Status: PENDING`)
- **Scope**: `app-electron/src/renderer/windows/preview/{PreviewPanel.tsx,BrowserPreviewTab.tsx,browserHudScript.ts}`, `core-agent/src/tools.rs` (browser action/thinking status events).
- **Requirements**:
  1. **Built-in Browser Tab**: Embed controlled `WebBrowser` sessions directly inside a Preview Workspace tab using Electron `<webview>` / `WebContentsView` (no stray external browser windows).
  2. **Visual Pointer Overlay (Shadow DOM, `pointer-events: none`)**:
     - Smoothly glide a custom SVG pointer (`260ms cubic-bezier(0.22, 1, 0.36, 1)`) to the target element's center `(x, y)` before each click/hover/type action.
     - Render a `450ms` click ripple + `1.5px` target element highlight box on click, and a tiny `"正在输入…"` micro-pill during text input.
  3. **Minimal Thinking Status Pill (Zero Raw Reasoning)**:
     - Bottom-center frosted status capsule (`rgba(20,20,24,0.82)`, `backdrop-filter: blur(8px)`) showing a pulsing dot + **`AI 正在思考…`** between actions (strictly never displaying raw reasoning text), switching to **`正在点击…` / `正在滚动…` / `正在加载…`** during actions, with a right-aligned **`手动接管 / 停止`** button.
  4. **Zero Idle Overhead**: Mount overlay only while a browser task is active and tear down immediately on idle (`< 0.3%` active GPU, `0%` idle).
