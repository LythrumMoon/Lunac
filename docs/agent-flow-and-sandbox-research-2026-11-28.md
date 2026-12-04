# Lunac Agent 对话流审查、真沙箱终端与后台 Computer Use 架构调研方案

> 日期：2026-11-28
> 范围：Lunac v2（`app-flutter/` + `app-flutter/rust/` + `core-agent/`）
> 性质：架构审查与可落地技术设计文档（对应用户需求：Agent 整体对话流审查、真沙箱终端接入、预览区非干扰后台并行 Computer Use、Codex Tools / Skills 与外部优质方案借鉴）

---

## 一、当前 Agent 整体对话流全链路审查

### 1.1 端到端时序架构

```mermaid
flowchart TD
    U["用户输入 / 附件胶囊 / Slash 命令 (chat_panel.dart)"] --> S["userMessagePayload + FFI sendAgentLine (platform/agent.dart -> agent.rs)"]
    S --> I["core-agent stdin 线程 (main.rs:7648)"]
    I -->|control_response / tool_control / pause| C["即时控制通道"]
    I -->|User / SetHistory / Compact| M["主事件循环 (main.rs:7740)"]
    M --> P["Turn 前置: MCP 变更检测 -> 项目 MCP 信任门 -> UserPromptSubmit Hook -> 记忆作用域解析"]
    P --> Q["run_query(): system/init -> 图像加载 -> 记忆注入 history[0] -> goal_anchor"]
    Q --> R["Round 循环开始: drain_steering() 检入插话或暂停"]
    R --> CMP["上下文压缩: Drop (>0.95) / ElideCold / Elide (>0.85) + 刷新记忆快照"]
    CMP --> BUD["预算门控: 任务预算 / 轮次预算 / 自动续轮或收尾提示"]
    BUD --> LLM["HTTP POST + SSE 流式读取 (400/429/5xx 降级与重试)"]
    LLM --> OUT["stream_event 增量 -> usage_delta -> message_stop -> 完整 assistant 事件"]
    OUT -->|无工具调用| EXIT["轮末 drain_steering() -> 合并用量 -> result -> Stop Hook"]
    OUT -->|含工具调用| APP["PreToolUse Hook -> explain_first -> PermissionRequest -> second_review -> 审批卡"]
    APP --> EXEC["plan_tool_batches(): 连续 Subagent/ReadOnly 并行, 其余串行"]
    EXEC --> POST["懒加载子目录 AGENTS.md -> 汇总后台任务 -> 安全告警 -> Stuck/FailStreak 熔断 -> 检查点"]
    POST --> R
    EXIT --> FIN["save_checkpoint -> flush_turn_conclusions -> 候选提取/能力路由 -> 冷却反射复盘"]
    FIN -.->|stdout JSON 行 -> agent.rs 队列 (cap 4000) -> Dart 40ms 轮询| U
```

### 1.2 现状优点（已具备的工业级能力）

1. **防御完备的多级上下文压缩**：支持 `Drop` / `ElideCold` / `Elide` 三档滞回压缩、`PreCompact` Hook、压缩后摘要与结论索引恢复，并在压缩时同步刷新记忆快照。
2. **多层安全与审批闭环**：`PreToolUse` -> `explain_first` -> `PermissionRequest` -> 本地 `second_review` 复审 -> 前端 `auto` / `allowlist` / `ask` 策略与安全账本（`security_ledger`）完整串联。
3. **只读工具与子代理自动并行**：`plan_tool_batches` 自动将相邻 `ReadOnly` / `Subagent` 批处理并发执行，显著压缩检索阶段延迟。
4. **过程防呆机制**：内置 `is_stuck` 死循环检测、`fail_streak` 连续失败熔断、每轮检查点持久化（`save_checkpoint`）与 `steer:"insert"` 运行中插话机制。

### 1.3 建议补充的关键缺失环节（按收益优先级排序）

