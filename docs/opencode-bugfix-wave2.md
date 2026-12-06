# Lunac v3 Real-Machine Bugfix Wave 2 (`Batch A` → `Batch B` → `Batch C`)

> **Supervision Protocol**: Antigravity acts as Architect & Supervisor; OpenCode CLI executes Batch A, Batch B, Batch C cleanly in order, runs full verification (`npm run typecheck`, `npx vitest run`, `cargo test` / `cargo check`), and makes one atomic git commit per batch.
> **Hard Redlines**: ZERO emojis in code/UI/docs; NEVER touch `D:\Lunac\config\ai.json`; preserve all existing tests.

---

## Batch A: Launcher Main Search & Left Attachment Drawer (`BF-L1 .. BF-L7, BF-L9`)

1. **L1 (`Esc` Two-Stage Behavior)** (`LauncherWindow.tsx`):
   - When `settingsOpen` is true -> `Esc` closes Settings.
   - Else when `query.trim().length > 0` -> `Esc` clears `query` to `""` (keeps window open!).
   - Else (empty `query`) -> `Esc` hides/closes the Launcher window (`onClose()`).
2. **L2 (Real App Icons + Hide App Path Subtitle)** (`lunac-daemon/src/routes/core.rs` + `ResultList.tsx` + `WindowRouter.tsx`):
   - Ensure apps returned by `/api/core/search` carry real icons (or load via `/api/core/icon?path=...` returning PNG/base64 icon extracted on Windows via `lunac_core::icons` / shell icon cache); render real `<img>` in `ResultList.tsx` with clean fallback badge only if icon fails.
   - For `kind === "app"`, do NOT display the file-system path subtitle below the app title (hide subtitle on app rows for a clean look).
3. **L3 (Pinyin Fuzzy Search)** (`ResultList.tsx` + `lunac-daemon` / `lunac-core`):
   - Ensure Chinese full-pinyin, pinyin initials (e.g. `zs` -> `助手`, `dp` -> `桌宠`, `wyy` -> `网易云`), and subsequence fuzzy matching work seamlessly in both `filterLauncherResults` (frontend) and `/api/core/search` (daemon, using existing `pinyin` crate in `lunac-core`).
4. **L4 (Double-Click Search Input -> Detailed Search Mode)** (`LauncherWindow.tsx` + `WindowRouter.tsx`):
   - Double-clicking `.lunac-launcher__input` toggles a **Detailed Search** mode (shows a compact filter bar / switches to full file & content search scope) with a clear active indicator and Esc/second-double-click to exit.
