# Lunac 仓库工程铁律（AGENTS.md）

> 本文件由 core-agent 的项目记忆机制（`AGENTS.md`）自动加载，**只在本仓库生效**。
> 通用引擎 `core-agent` 的固定提示词里只保留跨项目普适的工程纪律；凡涉及本仓进程名、
> 路径、Electron/DWM API、PowerShell 约定的规则一律写在这里，不再污染通用常量。
> 详细版见 [`docs/COMMANDER-PLAYBOOK.md`](./docs/COMMANDER-PLAYBOOK.md) 与
> [`docs/forbidden.md`](./docs/forbidden.md)（后者优先级最高）。

## 工程铁律

1. **四端闭环**：交付前必须确认 **生产者 → 传输/路由 → 消费者 → 持久化/UI** 四端全部接通，
   禁止只做后端路由 + 单测、前端/主进程无人调用的半成品。
2. **单调度源**：同一副作用（如 Launcher 窗口尺寸 `resizeLauncher` / `setBounds`）只允许
   **唯一一个调度入口**，禁止多个 `useEffect` / 定时器抢同一资源。
3. **DWM 安全红线**：禁止在 `console-message` / IPC 回调里同步触发 Win32 模态循环 ——
   `Menu.popup()`、透明 WebGL 窗 `setBounds()`、`BrowserWindow.showInactive()` 必须经
   `setImmediate` 延迟并加防重入（高频调用还须节流/防抖）。
4. **PowerShell 5.1 编码红线**：由 PowerShell 写给 Node/Rust 读取的 JSON 必须是 **无 BOM UTF-8**
   （`New-Object System.Text.UTF8Encoding($false)` + `[System.IO.File]::WriteAllText`），
   禁止 `Set-Content -Encoding UTF8`；`.ps1` 里禁止 `//` 注释。
5. **绝不强杀运行中的 `Lunac.exe` / `lunac-daemon.exe`**：禁止强杀运行态的 `D:\Lunac\Lunac.exe`
   与 `lunac-daemon.exe`（见 `docs/forbidden.md`）。
6. **核心引擎普适性铁律**：`core-agent` / `indexer` / `lunac-core` 零项目特例硬编码 —— 不得出现
   本仓专属的进程名、路径、语言或框架常量判断；所有仓库特定规则一律通过 `.gitignore` /
   `AGENTS.md` / `.lunac/gates.json` 外部注入，换一个仓库即可直接复用。
7. **多语言与未知文件优雅降级**：AST / 符号大纲工具遇到不支持的语言、内嵌脚本（`.vue` /
   `.svelte` / `.ipynb` / 模板内 JS 等）或超长文件时，必须平滑降级至轻量通用大纲，
   严禁报错、panic 或卡死主流程。
8. **高内聚拆分与双轨巨石评测**：新增模块单文件 ≤ 1,000 行（超限先拆再写）；任何 Agent 核心
   引擎改动必须通过「本仓 + 外部异构项目」双轨巨石实战评测（T1–T5），单仓自测不算通过。