| 优先级 | 缺陷 / 缺失环节 | 当前表现与根因 | 建议加入的机制 |
| --- | --- | --- | --- |
| **P0（本轮 `CMD-038` 已落地）** | **流式响应与工具执行期无法立即中断** | `{"type":"pause"}` 仅在等待审批或轮首 `drain_steering()` 时生效；SSE 生成中、重试休眠中、前台 Shell/子代理运行中点击停止按钮无反馈且必须等整轮结束 | 引入进程级 `TURN_CANCEL` 原子位：收到 `pause` 立即置位、终止所有非托管前台 `SHELL_CONTROLS` 进程树、穿透到前台 `ForkSpec.cancel`、SSE 以 100ms 切片检查并立刻中断；前端即刻切换“正在停止…”态 |
| **P0（本轮 `CMD-038` 已落地）** | **思考/任务展开时中间小输出错位跳底** | `flushSection()` 会把最后一条 `assistant` 文本从 `sectionBody` 移除并始终渲染在 `_TaskDrawer` 外部下方，导致展开时步骤顺序被破坏且随任务推进不断跳底 | 保留每条中间输出在 `sectionBody` 的原始时间顺序；将“折叠态底部提示”作为 `_TaskDrawer.collapsedFooter` 仅在收起时展示，展开时只停留在原输出位置 |
| **P1（强烈建议下一迭代）** | **网络中断导致整轮工具成果全部丢弃** | `finish_error()` (`main.rs:13810`) 直接调用 `history.truncate(base)`，若第 8 轮 SSE 断连，前 7 轮已完成的工具执行与上下文全部蒸发 | 新增 **Partial-Turn Commit**（部分回合保留）：在 `finish_error` 前保留所有已配对完成的 `(assistant tool_use, user tool_result)` 对，只截断未闭合的最后一轮，并允许用户一键“继续上一轮” |
| **P1（强烈建议下一迭代）** | **本地小模型链路“做了但未消费”** | `capability_route` 在 `run_query` **之后**运行且无消费者；`safety_prescreen` 在 `run_tool` 执行时异步发射，未提前进入审批卡；`memory_candidates` 仅落账本未进 UI/记忆复审 | 1) 将 `capability_route` 移至 `run_query` 前置阶段，自动决定是否开启 Thinking / 沙箱预览 / 推荐 Skill；2) 将 `safety_prescreen` 移至审批卡弹出前作为风险摘要标签展示；3) 将高频候选记忆在会话收尾或设置页提供一键采纳 |
| **P1** | **前台子代理执行期黑盒无进度** | 仅后台子代理写入 `task_progress` 到 `ChatModel.backgroundTasks`，前台 `Agent` 调用期间界面像卡死 | 前台 `Agent` 同样通过轻量 `task_progress` 流式回报当前步数与正在调用的工具名，折叠显示在对应工具卡片内 |
| **P2** | **事件投递依赖 40ms 轮询 + UI 线程同步写 stdin** | Dart 每 40ms 调 `lunac_agent_poll`，`sendAgentLine` 在 UI 线程直接写管道 | 升级为 `NativeCallable.listener` / Windows Event 通知唤醒 + `sendAgentLine` 走后台写入队列，消除空转唤醒与大消息卡顿 |
| **P2** | **结构化计划同步（`UpdatePlan`）** | 复杂多步任务缺少模型自维护的显式进度清单 | 借鉴 Codex CLI `update_plan`，让模型在任务抽屉头部维护实时步骤清单（`pending / in_progress / completed`），与 `/goal` 长任务天然联动 |

---

## 二、真沙箱终端与预览区非干扰后台 Computer Use 调研与设计

### 2.1 核心目标拆解

用户需求包含两个紧密衔接、但技术层次不同的能力：
1. **真沙箱终端（True OS-Enforced Sandbox Terminal）**：超越当前“路径字符串校验 + 命令黑名单”，提供由操作系统内核强制执行的文件系统边界、进程树回收、权限降级与网络管控。
2. **后台并行 Computer Use（预览区可视化、零干扰前台）**：在复杂任务中由 Agent 自主调用预览区运行独立电脑/浏览器操作，用户可在预览区实时观察或接管，同时**绝不抢占宿主桌面焦点、鼠标指针、键盘输入或剪贴板**（类似 macOS 独立虚拟显示器 / 云端沙箱后台并行任务体验）。

### 2.2 真沙箱终端：Windows 原生内核级方案（借鉴 OpenAI Codex CLI）

OpenAI Codex CLI 在 Windows 上已验证出一套无需虚拟机即可落地的真沙箱终端体系，结合 Lunac 现有 `core-agent/src/process_tree.rs`（Job Object）与 `app-flutter/rust/src/terminal.rs`（ConPTY），可直接升级为 **三档内核级沙箱**：

