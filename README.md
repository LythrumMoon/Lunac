# Lunac

Windows 桌面启动器 / 搜索工具。按全局热键唤出搜索栏，搜本机应用、内置插件与 AI 助手，回车直达。

基于 **Electron 33 + React 19 + TypeScript** 的桌面壳，核心能力在共享 Rust crate `lunac_core`（`crates/lunac-core`），
经本机 `lunac-daemon` 提供 HTTP/WS；Agent 后端为 `core-agent`（`agent.exe`）；音频 DSP 在 `tuning-engine`；
安装器为 `installer-v3`（单文件 SFX）。

源码布局（v3）：

| 路径 | 内容 |
|------|------|
| `app-electron/` | Electron 主进程、preload、React 渲染层 |
| `lunac-daemon/` | 本机 HTTP/WS 服务，封装 `lunac_core` |
| `crates/lunac-core/` | 共享 Rust 核心（原 `app-flutter/rust`，已提升为独立 crate） |
| `core-agent/` | Agent 后端 `agent.exe`（自研引擎，`coding_core` 17 件核心工具档位） |
| `tuning-engine/` | 零依赖音频 DSP 引擎（RBJ Biquad + Phase 2 立体声链路） |
| `installer-v3/` | Rust + WebView2 单文件安装器（内嵌 `WebView2Loader.dll`，附加 `payload.zip`） |
| `archive/app-flutter/` | v2 Flutter/Dart/C++ 壳，保留作历史参考，不参与 v3 构建 |

### 数据落点

所有运行时数据落在 **exe 安装根目录**，不散落到 `%APPDATA%`：

| 目录 | 内容 |
|------|------|
| `config/` | `ai.json`、`personas.json`、`tuning.json`、`tuning/presets/`、`pricing.json`、`settings.json`（升级不覆盖） |
| `state/` | `chat.db`（对话历史，WAL）、`mind.db`、`checkpoints/`、`memory/` |
| `cache/` | 应用索引、剪贴板 DIB 图片（`cache/media/clipboard/*.bmp`）、缩略图 |
| `extensions/` | 已安装插件（`abi: 3`）、本地 skills、用户工具 |
| `resources/` | 随包二进制：`lunac-daemon.exe`、`agent.exe`、`pet/host.html`、assets |

### 关键实现约定

| 组件 | 约定 |
|------|------|
| `core-agent` | `coding_core` 工具档位（17 件核心工具）；工具 JSON 截断自恢复（`tool_json_recovery`，与工具前 `max_tokens` 共用同一有界配额 `MAX_TRUNCATED_TOOL_RECOVERIES`）；压缩摘要输出上限 6144 tokens（`SUMMARY_MAX_OUTPUT_TOKENS`，触顶后翻倍到 12288 再试）；`reqwest` 错误按分类标签 + `source()` 因果链完整落日志（`describe_reqwest_error`）；会话实时落 `state/chat.db` |
| `tuning-engine` | Phase 2：Stereo Balance / L-R Damping、分数延迟 Stereo Delay、Jan Meier / Chu Moy Crossfeed、Mid-Side Stereo Width、Auto Preamp 限幅器、实时 Peak/RMS 电平表、Equalizer APO / AutoEQ `.txt` 导入导出 |
| `installer-v3` | 5 页向导；启动自动发现已有安装并锁定安装路径（覆盖更新）；原生 Windows `IFileOpenDialog` 选目录（`PERMISSION_DENIED` 时回退手输）；所有 helper 进程带 `CREATE_NO_WINDOW` |

---

## 功能特性

| 能力 | 说明 |
|------|------|
| 全局热键 | 默认 `Ctrl+Alt+Space`；优先内核级 `RegisterHotKey`（不装键盘钩子），仅在无法注册时回退低级键盘钩子。可在设置面板录制改键 |
| 应用搜索 | 扫描开始菜单（带 TTL 缓存 + 落盘缓存 + 后台预刷新），中文支持全拼 / 首字母模糊匹配；双击进入详细搜索分栏视图 |
| AI 助手 | 内置 Agent 后端（stream-json 流式），支持工具调用、多页审批面板、token 计费仪表盘 |
| 插件市场 | 从插件市场按需下载插件，**依赖随插件一起装**；装完立即生效，不必重启 AI |
| 插件悬浮窗 | 插件可脱离主窗口独立成窗（置顶 / 最小化），与搜索栏同时存在 |
| 多语言 | 跟随 Windows 系统语言（zh-CN / zh-TW / ja / ko / en） |
| VS Code 扩展 | 把 AI 对话搬进 VS Code 侧边栏（见 `vscode-extension/`） |

## 渲染层（v3）能力要点