5. **L5 & L9b (Auto-Read Clipboard Files, Text & ShareX In-Memory Screenshots)** (`LauncherWindow.tsx` + `WindowRouter.tsx` + `crates/lunac-core/src/clipboard.rs` + `lunac-daemon/src/routes/core.rs`):
   - When Launcher becomes visible/focused, automatically poll `/api/core/clipboard` once (deduped by content fingerprint so it never re-adds cleared items):
     - If clipboard holds files (`CF_HDROP`) OR an in-memory screenshot (e.g. ShareX `CF_DIB` / `CF_BITMAP`, saved by `clipboard::image_files()` to `<root>/cache/media/clipboard/<hash>.png|bmp`), automatically attach the **real on-disk path** to the left attachment drawer (NEVER a bare `"image.png"` that fails with "文件不存在"!).
     - Also when user pastes an in-memory image via `Ctrl+V` (`event.clipboardData.files` with no real disk path), save it via Electron IPC (`lunac:save-clipboard-image`) or daemon `/api/core/clipboard` so the attached path is ALWAYS a real readable file on disk for bubble preview!
     - If clipboard holds plain text (and wasn't already dismissed), expose it cleanly for quick paste / recognition.
6. **L6 (Empty Query Top-4 = Recently Opened Apps/Commands/Files + Bottom-2 Fixed)** (`WindowRouter.tsx`):
   - When `query.trim() === ""`:
     - Top 4 items MUST be strictly the **most recently opened** items from `recency` (`coreRecency()`), prioritizing real apps/files/commands that the user actually opened (do NOT fill top 4 with untouched `ms-settings:*` system settings like Bluetooth/Sound/Display!). Only fall back to top indexed apps if recency has fewer than 4 entries.
     - Bottom 2 items are ALWAYS fixed: `AI 助手` + `网页搜索`.
7. **L7 (Right-Click Context Menu on Result Rows)** (`ResultList.tsx` + `LauncherWindow.tsx` + `tokens.css`):
   - Right-clicking any result row opens a sleek dark Lunac context menu (`打开`, `打开所在目录`, `复制路径`, `发送到 AI 助手`, `从最近记录移除`), closing on outside click / Escape.
8. **L9 (Left Attachment Drawer Seamless Unified Geometry & Styling)** (`PasteDrawer.tsx` + `LauncherWindow.tsx` + `tokens.css`):
   - Remove the top-right `×` (close all) button from the drawer header.
   - Remove `"已附加 N 项"` text from the bottom dock; replace `"清空"` with a crisp **trash-can SVG icon** button aligned bottom-right.
   - Flush-dock the left drawer directly against the main Launcher card (`gap: 0`): combined outer shape forms **one single 4-rounded-corner rectangle** (drawer has left top/bottom radius, right radius `0`; launcher when drawer is open has left radius `0`, right top/bottom radius) separated by a single `1px` vertical hairline border.
   - Align the bottom edge of the left drawer **flush with the bottom edge of the launcher result list** (`align-items: stretch` on `.lunac-launcher-row`).
   - Match the left drawer background color **identically** to the main launcher card background.

---

## Batch B: AI Plugin Header, Independent AI Settings, Notifications, Approvals & Friendly Errors (`BF-A1 .. BF-A6`)

1. **A1 (Minimal Top-Left Header + Sidebar Toggle + Unified Notification Capsule)** (`ChatWindow.tsx` + `AdvisoryHeaderPill.tsx` + `AdvisoryOverlay.tsx` + `WindowRouter.tsx`):
   - Top-left of Chat window keeps ONLY: `[Hide/Show Session Sidebar icon button]` + `AI 助手` (remove duplicate top-left `搜索 Ctrl+P` and `预览` buttons).
   - When the Preview Workspace opens, **automatically hide the left session sidebar** AND set the sidebar toggle button to **disabled / dimmed**; restore when Preview closes.
   - Ensure `AdvisoryHeaderPill` + `AdvisoryOverlay` is mounted and receives ALL AI plugin notifications (warnings, tool errors, network alerts, self-bootstrap notices, approvals).
2. **A2 (Independent AI Settings Surface)** (`WindowRouter.tsx` + `ChatWindow.tsx` + `AiSettingsWindow.tsx`):
   - Clicking `AI 设置` in the Chat sidebar MUST open the **dedicated `AiSettingsWindow`** (providers, models, personas, skills, MCP, MindGraphPane self-bootstrap diff review) inside the AI window (or dedicated AI settings view) — NEVER opening the global Launcher settings!
3. **A3 (Working Bottom-Left `+` File Attachment Button + Custom Lunac File Picker)** (`ChatInputCard.tsx` + `WindowRouter.tsx` + new `FilePickerModal.tsx`):
   - Wire the bottom-left `+` button on `ChatInputCard` to open a custom Lunac-themed file/folder picker modal (browsing workspace & common directories via daemon filesystem route, multi-select files/folders to attach as chips onto the input card).
4. **A4 (Fixed Right-Edge Preview Pull Tab + Live File/Command Capsule + Independent Approval Mode Modal)** (`ChatWindow.tsx` + `ChatInputCard.tsx` + `tokens.css`):
   - When files enter the preview workspace OR a background command is running, render an `icon + count` capsule badge right below the preview pull tab.
   - **CRITICAL**: When the preview workspace expands, the preview pull tab MUST stay **anchored at the right edge of the chat area (the divider between chat and preview)** — NOT moving to the far right edge of the preview pane! Flip its arrow icon direction and highlight its border & `预览` label when open.
   - Make the bottom-right `白名单` (approval mode) pill clickable and open a **dedicated centered modal** matching the `人格` modal style (`白名单 / 逐次询问 / 完全自动` with clear descriptions).
5. **A5 (Backend Sync Verification for Persona, Model, Thinking Effort & Approval Mode)** (`WindowRouter.tsx` + `lunac-daemon/src/routes/agent.rs` + `core-agent`):
   - Verify changing persona, model, thinking effort, or approval mode persists via `lunac-daemon` AND is passed into active/subsequent `core-agent` turns so the backend actually respects the selected settings.
6. **A6 (User-Friendly Error Classification + Exponential Backoff Retry + Network/DNS Refresh on AI Close)** (`core-agent/src/http.rs` / `transport.rs` + `crates/lunac-core/src/agent.rs` + `ChatStream.tsx` + `AdvisoryOverlay.tsx`):
   - Classify errors cleanly into distinct user-friendly categories (**网络/DNS 连接异常**, **模型鉴权/配额/限流**, **工具执行/权限/路径异常**); show plain-language explanation + actionable suggestion by default, tucking raw commands/stderr inside an expandable "技术详情" fold.
   - Replace fixed-interval port/request retries with **exponential backoff** (`500ms → 1s → 2s → 4s` with jitter).
   - When the AI plugin window closes or network/proxy config changes, trigger HTTP client / DNS refresh on the daemon/agent side so users do NOT have to restart all of Lunac to resume chatting.

---

## Batch C: Preview Workspace Top Bar, File Tree, Browser Tabs & Embedded Terminal (`BF-P1 .. BF-P3`)

1. **P1 (Unified Preview Top Bar + Fixed Window Controls + Centered 450px Search)** (`ChatWindow.tsx` + `PreviewPanel.tsx` + `tokens.css`):
   - When the preview workspace opens, keep the 3 window control buttons (`置顶 / 最小化 / 关闭`) **fixed at the right edge of the chat header** (do NOT move them to the far right of the preview pane!).
   - Use the top row of the expanded preview area for the preview toolbar: 4 preview action icons on the left + **centered `450px`-wide Universal Search bar** (`Ctrl+P`), matching the exact background color of the top window header with a subtle divider line.
2. **P2 (Restore File Tree Sidebar + Browser-Style File Tabs + Trae-Style Embedded Terminal)** (`PreviewPanel.tsx` + `WorkspaceTree.tsx` + `tokens.css`):
   - Restore the collapsible left file-tree sidebar inside the Preview Workspace with ONLY two tabs: **`会话` | `所有文件`** (remove `AI 改动` tab).
   - Restore browser-style multi-file tab strip at the top of the editor area (click to switch files, `×` to close tabs).
   - Make the Terminal toggle a **Trae-style embedded bottom/inline drawer button** inside the workspace rather than replacing the entire workspace view.
3. **P3 (Restore Clean Independent Side Chat / Computer-Use Session Isolation)** (`SideChatDrawer.tsx` + `ChatWindow.tsx` + `WindowRouter.tsx`):
   - Ensure the independent side-question / computer-use session drawer is cleanly separated from the main chat transcript and opens/closes without polluting main session state.
