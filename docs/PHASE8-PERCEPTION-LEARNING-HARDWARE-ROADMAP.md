# Lunac Phase 8 演进路线图：零空闲视觉协作 × 记忆自学习 × 硬件边缘协同

> **状态**：正式立项（2026-12-15）  
> **前置继承**：完整继承 `docs/AGENT-EXCELLENCE-ROADMAP.md` 与 `docs/forbidden.md` 全部硬红线（零硬编码色、零 UI emoji、零原生 `<select>`、零局部 scrollbar、零 `scrollIntoView`、严禁文件一变就强杀进程 §6.64、严守 Prompt Cache 冻结前缀）。  
> **实机测试目录**：`D:\Lunac`（优先走内置源码检测与 `scripts/hot-deploy.ps1` 热更新）。

---

## 一、全局性能与工程硬红线（全阶段必须通过）

1. **零空闲开销铁律**：
   - 静默待机态：`Lunac.exe` + `lunac-daemon.exe` 合计 **CPU `< 0.5%`**、**GPU `0%`**；
   - 严禁常驻 1–2 FPS 抓帧轮询或常驻显示透明全屏窗口（覆层窗口平时必须 `hide()`，仅在绘制高亮/引导动画的 1–3 秒 `showInactive()`）。
2. **Prompt Cache 冻结红线**：
   - 任何自学习记忆/策略不得每轮动态插入 System Prompt 头部，必须维持 **缓存命中率 `≥ 97%`**。
3. **隐私与安全红线**：
   - 屏幕感知层在抓帧源头内置窗口黑名单（密码管理器、`.env`、银行/支付页、凭据终端），命中即本地打黑马赛克或跳过抓帧，绝不送出本机；
   - 高危点击/不可逆操作始终保留人类确认护栏，全局 `Esc` 与鼠标人为移动毫秒级急停交还控制权。
4. **力工执行规范（继承并升级）**：
   - 同文件 ≥ 2 处修改或跨文件修改优先走 `ApplyPatch` 合批，禁止拆成几十次碎步单点 `Edit`；
   - 调研超过 20–25 轮无写入时触发强收敛先落第一块代码；力工任务默认采用低/关闭深度思考以压缩无效吐字耗时。

---

## 二、系统 A：类 Skydive 零空闲感知与透明协作覆层

吸收 OpenAI Skydive 80% 可工程复刻的核心交互范式，结合 Lunac 现有的 Windows UIA、Browser CDP 与 Live2D 桌宠，避开全天候视频流的高昂成本与高 CPU 占用。

### A1. 透明协作覆层与毫秒级人类接管（Wave P8-0 地基）
- **Electron 透明穿透覆层控制器**（`app-electron/src/main/collabOverlay.ts`）：
  - 默认 `hide()`（0% GPU 合成开销）；提供 `showHighlight(rect, label, durationMs)` / `clear()` 接口，动画结束自动 `hide()`；
  - 多显示器与 Windows DPI 缩放（100% / 125% / 150% / 200%）坐标归一化 + 单元测试覆盖；
  - 全局 `Esc` 急停与鼠标位移接管监听（`Human-in-the-Loop`）；
  - 隐私黑名单窗口校验器（进程名 + 窗口标题规则匹配，命中即拒绝抓帧与标注）。

### A2. 事件驱动 DXGI 增量感知（Wave P8-1）
- 用 Windows `SetWinEventHook`（前台窗口/标题变化）+ `GetLastInputInfo`（键鼠空闲态）充当 `< 0.05% CPU` 哨兵；
- 仅在窗口切换、活跃任务或唤醒触发时按需抓 1 帧 DXGI，在 Rust 侧直接下采样为 `64×36` 灰度缩略块（~2 KB，耗时 `< 0.2ms`）做增量差分，未达阈值不编码、不调模型。