| 模块 | 已实现行为 |
|------|-----------|
| Launcher | 详细搜索分栏视图；启动插件 / 应用 / 文件后搜索栏自动隐藏；剪贴板静默粘贴（去重） |
| AI 对话 | 纯内联 Antigravity 风格 Todo（直接长在对话流里，无独立面板）；多页 ApprovalDock（全部允许 / 全部拒绝 / 单条永久允许）；iOS 风格顶部通知横幅（同一内容不重复弹出，与左上角胶囊状态同步）；会话侧栏区分 Running / Idle；附件经 `webUtils.getPathForFile` 零拷贝取路径，展示在用户气泡上方并支持对话内图片灯箱、文件预览页签与 `打开文件目录` |
| 预览工作区 | 两页签 `会话` / `全部文件` + v2 文件树；Trae 风格 diff 滚动条；`工作区` 占位页签的生命周期管理；唯一的 `计算机会话` 页签 |
| 文件管理器 | 独立 `1400×750` 多页签窗口；`FilePickerModal` 走资源管理器选择，带右键菜单，原生失败以 `PERMISSION_DENIED` 回退 |
| 其余插件 | 音乐 Music、调音 Tuning、文件转换 Convert、桌宠控制台 `pet-console` |

## 内置插件

| 插件 | 触发关键词 |
|------|-----------|
| 快速启动 Quick Launch | open / launch / run / app / 打开 / 启动 / 运行 |
| 设置 Settings | settings / shortcut / hotkey / config / 设置 / 快捷键 |
| 剪贴板历史 Clipboard History | clipboard / history / paste / 剪贴板 / 粘贴 |
| 网页搜索 Web Search | search / google / baidu / bing / 搜索 / 网页 |
| 工具编辑器 Tool Editor | tool / tools / 工具 / mcp / agent / 技能 |
| 文字识别 OCR | ocr / 识别 / 文字识别 / 图片转文字 |
| 备忘录 Memo | memo / note / 备忘录 / 笔记 |
| 音乐 Music | music / 歌词 / spotify / 正在播放 |
| 调音 Tuning | tuning / eq / 调音 / 均衡器 |
| 文件转换 Convert | convert / 转换 / 转码 / ffmpeg |
| 桌宠控制台 Pet Console | `pet-console` |
| AI 助手 AI Agent | 无匹配时的兜底入口 |

## 插件（第三方扩展）

除上表的内置插件外，其余能力（OCR、音乐、桌宠、文件转换、剪贴板历史、代理、本地决策模型…）
以**插件**形式按需安装：打开 **设置 → 插件** 从插件市场下载即可（依赖随插件一起装，装完立即生效）。