| 沙箱档位 | 适用场景 | Windows 内核强制机制 | 网络策略 |
| --- | --- | --- | --- |
| `read-only` | 代码审计、日志排查、只读分析 | **Restricted Token**（`CreateRestrictedToken` + `DISABLE_MAX_PRIVILEGE`）+ 低完整性级别（Low Integrity `S-1-16-4096`）+ Job Object（`KILL_ON_JOB_CLOSE` + 内存/进程数限额） | 默认禁网（AppContainer 无 `internetClient` 能力） |
| `workspace-write`（推荐默认） | 日常开发、构建、跑测试、脚本处理 | **Windows AppContainer**（`CreateAppContainerProfile` + `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`）仅对当前工作区目录与专用临时目录授予 `FILE_ALL_ACCESS` ACL，其余系统/用户目录（桌面、文档、浏览器 Cookie、SSH 密钥）内核级拒绝访问；配合 Job Object 强杀子进程树 | 默认禁网，可按任务声明白名单放行（或走 Lunac 内置代理做域名级审计） |
| `full-access` | 显式需要系统级安装的受审批任务 | 普通用户令牌 + Job Object + 显式审批卡 + 安全账本留痕 | 宿主网络 |

**为什么这是最适合 Lunac 的终端沙箱方案**：
- **零外部依赖、零镜像体积**：纯 Win32 API（`advapi32` / `userenv` / `kernel32`），复用现有 `windows = 0.61` 与 ConPTY，毫秒级启动。
- **真正绑定预览区终端**：复用 `terminal.rs` 的 ConPTY 输出流，当 Agent 调用 `sandbox_exec` 时，预览区直接切到“沙箱终端”标签实时滚动彩色输出，支持用户随时点击“停止”或切换为交互输入。

### 2.3 后台并行 Computer Use（不干扰前台）四条技术路线对比

在 Windows 上实现“后台电脑操作且绝不抢占用户键鼠”，业界与系统底层共有 4 条路线：

| 路线 | 技术原理 | 零干扰前台 | 覆盖应用范围 | 资源占用 / 启动耗时 | 部署门槛 |
| --- | --- | --- | --- | --- | --- |
| **路线 A：离屏 CDP 浏览器引擎（Edge / Chromium / WebView2 Headless + CDP）** | 启动独立 Profile 的无头/离屏浏览器；通过 CDP `Page.captureScreenshot` / `Page.startScreencast` 推帧到预览区，用 `Input.dispatchMouseEvent` / `Input.dispatchKeyEvent` 注入合成输入 | **100% 零干扰**（不碰宿主键鼠、焦点、剪贴板） | 所有 Web 应用、文档检索、表单/后台管理、本地 HTML/前端调试、PDF/表格预览（覆盖 ~80% 日常 Computer Use） | ~120 MB RAM / **< 0.5 秒** | **零门槛**（复用 Windows 系统自带 Edge/WebView2，开箱即用） |
| **路线 B：Windows 独立隐藏桌面（`CreateDesktopW` + `STARTUPINFOW.lpDesktop`）** | Win32 创建不可见次桌面 `"LunacBgDesktop"`，把目标程序起在该桌面；后台线程 `SetThreadDesktop` 用 `PrintWindow` 抓图，用 UI Automation / `PostMessage` 注入交互 | **95% 零干扰**（不切 `SwitchDesktop`，不影响主桌面；但无法使用全局 `SendInput`） | 传统 Win32 / WPF / 部分 Electron 应用；对强依赖前台 DXGI/DirectInput 的游戏或 UWP 兼容有限 | ~50 MB 额外开销 / **< 0.5 秒** | **零门槛**（纯 Win32 API） |
| **路线 C：Linux 微沙箱桌面（WSL2 / Docker + Xvfb + Openbox + x11vnc/MJPEG 流）** | 业界成熟范式（Anthropic Computer Use / E2B Desktop / Daytona / CUA）：容器内跑虚拟帧缓冲 Xvfb，Agent 用 `xdotool` 操作，预览区直连 VNC/MJPEG 流 | **100% 零干扰 + 100% 系统级隔离** | 任意 Linux GUI 软件、完整 Chromium、LibreOffice、VS Code、Python/Matplotlib 图形程序、全功能 Bash 终端 | ~400–800 MB RAM / **1–3 秒**（热容器 < 0.2s） | 需本机启用 WSL2 或 Docker（可一键检测并按需启用） |
| **路线 D：Windows Sandbox / Hyper-V 轻型虚机（RDP 离屏会话）** | 独立 Windows 虚机 + 无窗 RDP 客户端将画面流式嵌入预览区 | **100% 零干扰 + 完整 Windows 隔离** | 任意原生 Windows GUI 软件（微信、Office、Photoshop、国产桌面软件） | 1.5–4 GB RAM / **8–20 秒** | 需 Windows Pro/Enterprise 且开启 Hyper-V |

