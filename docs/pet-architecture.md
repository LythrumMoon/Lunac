# 桌宠架构：显示窗 + 站内控制台（2026-11-22 更新）

> 状态：**已统一到 WebView**（用户 2026-11-22 选择选项 2）。
> 旧版本文档曾建议保留 Flutter 控制台；本文件已按新决定改写。

## 现在是什么

| 表面 | 实现 | 负责 |
| --- | --- | --- |
| 桌宠窗 | 原生 Win32 透明置顶窗 + **WebView2**（`rust/src/pet.rs` 的 `HOST_HTML`） | Live2D Cubism 渲染、气泡 / 输入行、右键菜单、Alt+ 手势 |
| 桌宠控制台 | **同一个 WebView 里的右侧面板**（`.pet-console`） | 形象 / 热键 / 动作 / 主动 / 语音 / 人格 / 调试 |
| Flutter `PetPanel` | 仅在没有原生桥时回退（单测 / Linux） | 不再作为 Windows 入口 |

两者共享同一份 Rust 状态：`config/pet.json`、`lunac-live2d/lunac.hotkeys.json`、
动作文件、人格 / 记忆 / 语音配置。控制台改完立即通过 `postMessage` → `pet.rs`
落盘并广播 `apply`，显示窗同步刷新。

## 为什么显示窗仍然是 WebView2

Live2D Cubism 4 的官方运行时是 JavaScript/WASM + WebGL；Flutter 没有等价渲染器。
显示窗必须用 WebView2，并且需要：

- 逐像素透明背景（`ICoreWebView2Controller2::put_DefaultBackgroundColor`）；
- 置顶 / 不进任务栏 / 鼠标穿透（`WS_EX_LAYERED` / `WS_EX_TRANSPARENT`）；
- 全局 Alt+右键、Alt+滚轮手势。

这些能力现成 Flutter WebView 插件不具备，自己重写成本更高。**统一指的是 UI 入口统一
在 WebView 里**，不是把 Live2D 搬进 Flutter 像素管线。

## 控制台如何进 WebView

- 右键菜单「打开控制台」→ 页面内 `openConsole()`；
- 主窗「桌宠」→ `lunac_pet_open_console` → Rust `open_console()`；
- 打开时窗口临时放大到 1100×720（**左侧 320 形象窗 + 右侧 780 控制台**，
  模型与控制台并存；右下角锚定），关闭恢复原矩形；
- **控制台标题栏可拖动**（`drag` → 原生 `WM_NCLBUTTONDOWN/HTCAPTION`）；
  控制台打开期间的拖动不写桌宠位置，关掉后桌宠仍回原位；
- 页面通过 `postMessage` 调 Rust：`set-config` / `hotkeys-*` / `motions-*` /
  `proactive-set` / `voice-*` / `persona-*` / `memory-*` / `debug-request` /
  `debug-pin` / `chat-send` / `chat-stop` / `voice-input` / `resize` /
  `list-dir` / `import-model-dir`；
- Rust 通过 `PostWebMessageAsJson` 回推 `hotkeys` / `motions` / `voice` / `persona` /
  `memory` / `apply` / `say-delta` / `say-done` / `voice-input-result` 等消息。

## 气泡里的 AI 回复（2026-11-23）

显示窗输入行不再只是「把问题甩回主窗」：

```text
输入行 → chat-send（Rust 事件队列）→ 主窗 SearchPage 轮询 → agent
       → stream_event.text_delta → lunac_pet_say_delta → say-delta（气泡追加）
       → result → lunac_pet_say_done → say-done（去掉「思考中」）
```

- 与主窗 AI 助手共用同一个 agent 会话与模型配置；不发第二套请求格式；
- 失败 / agent 没启动 → 气泡直接显示原因，不会「点了没反应」；
- `chat-stop` 走 `pausePayload`，在轮首安全点暂停；
- 网页里的未捕获异常现在会落到宿主日志（`[lunac-pet] page error`），排障不再靠猜。

## 缩放 / 语音 / 参数置顶

- **右下角缩放手柄**：页面 `pointermove` 发 `resize`（拖动中 `persist:false`），
  松手时 `persist:true` 落盘 `winW / winH / posX / posY`；控制台打开时不改尺寸。
- **语音输入**：输入行麦克风 → `voice-input` → Rust 后台线程调用
  Windows 内置离线识别（`Windows.Media.SpeechRecognition`）→ `voice-input-result`；
  识别成功直接填入并发送，失败按 `no-speech / microphone-unavailable /
  language-not-supported` 在气泡里给一句人话。无麦克风 / 未装语言包时不会静默失败。
- **调试页参数置顶**：常用参数可置顶到调试页最上方（按模型存
  `config/pet.json` 的 `debugPinned`），置顶行可直接改值并持久化到 `params`。

## 兼容 / 回退

- 无原生桥（`flutter test`、Linux 未实现桌宠时）→ 主窗回退内嵌 `PetPanel`；
- 控制台的 Flutter 代码保留但不再是 Windows 入口，避免测试与 Linux 直接不可用。

## 验收

- 显示窗：透明、Live2D、气泡逐字输出 + **流式 AI 回复**、右键菜单、
  Alt+滚轮/拖动、**右下角缩放**、**语音输入**；
- **控制台打开时模型仍可见**：窗口 1100×720，左 320 形象 + 右 780 控制台；
- **更换模型必须选择整个模型文件夹**（递归找 `*.model3.json`，校验后连同
  纹理 / vtube / cdi3 / 动作一起使用），不再选择单个模型文件；
  控制台内的文件夹选择器也是应用内 HTML 版（左侧快速访问 / 此电脑、路径栏、
  `*.model3.json` 提示），与主窗 Flutter 选择器同构；
- 控制台：标题栏可拖动；六个页签（调试 / 热键 / 动作 / 主动 / 语音 / 人格）+ 顶部形象区，
  改动落盘并在显示窗生效；页签切换不会破坏 `cons-top / cons-tabs / cons-page` 结构；
- 动作页支持列出 / 播放 / 删除 / **新建 motion3 参数模板**（1s / 30fps，参数曲线铺平，
  交给 AI 编曲线）；动作链页支持读取 / 新建 / 编辑（步骤、循环秒、硬停秒）/ 播放，
  数据落 `lunac-live2d/lunac.chains.json`；
- 调试页支持表情 / 参数 / ArtMesh / Part 透明度 / 物理输出清单 / **参数置顶**；
- 真机冒烟：`docs/crash-logs.md` 的「桌宠生命周期冒烟」与「motion3 全链路冒烟」。
