# Lunac v3 OpenCode Execution Sprint (`VP-11` → `VP-10` → `VP-08` → `VP-09`)

> **Supervision Protocol**: Antigravity acts as Architect & Supervisor; OpenCode CLI executes each milestone cleanly in order, runs full verification (`cargo test` / `npm run typecheck` / `npx vitest run`), and makes one atomic git commit per milestone.

## Global Hard Redlines (MUST OBEY)
1. **NEVER touch or modify `D:\Lunac\config\ai.json`** (or any production data under `D:\Lunac\`). Real-machine test installs target `D:\Lunac-2` ONLY.
2. **Zero emojis** in code, UI, comments, or docs.
3. **Preserve all existing tests**: every `cargo test` and `vitest` suite must stay green.
4. **Match Lunac's visual design tokens**: `#16181b` window bg, `#1b1e22` surface, `#222429` elevated surface, `#cfc8bb` warm-alabaster accent, `#f2f1ee` primary text, 1px hairline borders, M3 pill switches.

---

## Milestone 1: `VP-11` (CMD-091 5-Bucket Layout) + Option A Rust/WebView2 4-Page Dark Installer
1. **CMD-091 5-Bucket Directory Alignment**:
   - Update `app-electron/electron-builder.yml` & `scripts/build-release-v3.ps1`: move `agent.exe` from `extraFiles` root into `extraResources` (`resources/agent.exe`).
   - Update `app-electron/src/main/paths.ts` and `crates/lunac-core/src/agent.rs` so `agent.exe` resolves from `resources/agent.exe` first (keeping root fallback for dev/legacy).
   - Update `app-electron/src/main/index.ts` startup: ensure `<root>/{config,state,extensions/local,extensions/market,workspace,cache}` exist, and safely migrate any stray `<root>/resources/{cache,state}` up to `<root>/{cache,state}` (never overwriting existing files).
2. **Option A Standalone Rust + WebView2 4-Page Dark Installer (`installer-v3/`)**:
   - Create a lightweight Rust binary crate `installer-v3/` (using `webview2-com`, `windows`, `zip`/`flate2`, `serde_json`) rendering a frameless `640×460` dark Lunac-themed 4-page HTML/CSS/JS wizard:
     - **Page 1 (Welcome & Mode)**: Lunac logo + version + auto-detect Fresh Install vs Upgrade (explicitly noting `config/ai.json`, `chat.db`, `mind.db`, `memory/` are preserved).
     - **Page 2 (Location & Layout)**: Install path picker + free disk space + compact 2-line CMD-091 layout preview (`resources/` engine vs 5 top-level data buckets) + 3 M3 switches (`创建桌面快捷方式`, `创建开始菜单快捷方式`, `开机自启`).
     - **Page 3 (Preferences & Upstream Extensions — Skippable, Strategy 1)**:
       - Global hotkey recorder button (default `Alt+Space`), Mascot mode (`黑猫形态 / 黑猫少女 / 关闭`), Default search engine (`Google / Bing / Baidu`).
       - **Strategy 1 Upstream Extensions Checklist**: checked items are written to `<root>/config/plugins/pending-install.json` (zero network blocking during install; Lunac downloads them asynchronously after launch).
     - **Page 4 (6-Step Atomic Install & Done)**:
       1. Gracefully terminate running `Lunac.exe` / `lunac-daemon.exe` / `agent.exe` inside target dir.
       2. Create canonical CMD-091 5 top-level buckets.
       3. Migrate stray `<root>/resources/{cache,state}` to top-level & remove loose root `agent.exe`.
       4. Extract payload (`Lunac.exe`, DLLs, `locales/`, `resources/*`, `extensions/local/*`).
       5. Write initial preferences + `pending-install.json` (**NEVER overwrite existing `config/ai.json`**).
       6. Create shortcuts + uninstall entry (defaulting to keeping `config/` & `state/`) -> Done screen with `立即启动 Lunac`.
   - Add unit tests in `installer-v3/` covering 5-bucket creation, stray `resources/{cache,state}` migration, `ai.json` preservation, and `pending-install.json` generation.
   - Wire `pending-install.json` detection into `lunac-daemon` / `app-electron` startup so queued upstream extensions are surfaced/downloaded non-blockingly on first launch.

---

## Milestone 2: `VP-10` Self-Bootstrap (`mind_proposals`) Root Fix + Dual-Pane Diff Review Panel
1. **Backend (`crates/lunac-core/src/mind_graph.rs`)**:
   - Replace discrete 4-tier `SessionFacts::surprise()` (`0.30/0.50/0.70/0.85`) with continuous scoring combining semantic novelty (1 - max token Jaccard/cosine similarity against existing `mind_nodes`), user correction / failure recovery weight, and tool/skill diversity (`0.0..1.0`).
   - Add structured proposal fields (`target_path`, `before_text`, `after_text`, `rationale`, `source_excerpt`) with backwards-compatible SQLite `ALTER TABLE` migration. Never clip `after_text` at 320 chars or dump raw user prompts into `after_text`.
   - Extract concise anti-pattern rules when `user_correction == true`.
   - Add unit tests verifying continuous surprise variance (no `0.70/0.85` lock) and structured `before_text` / `after_text` / `source_excerpt` separation.
2. **Daemon + Frontend (`lunac-daemon` + `app-electron`)**:
   - Expose structured proposal fields via `/api/mind/proposals`.
   - Upgrade Mind Proposals UI with compact list cards (`title + target_path + +N/-M + novelty%`) and an **independent dual-pane Diff review panel**: left pane toggles original target rule vs `source_excerpt`; right pane shows Monaco Diff (`before_text` → `after_text`) + `rationale` + `采纳写入 / 微调采纳 / 驳回`.

---

## Milestone 3: `VP-08` Preview Workspace Right-Edge Pull Tab & Window-Expansion
1. Add a right-edge pull tab on `ChatWindow` (keeping left session sidebar intact) displaying live modified file count and active running command status.
2. Add Electron IPC `lunac:expand-chat-window` in `app-electron/src/main/index.ts` & `preload/index.ts` that expands the Chat window width outward when opening the Preview workspace (checking `screen.getDisplayMatching(bounds).workArea` and shifting `x` left if near the right monitor edge; falling back to in-window split only at max workArea width) and restores width when collapsed.
3. Add Vitest unit tests covering pull-tab state, live status badge, and expand/collapse IPC calls.

---

## Milestone 4: `VP-09` Antigravity-Style Compact Action Stream & Top Workspace Universal Search
1. **Compact Action Stream (`ChatStream.tsx`)**:
   - Default-collapse verbose thinking blocks and shell tool outputs into crisp single-line action summaries (`已分析 <file>`, `已修改 <file> (+N/-M)`, `已运行 <cmd>`), preserving click-to-expand raw text and jump-to-diff.
2. **Top Workspace Universal Search (`Ctrl+P` / Top Bar in `PreviewPanel.tsx` / `ChatWindow.tsx`)**:
   - Instant unified search across 4 sources: session titles (`chat.db`), workspace files (`file-index`), built-in commands (`Review / Open File / Terminal / Browser / Side Question`), and modified file line hunks (`change_review` -> direct jump to Monaco Diff line).
3. Add Vitest unit tests covering action-line collapsing/expanding and 4-source universal search filtering.