### 2.4 推荐给 Lunac 的架构：**混合三层统一后台沙箱（Hybrid Preview Sandbox）**

不把鸡蛋放在单一方案里，而是设计**统一的 `ComputerUse` + `SandboxTerminal` 工具协议**，底层按能力自动分层路由，前端统一渲染在 **预览区（Preview Pane）**：

```mermaid
flowchart LR
    Agent["core-agent 工具调度"] --> Tool1["sandbox_exec (真沙箱终端)"]
    Agent --> Tool2["computer_use (screenshot / click / type / scroll / key / open)"]
    Tool1 --> B1["后端 1: Windows AppContainer + ConPTY (默认零依赖)"]
    Tool2 -->|Web / URL / 前端 / 文档| B2["后端 2A: 离屏 Edge CDP 引擎 (默认开箱即用, 0 干扰)"]
    Tool2 -->|完整桌面 GUI / Linux 工具链| B3["后端 2B: WSL2 / Docker Xvfb + VNC 沙箱 (按需增强)"]
    Tool2 -->|指定本地 Win32 程序| B4["后端 2C: CreateDesktopW 独立隐藏桌面 (实验)"]
    B1 --> Preview["Lunac 预览区: 后台任务画布 (实时画面 + 动作轨迹 + 一键暂停/接管)"]
    B2 --> Preview
    B3 --> Preview
    B4 --> Preview
```

#### 预览区“后台并行任务”交互规范
1. **自主唤起（不抢主窗口焦点）**：当 Agent 在复杂任务中首次调用 `computer_use` 或 `sandbox_exec` 时，后端发出 `preview_session` 事件，预览区自动打开“后台任务”标签并开始流式渲染画面（约 4–10 FPS 增量帧或事件触发截帧），主桌面与用户的其他窗口**完全不受干扰**。
2. **并行多任务标签**：支持同时挂起多个后台会话（例如：任务 A 在离屏浏览器查资料填表，任务 B 在 AppContainer 沙箱终端跑构建测试），每个会话有独立的红/黄/绿状态点与耗时计时。
3. **可视化动作叠加与人工接管**：预览画布上用淡色坐标圆环标出 Agent 最近一次点击/输入位置；底部提供 3 个按钮：**“暂停代理”**、**“人工接管（此时预览区接收用户键鼠转发给沙箱，如处理登录/验证码）”**、**“销毁沙箱”**。
4. **安全红线**：
   - 遇到支付、短信验证码、敏感账号登录或人机校验页面时，Agent **自动暂停并提示用户点击“人工接管”**在预览区手动完成，绝不尝试绕过。
   - 每个离屏浏览器会话使用独立临时 `user-data-dir`，默认不读取用户主浏览器 Cookie（除非用户显式授权某个专用工作 Profile）。

---

## 三、Codex Tools / Skills 与外部优质生态对标设计

### 3.1 与 OpenAI Codex CLI / Claude Code / Anthropic Computer Use / Playwright MCP 对标