| 项目 | 说明 |
|------|------|
| 分发仓库 | [`LythrumMoon/lunac-plugins`](https://github.com/LythrumMoon/lunac-plugins)（公开，无需鉴权） |
| 索引 | `index.json`（宿主常量 `plugin_market::INDEX_URL` 指向它）；索引只在**打开设置面板时**由宿主现拉，另受 GitHub raw 的 CDN 缓存影响（改完索引约几分钟内可见） |
| 插件包 | `packages/<分类>/<id>-<版本>.zip`（下表为分类约定；索引里存**整条** url，故子目录不影响拉取） |
| 开发规范 | [Modules 插件开发规范](./agent-templates/modules/README.md)（目录约定、清单字段、依赖声明、入口契约） |
| 发布链 | `scripts\build-plugins.ps1`（打包）→ `scripts\publish-plugins.ps1`（分发 + 更新索引），每个插件**只保留最高版本** |

分类（即插件仓库 `packages\` 下的目录名）：

| 分类 | 插件 |
|------|------|
| `productivity` | 文件转换 convert、剪贴板历史 clipboard-history |
| `media` | 音乐 music |
| `ocr` | 文字识别 ocr |
| `pet` | 桌宠 pet |
| `ai` | 本地决策模型 local-model |
| `system` | 代理 proxy |

**大资产单独分发**：桌宠的 Live2D Cubism Core（专有）与语音包（ZipVoice）体积大（数十 MB ~ 数百 MB），
**不随本仓库或插件 zip 进 git** —— 它们是插件 `lunac-plugin.json` 里的 `dependencies`，安装时由宿主
从插件仓库的 **Release** 资产下载并按 `sha256` 校验。厂商权属与**非商用限制**见下节。

## 用户启动环境要求

| 依赖 | 要求 | 说明 |
|------|------|------|
| Windows | 10 / 11（x64） | 仅支持 Windows |
| WebView2 Runtime | 不需要 | Electron 自带 Chromium；`WebView2Loader.dll` 仅供 `lunac_core` 链接，随安装包分发 |

安装包为单文件 NSIS（当前用户级安装，不需要管理员权限）。所有缓存与业务数据落在 **exe 安装根目录**下，卸载时一并清除。

## 开发者修改环境要求

| 依赖 | 版本 | 用途 |
|------|------|------|
| Rust | stable | 编译 `lunac-daemon`、`lunac_core` 与 `agent.exe` |
| Node.js | ≥ 18 | Electron 主进程 / React 渲染层（Vite + TypeScript） |
| NSIS | 3.x | electron-builder 打 NSIS 安装包时使用（首次会下载到本机缓存） |
| 7-Zip | 任意 | 可选，仅用于发布脚本校验包内容 |

常用命令：

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-release-v3.ps1  # NSIS 安装包 + portable
powershell -ExecutionPolicy Bypass -File scripts\verify-v3.ps1 -Full   # 静态门禁 + 测试 + 打包 + 数据保留
cd app-electron; npm run build                                         # 仅构建 Electron 前端
```

Linux 打包入口为 `scripts/build-release-v3.sh`（AppImage + deb，`--arch x64|arm64`）。
v2 的 Flutter 构建脚本（`build-release-v2.ps1` / `verify-v2.ps1`）仅作历史参考，依赖已归档的
`archive/app-flutter/`，不再是发布链路。

插件的目录约定、清单字段与入口契约见 [Modules 插件开发规范](./agent-templates/modules/README.md)（安装后位于 `<exe 根>\Modules\README.md`）。

## 第三方组件与许可

本项目以 MIT 许可开源（见 [LICENSE](./LICENSE)）。使用到的第三方组件：

| 组件 | 许可 / 说明 |
|------|------|
| [Electron](https://www.electronjs.org/) | MIT，v3 桌面壳（Chromium + Node） |
| [React](https://react.dev/) | MIT，渲染层 |
| [Tauri 2](https://tauri.app/) | MIT / Apache-2.0，仅用于已归档的 v2 Flutter 壳 |
| [PaddleOCR-json](https://github.com/hiroi-sora/PaddleOCR-json) | 离线 OCR 引擎与 PP-OCRv4 模型，**单独下载，不随仓库分发** |
| [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) | Apache-2.0，桌宠语音（ZipVoice）运行库，随插件 `archive` 依赖下载 |
| [ONNX Runtime](https://github.com/microsoft/onnxruntime) | MIT，随桌宠语音资产分发（`onnxruntime.dll`） |
| [ZipVoice](https://github.com/k2-fsa/ZipVoice) | 预训练权重为 **CC BY-NC 4.0（仅限非商用）**，随桌宠语音资产分发，**不得商用** |
| [eSpeak NG](https://github.com/espeak-ng/espeak-ng) 数据 | GPL-3.0（copyleft），随桌宠语音资产分发；对应源码见上游项目 |
| [Vocos](https://huggingface.co/charactr/vocos-mel-24khz) | MIT，桌宠语音的声码器权重（`vocos_24khz.onnx`），随语音资产分发 |
| [Live2D Cubism Core](https://www.live2d.com/en/sdk/download/web/) | 专有许可，桌宠 Live2D 引擎运行时，随插件 `file` 依赖下载（随附官方 LICENSE） |
| [pinyin-pro](https://github.com/zh-lx/pinyin-pro) | MIT，中文拼音 / 首字母匹配 |
| [librespot](https://github.com/librespot-org/librespot) | MIT，Spotify 音频播放（运行时可选用，不随仓库分发） |
| [LRCLIB](https://lrclib.net/) | 歌词数据来源（公开 API） |
| WebView2 Loader | Microsoft 分发，随 v3 安装包携带 `WebView2Loader.dll`（供 Rust core 链接） |

**本项目为个人项目，明确非商用。** 随桌宠语音资产下载的 ZipVoice 预训练权重为 **CC BY-NC 4.0**，
**仅限非商业用途**：任何商业使用均需自行向权利方（k2-fsa / Next-gen Kaldi）取得授权，本项目的 MIT
许可**不**涵盖该权重。`espeak-ng-data` 为 **GPL-3.0**，其对应源码可从上游项目获取。

本项目的 MIT 许可（[LICENSE](./LICENSE)）仅覆盖本项目原创代码；上表所有第三方组件
各自适用其自身许可**，不受 MIT 覆盖。下游使用者须自行遵守相应许可。

各组件许可**全文**位于 [`licenses/`](./licenses) 目录：

- [`licenses/zipvoice/`](./licenses/zipvoice)：ZipVoice 语音组件 —— CC BY-NC 4.0 / Apache-2.0 / MIT /
  GPL-3.0 / Vocos MIT 全文，及 `THIRD_PARTY_NOTICES.md`（组件 × 授权 × 来源 × 义务 + 非商用声明）。
- [`licenses/live2d-cubism-core/`](./licenses/live2d-cubism-core)：Live2D Cubism Core 的官方 LICENSE 与
  可再分发文件清单。

**下游照做**：若你转分发本项目的安装包、插件包或上述大资产，必须连同对应的授权文件一起携带
（例如 Live2D 的 `LICENSE.md` / `RedistributableFiles.txt`、ZipVoice 资产内的 `LICENSES/` 与
`THIRD_PARTY_NOTICES.md`）。插件仓库 [`LythrumMoon/lunac-plugins`](https://github.com/LythrumMoon/lunac-plugins)
另行分发的某个插件若携带 / 依赖上表组件，其随附义务同样适用，该仓库 README 有对应说明。

`docs/` 下的部分方法论章节改编自 [Hermes Agent](https://github.com/obra/superpowers)（MIT）。
