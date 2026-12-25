# Lunac 指挥模型 × 力工协作与运行态验收规范（Commander Playbook）

> **适用对象**：所有接入 Lunac 仓库的指挥模型（大脑）与独立执行代理（力工）。
> **优先级**：仅次于 [`forbidden.md`](./forbidden.md)，高于一切临时习惯；每次新会话开始、派发工单前必须先对照本规范。

---

## 1. 大脑与力工的职责边界

| 角色 | 负责什么 | 禁止什么 |
|---|---|---|
| **大脑（指挥模型）** | 1. 派发前读穿整条调用链（UI → IPC → 主进程 → daemon → 落盘）<br>2. 把跨层架构、状态机不变量、精确改动文件和验收标准定死<br>3. 每次力工完成后逐行审查 `git diff`<br>4. 审查发现的 **1–3 行极小错**（如注释符号、漏一个参数、拼写）可直接就地修掉，不再为 2 个字符额外等一轮力工<br>5. 负责真实运行态验收与合并发布 | 1. 禁止把模糊症状直接抛给力工让其猜架构<br>2. 禁止只看「编译通过 + jsdom 单测绿」就宣布交付<br>3. 禁止大块业务代码绕过力工直接手写 |
| **力工（执行模型，默认 OpenCode Go `deepseek-v4.1-flash`，禁止 `-fast`）** | 1. 严格按工单指定的边界文件与不变量施工<br>2. 保持改动最小、高内聚，补齐对应单测<br>3. 运行指定测试并走完轻量自审门 | 1. 禁止擅自扩大改动面或修改未授权文件<br>2. 禁止自行执行 `hot-deploy.ps1` 推送线上或强制结束 `Lunac.exe`<br>3. 禁止在跨层状态里继续叠 `useEffect` 打地鼠 |

---

## 2. 四条反返工铁律

### 铁律 1：整链路收口，禁止打地鼠式叠补丁
- **状态单一来源**：同一资源（如 Launcher 窗口尺寸、桌宠动作链播放状态）只允许**唯一一个调度入口**，禁止多个 `useEffect` / 定时器同时抢同一个副作用（如 `resizeLauncher` / `setBounds`）。
- **四端闭环验收**：任何功能交付前必须确认 **生产者 → 传输/路由 → 消费者 → 持久化/UI** 四端全部接通。禁止出现「后端写了路由和单测、但前端/主进程根本没人调」的半成品。
- **巨石文件减负**：修改超过 1000 行的文件（如 `WindowRouter.tsx`、`host.html`、`PetConsole.tsx`）时，优先将新增或正在重构的独立职责抽成小模块（附单测），避免轻量模型顾此失彼。

### 铁律 2：跨进程与 Windows DWM 安全红线
- **禁止在 `console-message` / IPC 回调内同步阻塞或触发 Win32 模态循环**：`Menu.popup()`、透明 WebGL 窗 `setBounds()`、`BrowserWindow.showInactive()` 必须经 `setImmediate` 延迟（高频调用如打字机气泡还须节流/防抖），并加防重入保护。
- **透明 WebGL 窗韧性**：桌宠显示窗必须监听 `webglcontextlost`（阻止默认销毁）与 `render-process-gone`（记录原因并自动恢复）。
- **PowerShell 5.1 编码红线**：所有由 PowerShell 写给 Node/Rust 读取的 JSON 文件（`current.json`、`*.staging.json`、`self-update.json` 等）**必须使用无 BOM UTF-8**（`New-Object System.Text.UTF8Encoding($false)` + `[System.IO.File]::WriteAllText`），禁止使用 `Set-Content -Encoding UTF8`。

### 铁律 3：运行态硬验收（禁止假交付）
每次向用户交付「已修复 / 已更新」前，必须完成以下硬核对，**全部通过才可汇报**：
1. **代码与测试**：逐行审完 `git diff`，对应 `vitest --pool=threads` / `cargo test` 全绿，脚本过 `Parser::ParseFile` 零语法错。
2. **构建与部署口径一致**：
   - 前端改动 → `hot-deploy.ps1` 自动重编前端并核验 `D:\Lunac\cache\hot-renderer\current.json` 首字节为 `123`（`{`，无 BOM）且新产物包含目标符号/样式。
   - Rust 后端 / `host.html` 改动 → 核验 `lunac-daemon.exe` 已重编并落盘（或完成原子替换）。
   - Electron 主进程 / Preload 改动 → **必须同步生成 `app.asar.staging`（`-IncludeAsar`）并明确告知用户需要一次「立即重启」换壳**；绝不把未换壳的主进程改动说成「已生效」。
3. **运行态冒烟脚本**：执行 `npm run check:runtime-smoke`（`scripts/smoke-runtime.mjs`），自动校验热包清单无 BOM、staging 完整性、live daemon 核心接口响应与无崩溃退出。

### 铁律 4：合并发布节奏，减少用户打断
- 关联问题（尤其是同时涉及主进程与后端的）串联修完、统一审查验收后，**一次性全量热推 / 换壳**，让用户只需重启实测一次。
- 绝不强杀正在运行的 `D:\Lunac\Lunac.exe` / `lunac-daemon.exe`（参见 [`forbidden.md`](./forbidden.md)）。

### 铁律 5：防巨石化 3 条硬规范（`monolith-growth` 自动门禁）
1. **新文件上限**：新建源码文件（`.ts` / `.tsx` / `.rs` / `.css`，**不含纯单测**）默认 **≤ 600 行**，硬上限 **800 行**；超过必须按子职责拆文件（新建源码文件 `> 800 行` 会被 `monolith-growth` 打回）。
2. **历史巨石「只减不增」止血原则**：凡现存已超过 **1,500 行** 的巨石文件（如 `core-agent/src/lib.rs`、`tools.rs`、`WindowRouter.tsx`、`ChatStream.tsx`、`ChatInputCard.tsx`、`PreviewPanel.tsx`），**禁止**继续往里塞新组件、新工具函数或新大段业务逻辑；新增逻辑超过 ~40 行时必须独立新建子模块，原巨石文件只保留 **5–15 行胶水接入**（单回合非测试行数净增 > 80 行会被 `monolith-growth` 打回）。
3. **写前 4 行契约加一问**：动到 > 1,500 行的文件时，契约中必须显式写明「**新增逻辑落在哪个新子模块，避免膨胀原文件**」。

---

## 3. 扩展独立文档约定
后续若新增专题文档（如架构拆分清单、子系统设计稿、发布手册），统一放入 `docs/` 并在 [`docs/README.md`](./README.md) 登记「用途 + 何时必读」，确保任意新会话的指挥模型都能第一时间按索引加载。
