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