### A3. 统一操控（「外合内分」合并 Browser 与 ComputerUse）及三大场景接入（Wave P8-1 / P8-2）
- **统一操控架构（已拍板）**：对外（模型 & 预览面板）合并为单一操控入口 `ComputerUse` + 单一「实时操控」面板（会话卡片用 `网页` / `桌面` 小徽章区分）；对内保留双通道确定性自动路由——目标为 `http(s)://` 自动走 **网页通道（CDP + AXTree，后台独立运行不抢键鼠）**，目标为本机应用/窗口名自动走 **桌面通道（Windows UIA 优先 + 透明覆层 + 局部脏区视觉兜底 + `Esc` 急停）**，共用一套隐私黑名单与高危审批护栏。
1. **桌宠主动反应升级**：将现有定时静态截图差分升级为事件驱动感知 + 本地高价值过滤（识别卡壳/编译报错/特定场景），桌宠可通过透明覆层**直接圈出屏幕报错行或按钮**并配语音/表情提醒；
2. **ComputerUse 桌面通道三层混合提速**：① 优先 Windows UIA 控件树直达（0 视觉开销）；② 视觉场景改用**脏区局部裁剪（ROI Crop）+ Set-of-Mark 编号网格**；③ 允许单轮下发**短动作宏（Micro-Batch）**，执行前 150ms 覆层高亮提示；
3. **Browser 网页通道可视化协作**：常态走 CDP + Accessibility Tree（AXTree）毫秒定位，仅 Canvas/复杂画布切视觉兜底，配合迷你地址栏与可点击/输入人工接管视口无缝协作。

---

## 三、系统 B：基于记忆的后端深度自我学习系统

在 Lunac 现有 `mind_graph` + `conclusions` + 水墨扩散检索 + `distill_recent_sessions` 基础上，升级为**「遥测 → 离线反思 → 灰度验证与自愈 → 低侵入注入」**的 4 层闭环。

### B1. 零开销行为遥测与 Harness 硬触发器（Wave P8-0 地基）
- **结构化回合遥测**（`core-agent/src/telemetry.rs`）：
  - 每轮结束纯代码采集并落盘（JSONL / SQLite，0 模型开销）：`first_edit_turn`、`read_count`、`edit_count`、`apply_patch_count`、`tool_error_count`、`elapsed_ms`、`cache_hit_ratio`、`user_interrupted`、`workspace_hash`；
- **两条立竿见影的 Harness 自律触发器**（`core-agent/src/harness.rs` & `lib.rs`）：
  1. **防碎步 `Edit` 触发器**：同一文件连续 3 次单点 `Edit` 时，自动注入温和引导建议改用 `ApplyPatch` 合批修改；
  2. **提前收敛触发器**：将只读探索强收敛门槛与遥测联动，在 22–25 轮无写入时给出明确收敛提醒，避免拖到 80–100 轮才动手。

### B2. 空闲期离线反思与策略候选提炼（Wave P8-1）
- 仅在系统空闲、无活跃回合且 CPU 低负载时，调用杂活档（Utility/Flash）对异常高耗时、高失败率或被用户打断的会话做归因，输出结构化 `PolicyCandidate`（含 `scope`、`trigger`、`rule`、`evidence_sessions`）。

### B3. 作用域隔离、灰度晋升与自动回滚（Wave P8-2）
- 严格按 `global` / `workspace:<hash>` / `session:<id>` 隔离记忆，杜绝跨项目串味；
- 新策略默认处于 `Shadow / 候选态`（在「AI 设置 → 认知与演进」展示，支持人工一键批准或连续 3 次同类任务指标改善后自动晋升 `Active`）；
- 若某策略生效后同类任务耗时上升或失败率恶化，后端**自动降权并回滚**。

### B4. 保缓存的最小侵入注入（Wave P8-2）
- 高置信度全局/工作区 Top 8–10 极简规则：仅在**会话初始化时一次性冻结进前缀**；
- 细粒度文件/报错经验：挂载至 `mind_graph`，由**水墨扩散检索**按需召回。

---

## 四、系统 C：硬件与边缘 AI 协同待办（补入前期硬件讨论）