| 维度 | OpenAI Codex CLI / 主流优秀方案 | Lunac 当前现状 | 建议吸收并自研/集成的改进 |
| --- | --- | --- | --- |
| **代码编辑工具** | Codex `apply_patch`（单次调用即可跨多文件新增/修改/删除，基于上下文锚点而非易漂移行号） | 仅有单文件单处 `Edit` 与整文件 `Write` | 新增 **`ApplyPatch`** 工具：支持一次调用原子修改多文件，减少 40%+ 工具轮次与 Token 消耗 |
| **持久化交互终端** | Codex `exec_command` + `write_stdin`（支持长驻 PTY 会话与 AppContainer 沙箱档位） | `Bash` 每次起新进程，无法在同一交互会话里连续输入 | 新增 **`SandboxExec`**（基于 AppContainer + ConPTY 持久会话，支持 `sandbox_mode: read-only / workspace-write`） |
| **视觉与浏览器操作** | Anthropic `computer` 工具（截屏+坐标操作）+ Microsoft **Playwright MCP**（基于可访问性树 Accessibility Tree 的语义定位，比纯像素点击准 10 倍且省 80% 视觉 Token！） | 仅有静态 `WebFetch` / `WebSearch` 与桌面截屏 | **强强联合设计**：默认优先暴露 **DOM/A11y 语义操作**（`browser_snapshot` / `browser_click_ref` / `browser_type_ref`，类似 Playwright MCP），在无障碍树缺失（Canvas/复杂画布/桌面 GUI）时自动回退到 **视觉坐标 `computer_use`**！ |
| **任务规划同步** | Codex `update_plan`（显式维护步骤状态并回显给 UI） | 仅有内部 `TodoWrite`，与任务抽屉未强绑定 | 将 `TodoWrite` 升级为与前端任务抽屉顶部绑定的结构化进度条，`/goal` 模式默认开启 |
| **Skill 规范与渐进披露** | Codex / Agent Skills 开放规范：`SKILL.md`（YAML frontmatter 含 `name` / `description`）+ `scripts/` + `references/` + `assets/`，启动仅加载元数据，命中时按需读全文 | Lunac 已有 `skills/<name>/SKILL.md`，结构已高度契合！ | 保持 100% 兼容 Codex `SKILL.md` 格式（方便直接复用社区优质技能），补充：1) 内置默认技能只读标识（本轮 `CMD-039` 已落地）；2) 允许技能目录携带 `scripts/` 并在沙箱内直接执行；3) 补充内置高质量技能包（`web-automation` / `sandbox-dev` / `research-synthesis` / `office-docs`） |
| **优质开源借鉴资源** | 1) **Playwright MCP**（微软官方，A11y 快照驱动浏览）<br>2) **E2B Desktop / TryCUA (`cua`)**（容器化桌面 + VNC 流协议参考）<br>3) **OpenAI Codex CLI**（Rust 实现的 Windows AppContainer 沙箱与 `apply_patch` 规范）<br>4) **Chrome DevTools Protocol (CDP)**（零外部依赖接入系统 Edge） | 现有 Rust 技术栈与 Codex CLI 同语言（Rust），迁移成本极低 | **核心原则**：Rust 层自研轻量 CDP 桥 + Windows AppContainer 沙箱（零 Node/Python 运行时强依赖），同时通过标准 MCP 接口无缝兼容 Playwright MCP 与 Docker/WSL2 桌面容器！ |

---

## 四、Lunac v2.1 分阶段落地路线图

### Phase 1（已完成 / 本轮同步落地）
- `CMD-038`：AI 停止按钮即时“正在停止…”反馈 + `TURN_CANCEL` 100ms 级 SSE/工具树中断；`/longtask` -> `/goal`；任务折叠/展开时的中间小输出锚定修复。
- `CMD-039`：设置页移除无用的“定时任务”分类；技能卡片折叠/展开与内置只读/外置可编自动重启 AI；真实绝对路径展示；7+1 固定底部“自定义”下拉框。

### Phase 2（核心沙箱与预览区浏览器 Computer Use — 预计 2–3 个迭代）
1. **真沙箱终端后端（`core-agent/src/sandbox_win.rs`）**：实现 Windows AppContainer + Restricted Token 封装，将 `Bash` / `SandboxExec` 接入 `read-only` / `workspace-write` 两档内核隔离，并把输出直连预览区终端标签。
2. **零干扰离屏 CDP 浏览器引擎（`app-flutter/rust/src/computer_use.rs`）**：自动查找本机 Edge/Chromium，以 `--headless=new --remote-debugging-port=0 --user-data-dir=<temp>` 启动离屏实例，实现：
   - A11y 树快照 + 语义点击/输入 + 视觉截屏兜底；
   - `Page.startScreencast` 实时推送 JPEG 帧到 Flutter 预览区 `ComputerUseCanvas` 组件；
   - 支持一键“暂停 / 人工接管 / 销毁”，全程不干扰宿主键鼠与焦点。
3. **Agent 工具与对话流增强**：加入 `ApplyPatch` 多文件补丁工具、Partial-Turn Commit（网络断连保留已完成工具轮次）、前置 `capability_route` 与审批前 `safety_prescreen`。

### Phase 3（完整桌面级后台并行沙箱 — 可选增强模块）
1. **WSL2 / Docker Xvfb + VNC 桌面插件**：通过插件市场/可选模块一键拉起轻量 Linux 桌面容器，复用同一套 `ComputerUseCanvas` 预览区组件渲染完整桌面，支持在后台并行操作任意 GUI 软件。
2. **Windows `CreateDesktopW` 原生隐藏桌面实验模式**：面向未安装 WSL2/Docker 的轻量本机 Win32 应用后台自动化。