严格遵循“**PC 主脑负责重推理/微调，边缘 NPU 负责轻量视觉，MCU 负责实时控制**”的物理现实边界，所有硬件模块保持独立外置插件/MCP 形态，绝不污染桌面核心代码树。

### C1. 硬件层面 AI 实物图像识别
- **目标**：打通摄像头/边缘采集 → 本地轻量化视觉识别（物体分类/检测/状态判别）→ 复杂语义回落云端/桌面多模态的二级识别管线；
- **与 Lunac 衔接**：复用已有视觉/图像索引与 `OcrImage` 工具形态，扩展实物识别回调到桌宠/AI 助手会话流。

### C2. Qwen4 量化/微调与 Lunac 后端边缘下沉分层架构
- **物理边界共识**：常规 STM32（如 F1/F4/H7，数百 KB–数 MB SRAM/Flash）**无法**直接运行完整 Qwen4 权重与 Rust `lunac-daemon`；
- **可行分层路线**：
  1. **PC 端 Lunac 主脑**：负责 Qwen4 的 LoRA/QLoRA 微调任务编排、量化导出（GGUF / INT4 / INT8）与复杂 Agent 规划；
  2. **边缘推理层（可选分级硬件）**：若需端侧独立视觉/极小模型推理，采用带 NPU 的边缘芯片（如 **STM32N6**、K230、RK3588 或 ESP32-S3 TinyML）承载轻量视觉/关键词唤醒模型；
  3. **STM32 执行控制层**：保持极简 C/Rust 固件，只负责传感器采集、PWM/GPIO/外设控制与结构化指令回执，通过串口/USB CDC/BLE 与 Lunac 通信。

### C3. Lunac 直接联动 STM32 的模块化代码切割与工具链准备
- **架构切割原则**：不把嵌入式代码揉进 `lunac-daemon` 主二进制，而是作为 **独立外置 MCP 工具 + 能力包（CapabilityPack）** 挂载（正好复用模块 4 已落地的外部 MCP + 技能 + 记忆糅合机制）：
  - **硬件通信 MCP（`stm32-bridge-mcp`）**：串口发现/收发、实时日志流、安全指令白名单、断线重连；
  - **嵌入式编译烧录能力包**：集成 ARM-GCC / CMake / OpenOCD / ST-Link CLI 工具链规范与 `SKILL.md`，形成「写固件代码 → 编译检查 → 烧录 → 读串口日志排障」闭环；
  - **安全护栏**：硬件引脚/电机/高压外设写入指令默认走高危审批（`Ask`），严禁无确认下发危险控制码。

---

## 五、分波次实施总览

| 波次 | 目标 | 核心产物 | 状态 |
|---|---|---|---|
| **Wave P8-0（雏形地基）** | 搭建系统 A & 系统 B 可运行、可单测的最小内核地基 | `core-agent/src/telemetry.rs` + Harness 防碎步 `Edit`/提前收敛 + `app-electron/src/main/collabOverlay.ts`（默认 `hide()`、DPI 归一化、隐私黑名单、`Esc` 急停） | **已完成** |
| **Wave P8-1** | 接入 DXGI 零空闲差分哨兵 + 统一 `ComputerUse` 双通道路由 + 空闲期离线反思提炼与策略自愈引擎 | `crates/lunac-core/src/screen_diff.rs` + `computer_use.rs` + `core-agent/src/self_learning.rs` + `MindGraphPane` 策略审计区 | **已完成** |
| **Wave P8-2** | 桌宠覆层圈选联动 + 自学习冻结前缀注入生产主循环与自动闭环试炼/回滚 | 透明覆层渲染页 + `PetConsole` 覆层圈选 + `core-agent` 冻结前缀注入与自动回滚 | **已完成** |
| **Wave P8-3（硬件协同）** | STM32 串口/烧录外置 MCP + 能力包 + 实物视觉识别管线 | `stm32-bridge-mcp` 独立仓库/插件 + 硬件能力包 | 待启动 |
