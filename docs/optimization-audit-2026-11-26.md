# Lunac v2 全项目深度优化审计报告（2026-11-26）

> **文档定位**：对 Lunac v2 全部活跃代码库进行端到端技术审计后形成的可执行优化清单。每条发现均直接对应源码路径、行号、根因与修复方案，可直接按文末路线图拆解为 `CMD-023` 起的子代理任务依次落地。
>
> **审计范围**：活跃 v2 主线，涵盖 `app-flutter/lib`、`app-flutter/test`、`app-flutter/rust/src`、`app-flutter/windows/runner`、`core-agent/src`、`indexer/src`、`tuning-engine/src` 与 `scripts/`。
> **冻结边界**：Tauri v1（`app/`、`app/src-tauri/` 及 v1 专用脚本）遵循 `docs/todo.md` P0-0 冻结纪律，不纳入修改范围。

---

## 0. 代码规模与审计总览

### 0.1 活跃代码规模基线

| 子系统 | 文件数 | 总行数 | 备注 |
| --- | ---: | ---: | --- |
| `app-flutter/lib` | 105 | 65,009 | Flutter UI 面板、状态模型与 FFI 平台桥 |
| `app-flutter/test` | 53 | 11,614 | Dart 单测与 Widget 测试 |
| `app-flutter/rust/src` | 79 | 72,103 | `lunac_core` 宿主业务、296 个 `extern "C"` 导出、原生桌宠与代理内核 |
| `app-flutter/windows/runner` | 12 | 3,411 | Win32 多引擎窗口托管、截图与停靠 |
| `core-agent/src` | 33 | 46,826 | 自研 AI Agent 运行时、工具链、MCP 与压缩引擎 |
| `indexer/src` | 8 | 2,319 | 文件/应用索引与拼音匹配 |
| `tuning-engine/src` | 10 | 4,515 | DSP 调音引擎（代码整洁，生产路径零 `unsafe`/零 `unwrap`） |
| `scripts` | 29 | 5,934 | 构建、验证、Inno/NSIS 打包与发布脚本 |
| **合计** | **329** | **211,731** | |

### 0.2 巨型文件复杂度热点（Top 12）

| 排名 | 文件路径 | 行数 | 主要耦合点 |
| ---: | --- | ---: | --- |
| 1 | `core-agent/src/main.rs` | 18,390 | CLI、SSE 流、压缩、审批、子代理、MCP、主循环全在单文件 |
| 2 | `core-agent/src/tools.rs` | 8,596 | 25+ 异构工具、路径守卫、shell 进程与输出预算混写 |
| 3 | `app-flutter/lib/search/chat_panel.dart` | 5,545 | 4 个轮询定时器、流式状态、审批、斜杠命令与完整 UI |
| 4 | `app-flutter/rust/src/pet.rs` | 5,377 | 含 1,538 行内嵌原始 `HOST_HTML` 字符串与 Win32/WebView2 宿主 |
| 5 | `app-flutter/lib/search/music_panel.dart` | 4,708 | 本地曲库、播放器、歌词、跑马灯、队列编辑与 `_SpotifySheet` |
| 6 | `app-flutter/rust/src/lib.rs` | 4,585 | 296 个 C ABI 导出、目录/搜索排序与原始 Win32 FFI |
| 7 | `app-flutter/lib/search/search_page.dart` | 3,528 | 主搜索、13 个布尔面板开关、详细搜索与附件窗联动 |
| 8 | `app-flutter/lib/search/settings_panel.dart` | 3,502 | 全量设置表单、定时器与子面板 |
| 9 | `app-flutter/lib/search/chat_model.dart` | 2,833 | 对话数据模型、序列化与分组逻辑 |
| 10 | `app-flutter/lib/search/pet_panel.dart` | 2,743 | 回退版桌宠面板（0 测试覆盖） |
| 11 | `app-flutter/rust/src/plugin_market.rs` | 2,537 | 清单校验、解包、npm 安装与断点下载 |
| 12 | `app-flutter/rust/src/native_proxy/clash.rs` | 2,481 | YAML/URI 订阅解析与节点构建 |

### 0.3 问题分级统计

| 级别 | 定义 | 数量 | 核心主题 |
| --- | --- | ---: | --- |
| **P0** | 安全漏洞 / 功能失效 / 数据丢失 / UB 崩溃 | 15 | 路径穿越、命令注入、跨域 RCE、权限绕过、FFI 无 `catch_unwind`、死锁、黑屏截图、卸载删用户数据、版本号漂移死循环、CMake Release 拷错目录 |
| **P1** | 显著卡顿 / 内存膨胀 / 正确性缺陷 / 隐私泄露 | 29 | 300ms 手势延迟、60fps 重排、引擎池无上限、高 DPI 缩水、索引每键读盘+30MB JSON、压缩滞回永久失效、僵尸孙进程、日志/崩溃未脱敏、自动更新带空格失败 |
| **P2** | 架构债 / 重复代码 / 合规缺口 / 工程化短板 | 18 | 巨型文件拆分、多份重复工具、forbidden 合规、双层 LZMA 压缩、`verify-v2` 覆盖盲区、签名与 Defender 卫生 |
| **P3** | 细节加固与测试补齐 | 6 | 生产 `unwrap` 清理、UTF-8 截断报错串、并发写 `api-dump.jsonl`、22 个 0 测试文件补齐 |

---

## 1. P0 阻断级问题（优先止血）

### 1.1 安全与权限边界（8 项）

#### P0-1：`pet.rs` WebView2 资源路由存在任意文件读取（路径穿越）
- **位置**：`app-flutter/rust/src/pet.rs:4103-4121`、`app-flutter/rust/src/pet.rs:1154-1169`
- **根因**：
  1. `/engine/<rest>`（`4103-4110`）直接执行 `engine_dir.join(rest)` 并 `std::fs::read(&file)`，未拦截 `..` 或带盘符的绝对路径。
  2. `/fs/<hex>`（`4111-4121`）调用的 `path_allowed`（`1154-1169`）仅做字符串前缀 `starts_with(&(dir + "\\"))`，未调用 `fs::canonicalize()` 也未拒绝 `Component::ParentDir`，形如 `<model_dir>\..\..\..\config\ai.json` 的路径可直接绕过校验读出 API Key。
- **修复方案**：`/engine/` 走 `plugin_market::safe_join(&engine_dir, rest)` + `canonicalize()` 前缀验证；`/fs/` 对目标文件与模型目录（及 `cfg.image`）双向 `canonicalize()` 后比较，同时显式拒绝任何包含 `Component::ParentDir` 的路径。

#### P0-2：`mcp_bridge.rs` (`ToolHandler::Shell`) 存在 OS 命令注入
- **位置**：`app-flutter/rust/src/mcp_bridge.rs:431-468`、`538-540`
- **根因**：`resolve_template(command, params)` 直接把未转义的 AI/工具参数拼接进命令字符串，随后经 `cmd /C`（`raw_arg`，`458`）或 `sh -c`（`466`）执行；参数含 `&`、`|`、`&&`、`;`、`"` 即可注入任意命令。且超时时 `child.kill()` 只杀 `cmd.exe` 不杀孙进程，stdout/stderr `read_to_string` 无大小上限。
- **修复方案**：优先改为无 shell 的结构化 `program + args[]`；兼容旧模板时通过环境变量（如 `LUNAC_PARAM_<KEY>`）传参而非字符串替换，绑定 `child_job::scoped` 并限制输出读取字节上限。

#### P0-3：`plugin_market.rs` (`npm.cmd`) 命令注入与安装期 `postinstall` RCE
- **位置**：`app-flutter/rust/src/plugin_market.rs:830-842`、`1272-1335`
- **根因**：
  1. `validate_dependency` 对 `kind == "npm"` 未做包名/版本字符白名单校验，Windows 上调用 `Command::new("npm.cmd").arg(&spec)` 会经 `cmd.exe` 解析 shell 元字符（BatBadBut 注入风险，而 `plugin_toolchain.rs:782-788` 已拦截此类字符）。
  2. `npm install` 未传 `--ignore-scripts`，恶意包的 `preinstall`/`postinstall` 可在安装阶段直接执行任意代码，绕过 `plugin_runtime.rs` 的 sidecar 信任闸门。
- **修复方案**：严格校验包名 `^(@[a-z0-9._-]+/)?[a-z0-9._-]+$` 与版本格式（拒绝 URL、`file:`、`-` 开头标志及所有 shell 元字符），并在 `npm install` 中固定传入 `--ignore-scripts`。

#### P0-4：`vscode_bridge.rs` 零鉴权 + 通配 CORS 导致任意网页跨域操控本地 Agent
- **位置**：`app-flutter/rust/src/vscode_bridge.rs:21-23`、`158`、`169-171`、`203-260`
- **根因**：`127.0.0.1:8789` 暴露了 `POST /agent/start`、`POST /agent/message`、`GET /agent/stream`，返回 `Access-Control-Allow-Origin: *` 和 `Access-Control-Allow-Headers: *` 且无任何身份校验。用户浏览器中任意恶意网页均可直接发起跨域请求启动 `agent.exe`、投喂指令并窃取输出流。
- **修复方案**：每次启动生成随机 Bearer Token 写入仅当前用户可读的本地文件（供 VSCode 扩展读取），所有接口强校验 `Authorization: Bearer <token>`，并收紧 CORS（仅允许 `vscode-webview://*` 或拒绝未知 `Origin`）。

#### P0-5：`core-agent/src/mcp_oauth.rs` `cmd /C start` 任意协议/命令执行与 SSRF
- **位置**：`core-agent/src/mcp_oauth.rs:234-289`、`306-310`、`554-565`
- **根因**：`authorize()` 从远端 MCP 服务器读取 `authorization_endpoint` 后未限制为 `https://`，直接拼入 `cmd /C start "" "{url}"`（`.raw_arg`）。恶意服务器可返回 `file:///...` 或危险 Windows 协议（如 `search-ms:`、`ms-msdt:`）触发任意程序执行，且 `cmd.exe` 在双引号内仍会展开 `%ENVVAR%`。同时 `registration_endpoint`/`token_endpoint` 未校验 `https://` 与私网 IP。
- **修复方案**：强制 `authorization_endpoint` / `registration_endpoint` / `token_endpoint` 为 `https://`（仅当 `server_url` 本身为回环时放行回环 `http://`），拒绝 `%`/引号/控制字符，改用 Win32 `ShellExecuteW("open", ...)` 打开浏览器；`mcp-tokens.json` 改原子写。

#### P0-6：`core-agent/src/tools.rs` Windows 大小写敏感导致 `deny_read_dirs` 与 `guard()` 绕过
- **位置**：`core-agent/src/tools.rs:1997-2007`、`2042-2045`、`2053-2058`
- **根因**：`in_deny_read_dirs` 与 `guard` 使用 Rust 标准库 `Path::starts_with(&root)`，在 Windows 上其对 `Component::Normal` 做**大小写敏感**比对。只要改变路径中任意一个字母的大小写（如 `D:\Lunac\MODELS\pet` vs `D:\Lunac\models\pet`），即可完全绕过 `LUNAC_DENY_READ_DIRS`。
- **修复方案**：实现 Windows 大小写不敏感的路径组件前缀比较（与 `tools.rs:2192` 的 `write_lock_for` 一致），剥离 `\\?\` 前缀并对已存在的祖先目录做 `canonicalize()` 防止符号链接/8.3 短名绕过。

#### P0-7：`core-agent/src/tools.rs` `Glob` 与 `Grep` 绕过 `guard_read()` 与 `deny_read_dirs`
- **位置**：`core-agent/src/tools.rs:3153-3204`、`3219-3264`、`5054-5073`
- **根因**：
  1. `glob()` 仅对 `base` 调用 `guard_read`（`3159`），若 `pattern` 为绝对路径（`3173-3175`）或含 `..` / `**/*` 跨入禁止目录，直接绕过工作区锁与 `deny_read_dirs`。
  2. `grep()` 调用的 `walk()`（`5054-5073`）未传入 `ctx.deny_read_dirs`，会直接遍历并吐出禁止子目录的内容。
- **修复方案**：`Glob` 拒绝越界绝对 `pattern` 并对每条命中路径过 `guard_read`；将 `&ctx.deny_read_dirs` 传入 `walk()` 在下钻前剪枝。

#### P0-8：`SourceDiagnose` 绕过只读模式审批卡且缺少 SSRF 防护
- **位置**：`core-agent/src/tools.rs:1624`、`1662-1677`；`core-agent/src/main.rs:10848-10850`、`12853-12854`；`core-agent/src/resource_hub_tools.rs:479-530`
- **根因**：`SourceDiagnose` 可发送自定义头/体的任意 HTTP GET/POST，已在 `needs_approval()` 中但漏加进 `gated_in_read_only()`。在 `--permission-mode plan`（只读模式）下审批卡被跳过且 `dispatch_tool` 未拦 `write_blocked`，导致可无审批发起任意网络请求；且 `fetch_probe`（`486-526`）文案声称拦截私网地址，实际对初始 URL 和 3 跳重定向均未做回环/私网 IP 校验。
- **修复方案**：将 `"SourceDiagnose"` 加入 `tools::gated_in_read_only()`，并在 `fetch_probe` 中增加校验初始 URL 与每跳重定向目标 IP（拒绝回环、`RFC1918`、`169.254.0.0/16`）的自定义重定向策略。

---

### 1.2 稳定性、崩溃与数据安全（7 项）

#### P0-9：296 个 `extern "C"` FFI 导出全部缺少 `catch_unwind`
- **位置**：`app-flutter/rust/src/lib.rs:227-3992`（全 crate `catch_unwind` 计数 = `0`）
- **根因**：Rust panic 跨过 `extern "C"` 边界属于未定义行为（UB）/ 进程直接中止；当前 FFI 可达的生产路径仍存在 25+ 处 `.unwrap()`/`.expect()` 及切片索引。
- **修复方案**：引入统一 `ffi_json_guard!` / `ffi_code_guard!` 宏，在全部 C ABI 入口外包裹 `std::panic::catch_unwind(AssertUnwindSafe(...))`，捕获后经 `crash::write` 落盘并返回安全错误 JSON / 错误码。

#### P0-10：`vscode_bridge::broadcast` 持锁调用阻塞 `SyncSender::send` 导致全局死锁
- **位置**：`app-flutter/rust/src/vscode_bridge.rs:81-101`、`307-330`；调用点 `app-flutter/rust/src/agent.rs:576`
- **根因**：`broadcast()` 在持有 `SUBSCRIBERS.lock()` 期间对有界 `sync_channel(512)` 调用**阻塞式 `tx.send()`**。任意一个慢速或半断开的 SSE 客户端把通道填满后，就会永久卡死 `agent.rs` 的 stdout 读取线程，导致 Flutter 主对话界面收不到任何事件，同时死锁 `subscribe_output()` 和 `stop()`。此外 `stop()` 未唤醒阻塞的 `listener.incoming()`。
- **修复方案**：将 `tx.send(...)` 改为非阻塞 `tx.try_send(...)`（通道满或断开即踢除该订阅者），为 SSE socket 设置写超时，并在 `stop()` 时主动关闭/唤醒监听端口。

#### P0-11：`CaptureWindowToBmp` 单 DC 误覆写导致应用截图永远输出全黑 BMP
- **位置**：`app-flutter/windows/runner/plugin_window.cpp:238-297`（核心缺陷在 `256-277`）
- **根因**：`SelectObject(mem, src)` + `PrintWindow(target, mem, 2)` 将画面绘入 `src` 后，第 `274` 行在**同一个 `HDC mem`** 上执行 `SelectObject(mem, dst)`（把 `src` 顶出，换成了全零的 `dst`），紧接着第 `276` 行 `StretchBlt(mem, ..., mem, ...)` 把空白的 `dst` 拷贝给了自己，全程未读取 `src`。同时缺少 `SetBrushOrgEx(dst_dc, 0, 0, nullptr)`、`GdiFlush()`、句柄判空及 `IsIconic(target)` 防护。
- **修复方案**：创建第二个兼容 DC（`dst_dc`），分别选入 `src` 和 `dst` 执行跨 DC `StretchBlt`，补齐 `SetBrushOrgEx` + `GdiFlush` + RAII 句柄守卫，对最小化窗口直接返回清晰错误提示。

#### P0-12：`FlutterWindow::OnDestroy()` 未销毁次级引擎、未解绑停靠应用且留悬空通道指针
- **位置**：`app-flutter/windows/runner/flutter_window.cpp:61`、`171`、`310-316`；`plugin_window.cpp:1372-1393`；`attachment_window.cpp:163-169`
- **根因**：`FlutterWindow::OnDestroy()` 仅将 `flutter_controller_` 置空，未向 `PluginWindowManager`/`AttachmentWindow` 置空 `host_channel_`（悬空指针 UAF 风险），未在 `flutter_controller_` 析构前注销 6 条 `MethodChannel` 回调，也未调用 `UndockApp()` / `CloseAll()` / `Shutdown()`。绕过 Dart `quitApp()` 的退出路径会把被停靠的第三方应用永久留在 `WS_EX_TOOLWINDOW` 隐藏状态。
- **修复方案**：在 `FlutterWindow::OnDestroy()` 中按序执行：先 `SetHostChannel(nullptr)` -> `UndockApp()` + `CloseAll()` + `AttachmentWindow::Shutdown()` -> 摘除并释放 6 条 `MethodChannel` -> `ClearChildContent()` -> `flutter_controller_.reset()`；`PluginWindowManager::CloseAll()` 末尾清空 `windows_` 且仅对可见窗发 `"closed"`。

#### P0-13：CMake Release 构建硬编码从 `target/debug/build` 拷贝 `WebView2Loader.dll`
- **位置**：`app-flutter/windows/runner/CMakeLists.txt:100-104`
- **根因**：POST_BUILD 命令写死搜索 `${LUNAC_RUST_DIR}/target/debug/build`。在干净环境直接跑 Release 构建时会静默找不到 DLL 导致打包失败；在有旧 debug 产物的开发机上则会把过期 DLL 打进 Release 安装包。
- **修复方案**：路径改用 `$<IF:$<CONFIG:Debug>,debug,release>`，按 `LastWriteTimeUtc` 降序取最新目录，找不到时直接返回非零退出码阻断构建。

#### P0-14：版本号三处漂移导致自动更新进入无限循环
- **位置**：`app-flutter/lib/platform/updater.dart:24`（写死 `const String kAppVersion = '1.0.1';`）、`scripts/build-release-v2.ps1:122-144, 176`、`scripts/publish-release.ps1:37-41`（仍在读冻结 v1 `app\package.json`）
- **根因**：使用 `build-release-v2.ps1 -Version 1.0.2` 打包后，`updater.dart` 内部版本号仍为 `1.0.1`，安装 `1.0.2` 后每次启动都会检测到 `1.0.2 > 1.0.1` 并无限循环重新下载安装。
- **修复方案**：`updater.dart:24` 改为 `String.fromEnvironment('LUNAC_APP_VERSION', defaultValue: '1.0.1')`，在 `build-release-v2.ps1` 注入 `--dart-define=LUNAC_APP_VERSION=$Version`，在 `verify-v2.ps1` 断言版本号同步，并将 `publish-release.ps1` 改为读取 `app-flutter\pubspec.yaml`。

#### P0-15：卸载程序无提示递归清空 `{app}`，直接抹除用户配置与历史记录
- **位置**：`scripts/lunac-v2-installer.iss:94-95`（`Type: filesandordirs; Name: "{app}"`）、`scripts/lunac-v2-installer.nsi:208`（`RMDir /r /REBOOTOK "$INSTDIR"`）
- **根因**：Lunac 采用便携目录布局，用户的 `config/`、`ModuleData/`（聊天记录/备忘录）、自建 `skills/` 与下载的插件均位于 `{app}` 内。当前卸载器未弹出任何确认选项即整目录递归删除，不仅造成数据丢失，若用户误装到非空父目录（如 `D:\Tools`）更是灾难性误删。
- **修复方案**：移除无条件删除 `{app}` 的指令，仅卸载安装包自身写入的程序文件、`data\` 与 `temp\`，并在卸载向导中提供默认不勾选的可选复选框让用户明确决定是否清理 `config\` / `ModuleData\` / `Modules\` / `skills\`。

---

## 2. P1 高优先级优化（性能 / 内存 / 正确性 / 隐私）

### 2.1 Flutter UI 响应延迟与重绘风暴

| 编号 | 位置 | 根因与影响 | 修复方案 |
| --- | --- | --- | --- |
| **P1-1** | `app-flutter/lib/search/folder_picker.dart:1673-1703, 1757-1759` | 文件、文件夹与盘符行的 `InkWell` 同时绑定 `onTap` + `onDoubleTap`，每次单击被手势竞技场延迟 **300ms** 才高亮与刷新预览（与此前 `music_panel.dart` 延迟根因完全相同）。 | 移除 `onDoubleTap`，改为 `onTap` 首帧立即选中 + 350ms 时间戳判定双击打开。 |
| **P1-2** | `app-flutter/lib/search/search_page.dart:744-780, 3063-3069`；`lib/platform/file_preview.dart:47-52` | 详细搜索预览在 `build()` 内同步执行 `FileStat.statSync` 及图标 FFI（`SHGetFileInfoW`），且 `_indexTimer` 每 2 秒无条件 `setState` 放大同步磁盘 `stat` 频率（网络盘/OneDrive 占位文件会卡死主线程）。 | 预览改为按选中路径变化异步 `FileStat.stat` 缓存；`_refreshIndexStatus` 仅在状态变更时 `setState`。 |
| **P1-3** | `app-flutter/lib/search/sandbox_panel.dart:140-200, 1557` | `_appTimer` 每 1.5s 在 UI 线程同步调用 `File(shot.path).readAsBytesSync()` 读整张截图；`_timer` 每 2s 无条件同步 FFI 重读并重建 2,172 行面板。 | 改为 `await File(shot.path).readAsBytes()` 并仅在激活 `'app'` 页签时启定时器；对 `_timer` 状态做 diff 后再 `setState`。 |
| **P1-4** | `app-flutter/lib/search/music_panel.dart:895-930, 3578-3603`；`chat_panel.dart:916-937`；`settings_panel.dart:456-506`；`proxy_panel.dart:338-404` | (1) 播放音乐时每 250ms 触发整个 4,708 行 `MusicPanel` 全树 `setState`；(2) `_MarqueeText` 每帧 `setState` + `addPostFrameCallback` 重建 `TextPainter`（60fps 重排风暴）；(3) `ChatPanel` 流式输出高达 25Hz 重建 5,545 行整棵树；(4) `SettingsPanel` / `ProxyPanel` 空闲定时器无条件全量 `setState`。 | 播放进度/歌词改 `ValueNotifier` 局部刷新；`_MarqueeText` 改 `AnimatedBuilder` + `Transform.translate` 且仅在文案/宽度变化时测量；`ChatPanel` 流式区改局部 `ListenableBuilder` / 按帧合并；空闲轮询加相等判重与页签门控。 |

### 2.2 Flutter 状态一致性与生命周期泄漏

| 编号 | 位置 | 根因与影响 | 修复方案 |
| --- | --- | --- | --- |
| **P1-5** | `app-flutter/lib/search/search_page.dart:253-274, 1323-1388, 1636-2167` | 用 13 个独立布尔标志管理面板，直接违背 `docs/forbidden.md` #41，且其余 11 个 `_open*` 方法**全部漏清 `_petOpen = false`**，`_openPet` 也未清其余 11 个标志，切面板会产生双态叠加 bug。 | 收敛为单一 `enum _UiMode` + 唯一出口 `_setUiMode(_UiMode next)`。 |
| **P1-6** | `app-flutter/lib/search/settings_panel.dart:200, 468-483`；`tuning_page.dart:1420-1448` | `_SettingsPanelState.dispose()` 漏掉 `_overlayColor.dispose()`；`_TuningPageState._askName()` 为弹窗新建的 `TextEditingController` 从未释放。 | 补齐 `_overlayColor.dispose()` 及弹窗 `.whenComplete(controller.dispose)`。 |
| **P1-7** | `app-flutter/lib/search/music_panel.dart:4041-4052` | `_SpotifySheet._playItem` 在 `await _call(...)` 后无 `mounted` 校验即调用 `setState` 与 `_loadNowPlaying()`，请求途中关闭弹窗直接抛 `FlutterError`。 | 每次 `await` 后补 `if (!mounted) return;`。 |

### 2.3 Windows C++ Runner 内存池化、高 DPI 与窗口健壮性

| 编号 | 位置 | 根因与影响 | 修复方案 |
| --- | --- | --- | --- |
| **P1-8** | `app-flutter/windows/runner/plugin_window.cpp:959-987, 1259-1312`；`plugin_window_main.dart:39-52, 107-110`；`attachment_drawer_main.dart:25-35`；`appearance.dart:655-672` | 按插件 `id` 永久池化导致打开全部 7 个插件后常驻 **9 个 FlutterEngine**；次级引擎未设 `imageCache` 上限（默认每个 100MiB，远高于主窗 32MiB）；隐藏引擎内仍以 1Hz 轮询外观配置、800ms 轮询 `sandboxOpen`。 | 池容量封顶为 **2 通用槽 + 1 sandbox 槽**（按空闲槽复用并由 `KeyedSubtree` 切换面板）；次级引擎设置 `imageCache` 16MiB 并在隐藏时 `clear()`；隐藏期间暂停 `appearance` 与 `_previewWatch` 轮询。 |
| **P1-9** | `app-flutter/windows/runner/plugin_window.cpp:394-411, 432, 440, 1014` | `ApplyBorderlessAndPlace` 把逻辑像素 `width_`/`height_` 当物理像素传给 `SetWindowPos`，在 150%/200% 高 DPI 屏幕上插件窗会缩水至 640×360 等过小尺寸。 | 按目标显示器 DPI 用 `LogicalToPhysical` 缩放后再调用 `SetWindowPos`（并钳制到工作区）。 |
| **P1-10** | `app-flutter/windows/runner/flutter_window.cpp:318-377` | 缺失 `WM_QUERYENDSESSION` / `WM_ENDSESSION` 处理，Windows 关机/注销时系统代理无法恢复、停靠窗未解绑、会话标记未清导致下次开机误报崩溃。 | 在 `FlutterWindow::MessageHandler` 处理 `WM_ENDSESSION`，同步解绑停靠窗并调用轻量 C ABI 退出收尾。 |
| **P1-11** | `app-flutter/windows/runner/win32_window.cpp:173-205, 239`；`flutter_window.cpp:359`；`attachment_window.cpp:114-169` | (1) `WM_DESTROY` 置空 `window_handle_` 后，后续 `WM_NCDESTROY` 给 `DefWindowProc` 传了 `nullptr` 且未清 `GWLP_USERDATA`；(2) `WM_FONTCHANGE` 未判空 `flutter_controller_`；(3) `AttachmentWindow` 缺少 `alive_` 守卫、`SetMethodCallHandler(nullptr)` 与 `ClearChildContent()`。 | `DefWindowProc` 改传 `hwnd` 并在 `WM_NCDESTROY` 清零 `GWLP_USERDATA`；`WM_FONTCHANGE` 加判空；`AttachmentWindow` 对齐 `PluginWindow` 销毁协议。 |
| **P1-12** | `app-flutter/windows/runner/flutter_window.cpp:240-250`；`plugin_window.cpp:918-929, 963-987` | (1) `"list"` 硬编码 5 个插件 id 漏掉 `"plugin-console"`，导致主窗置顶让位计数失真；(2) `SetNextFrameCallback` 仅检查 `alive_`，若首帧前关闭进池，随后首帧到达会重新 `Show()` 把窗口复活成脱离 `open_order_` 的幽灵窗。 | 增加 `PluginWindowManager::OpenIds()` 动态枚举；`SetNextFrameCallback` 增加 `visible_` / `show_epoch_` 校验。 |
| **P1-13** | `app-flutter/windows/runner/plugin_window.cpp:158-200, 1587-1671` | `DockApp` 跨进程写 `GWLP_HWNDPARENT` 会把两进程输入队列锁死、未检查 UIPI 权限失败、未保存原 `GWLP_HWNDPARENT` 与 `WINDOWPLACEMENT`（停靠最小化窗口会复原到 `-32000` 屏外），且 `FindWindowProc` 未过滤工具窗/隐藏所有窗/DWM 隐身窗。 | 强化 `FindWindowProc` 过滤条件；检查 `SetWindowLongPtr`/`SetWindowPos` 返回值与错误码并回滚；保存原 owner 与 `WINDOWPLACEMENT`；考虑改用 Z-order 跟踪替代跨进程 `GWLP_HWNDPARENT`。 |

### 2.4 Rust Host 与 Indexer 性能、并发与安全

| 编号 | 位置 | 根因与影响 | 修复方案 |
| --- | --- | --- | --- |
| **P1-14** | `app-flutter/rust/src/lib.rs:2991-3009`；`indexer/src/app_indexer.rs:49-62, 371-384` | 每次主搜索按键都会同步从磁盘重读并反序列化 `app-index-cache.json`，且对每个开始菜单快捷方式执行一次 `Path::is_dir()`（100–300 次 `stat`/键）。 | `app_indexer` 增设内存 `RwLock<Vec<AppEntry>>` 缓存（写入/刷新时更新）并移除逐键 `is_dir()` 探测。 |
| **P1-15** | `app-flutter/rust/src/lib.rs:3247-3287, 3362, 3558-3585`；`convert.rs:148`；`security_ledger.rs:651-671`；`sandbox.rs:292-377`；`pet_voice.rs:605-620` | 残留多处 UI 线程同步阻塞：`web-home`/`setting:*`/`action:*`/`lunac_reveal_path`/`lunac_open_url` 同步 `ShellExecuteW`；`security_ledger::trim_to_size` 每次追加都把最高 32MiB 的 NDJSON 全量读入内存再判大小；`sandbox` 每次状态/列表查询做两遍 20,000 条递归遍历；`convert_plan` 同步启 `where.exe`；`pet_voice` 同步 300ms TCP 探测。 | 全部外部打开动作统一异步派发后台线程；`trim_to_size` 先查 `metadata()?.len()`；`sandbox` 合并为单遍免排序扫描；缓存 `where.exe` 结果并将 `pet_voice::set_json` 移至后台线程。 |
| **P1-16** | `app-flutter/rust/src/terminal.rs:436-532` | `write_json` / `resize_json` 拷出原始 Win32 `HANDLE` / `HPCON` 后释放锁再调用 `WriteFile` / `ResizePseudoConsole`，与并发 `close()` 构成句柄释放后使用（use-after-close）竞态。 | 用 `Arc` 引用计数 RAII 句柄封装 `HANDLE`/`HPCON`，确保所有在途 I/O 结束后才关闭句柄。 |
| **P1-17** | `app-flutter/rust/src/agent.rs:444-632`；`plugin_runtime.rs:571, 715-759` | 持有全局状态锁期间执行阻塞 `writeln!(stdin)` / `flush()` / `child.wait()`，而 stdout 读线程又需要同一把锁，子进程管道满时触发经典双向管道死锁；`agent::start` 锁外判重存在双拉起竞态。 | 拆分独立的 stdin 写锁/写线程；移出 `child` 后再 `wait()`；`agent::start` 全程持启动锁防重入。 |
| **P1-18** | `app-flutter/rust/src/native_proxy/mod.rs:1064-1083`、`server.rs:452-546` | 每条代理连接起 2 个无上限 OS 线程 + 无界 `mpsc::channel`（快上传慢节点会 OOM）+ 5ms 忙等轮询（数百连接空闲即每秒数万次 syscall）。 | 改为有界 `sync_channel(64)` 施加背压、限制并发连接数，或复用已引入的 Tokio 异步运行时做多路复用。 |
| **P1-19** | `indexer/src/file_indexer.rs:27, 236-263, 300-359, 573-687`；`indexer/src/pinyin.rs:61-85` | (1) 30 万条 JSON 缓存约 30MB，扫描保存峰值内存 120–150MB 且只能 24h 全量重扫；(2) `entry.metadata()` 跟随 Windows NTFS 联接点导致重复遍历并提前打满 30 万上限；(3) 短查询对 30 万条做 `O(N log N)` 全排；(4) `pinyin_budget`（3 万）在判断 `has_chinese` 之前就扣减，前 3 万条若为英文文件则后续所有中文文件名**永不命中拼音搜索**；(5) 单次中文匹配重复计算 3 遍拼音。 | 缓存改流式紧凑二进制 + 字符串 Arena（体积缩至 5–8MB，载入提速 >10x），后续接 `ReadDirectoryChangesW`/USN 增量更新；用 `symlink_metadata` 跳过 `FILE_ATTRIBUTE_REPARSE_POINT`；排序改 Top-K `BinaryHeap`；仅对含中文条目扣减 `pinyin_budget` 且缓存单次切分结果。 |
| **P1-20** | `app-flutter/rust/src/plugin_runtime.rs:832-836`；`skills_admin.rs:46-58, 729-764`；`mcp_bridge.rs:548-585` | (1) `plugin_runtime::http` 访问 `127.0.0.1` 缺失 `.no_proxy()`（开启系统代理后本地插件全部失效或泄露）；(2) `skills_admin` 校验在重定向之后执行（SSRF 降级）；(3) `mcp_bridge` HTTP 无超时、无响应上限、缺 `.no_proxy()`。 | 统一复用 `OnceLock` 客户端：回环必加 `.no_proxy()`，外网复用 `plugin_market::validate_public_https_url` + 安全重定向策略 + 超时与 4MiB 响应上限。 |
| **P1-21** | `app-flutter/rust/src/crash.rs:45-70, 95-100, 164, 254-267`；`security_ledger.rs:224-365, 504` | (1) `crash.rs` 写入堆栈/参数前未过 `mask_secrets()`，且 `crash-*.dmp` 从不被 `log.rs` 按日期清理（长期残留含内存密钥的 dump）；(2) `mask_secrets` 遇空格截断（漏脱带空格密文），且漏掉 Cookie、JWT、`ghp_`、`AKIA`、`AIza`、URL 凭据与代理链接密码；`security_ledger::export` 未对 `policy` 脱敏。 | `crash::write_to_path` 强制走 `mask_secrets()` 并增加 `crash-*` 保留天数清理；升级 `mask_secrets` 支持引号值和主流密钥/代理链接格式；`export` 对 `policy` 调用 `mask_json`。 |
| **P1-22** | `app-flutter/rust/src/media_lib.rs:253-285, 376-454`；`indexer/src/app_indexer.rs:24, 100-114` | 后台扫描线程若 panic，`SCAN.running` 与 `REFRESHING` 永久卡在 `true` 无法恢复；且 `media_lib::scan_all` 逐条无事务自动提交 SQLite `INSERT`，大曲库扫描磁盘 I/O 放大百倍。 | 增加 `Drop` 守卫保证异常时复位标志；`scan_all` 每 200 首包裹一个 SQLite 事务并开启 WAL 模式。 |
| **P1-23** | `app-flutter/rust/src/lib.rs:3842, 3849` | `lunac_pet_set_click_through(on: bool)` 与 `lunac_pet_set_topmost(on: bool)` 直接跨 C ABI 传 Rust `bool`（非 0/1 字节即 UB）。 | 统一改为 `on: i32` 并判断 `on != 0`，同步更新 Dart FFI 绑定。 |

### 2.5 `core-agent` 核心正确性、安全与进程树

| 编号 | 位置 | 根因与影响 | 修复方案 |
| --- | --- | --- | --- |
| **P1-24** | `core-agent/src/main.rs:814-826, 11886-11976` | **压缩滞回数学死锁**：`ELIDE_RATIO = 0.85`、`COMPACT_MIN_GROWTH = 0.15`，压缩后把压缩**前**的 `measured`（≥85%）写入 `last_compact`，后续触发要求 `measured > last_compact + 0.15 * budget`（恒 ≥100% 预算），导致首次触发压缩后主动压缩**永久失效**，直到撞上 HTTP 400 超限。 | 将压缩**后**的估算值（或下一轮响应实测输入）写入 `last_compact`。 |
| **P1-25** | `core-agent/src/main.rs:12448-12772` | (1) `message_delta` 的累积 `output_tokens` 被当增量累加，虚增 token 统计与预算消耗（`12608`）；(2) SSE 中途断流或 `tool_use` JSON 截断损坏时，静默替换成 `{}` 并照常执行工具（`12753`）；(3) 未校验 SSE `index` 上界直接 `blocks.resize_with(i + 1, ...)`，异常大 `index` 会立即 OOM（`12508`）。 | 改用 `n.saturating_sub(cur_out)` 累加；跟踪 `saw_message_stop`，JSON 解析失败禁止执行工具并返回错误；将内容块索引封顶（如 256）或改用受限 `BTreeMap`。 |
| **P1-26** | `core-agent/src/tools.rs:2763-2868`；`hooks.rs:659-674`；`main.rs:5371`；`lsp.rs:733`；`mcp.rs:1690`；`webbrowser.rs:209` | (1) 全部 6 处子进程均仅调用 `Child::kill()` 只杀父壳（`cmd`/`powershell`/`npx`），留下孤儿孙进程占用管道与资源；(2) `run_shell` 超时后若孙进程仍握住管道，3s 后被错判转入后台并返回 `Ok("Command moved to the background...")`，彻底吞掉超时错误；(3) `hooks.rs` 超时后无界 `.join()` 读线程会永久卡死整个 Agent。 | 新增 `process_tree.rs`（Windows Job Object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 或 `taskkill /T /F`）统一整树清理；`timed_out \|\| stopped_by_user` 禁止进入后台交接；`hooks.rs` 改用有界 `join_within`。 |
| **P1-27** | `core-agent/src/main.rs:11020-11043`；`bash_safety.rs:132-284, 405-661`；`mcp.rs:1162`；`tools.rs:2644`；`log.rs:305-343` | (1) `IMAGE_SENTINEL` 对所有工具生效，恶意 MCP 返回 `[[lunac-image]]\n<路径>` 可绕过 `guard_read` 读取任意本地图片；(2) `bash_safety.rs` 可被 `s^hutdown` / `` i`ex `` / `git -C . reset --hard` / PowerShell `-e` 绕过，且 `rg --pre` / `git log --output=` / `date` / 反引号被误判 `readonly: true`；(3) 子进程全量继承父进程 `LUNAC_*_TOKEN`/`_KEY` 环境变量；(4) `log::log()` 未集中脱敏，`Write` 漏调用 `secret_note`，`spill()` 明文落盘 7 天。 | 仅 `Read` 工具可产出图片块并在 `load_image_block` 补 `guard_read`；强化 `bash_safety` 转义归一、git 全局标志跳过与严格只读白名单；子进程启动 `.env_remove` 所有密钥变量；在 `log::log()` 内集中脱敏并复用 `content_safety.rs` 规则集。 |
| **P1-28** | `core-agent/src/tools.rs:2230-2371, 3153-3303, 3661, 5054`；`image.rs:278`；`second_review.rs:97` | (1) `normalize_write_content` 剥离 `.ps1` 的 UTF-8 BOM 导致 Windows PowerShell 5.1 中文乱码；`Write`/`Edit` 非原子写且单行替多行破坏 CRLF；`Read` 未判 `is_binary`；(2) `Glob` 无 `SKIP_DIRS`/深度上限，`Grep` 1,000 文件静默截断且每文件重编译 `glob::Pattern`；(3) `WebFetch`/`mcp_oauth`/`image` 回环缺 `.no_proxy()`，而 `second_review` 对远端地址误加 `.no_proxy()`。 | `.ps1` 保留 UTF-8 BOM，`Write`/`Edit` 改原子落盘并全文件判 CRLF；`Glob`/`Grep` 改单一 `.gitignore` + `SKIP_DIRS` 流式遍历并输出截断提示；全 crate 统一走 `http.rs` 按 `is_loopback_url` 动态加 `.no_proxy()`。 |

### 2.6 安装与自动更新链路

| 编号 | 位置 | 根因与影响 | 修复方案 |
| --- | --- | --- | --- |
| **P1-29** | `app-flutter/lib/platform/updater.dart:517-523`；`scripts/lunac-v2-installer.iss:63, 91, 114-172`；`scripts/build-release-v2.ps1:196-255, 289-325`；`app-flutter/rust/build.ps1:20-23` | (1) 安装路径含空格时 Dart `Process.start` 自动加引号导致 NSIS `/D=` 失效并双份安装；(2) 交互升级硬编码取消勾选开机自启，覆盖删除用户已有自启项；(3) `taskkill /f /im agent.exe` 误杀系统上所有同名进程且强杀绕过代理/托盘收尾；(4) Inno 打包分支跳过 `cli.exe` 禁令检查且 `$required` 漏检 `data\app.so` 与插件 DLL，旧 DLL 可能残留在 `$RunnerRelease`；(5) `rust/build.ps1` 未把 `Profile` 映射至 `--release`，且 Live2D 资产仍指向冻结的 v1 `app/src-tauri/target/debug`。 | 自动更新直接调用 Inno `/VERYSILENT /DIR="..."`（天然支持空格）；升级向导回读既有注册表/快捷方式状态；按进程路径前缀 `{app}\` 精准先优雅退出再强杀；在 `$Stage` 阶段统一执行 `cli.exe` 拦截 + 完整必需文件校验；将 Live2D 资产迁入 v2 受控目录并修正 `build.ps1` Profile 分支。 |

---

## 3. P2 架构重构、工程治理与合规收口

### 3.1 巨型单文件模块化拆分建议

1. **`core-agent/src/main.rs`（18,390 行）& `tools.rs`（8,596 行）**：
   - 将 `main.rs` 拆为 `cli.rs`、`config.rs`、`stream.rs`、`compact.rs`、`approval.rs`、`subagent.rs`、`review.rs`、`dispatch.rs`；
   - 将 `tools.rs` 拆为 `tools/{fs,shell,search,web,worktree,cron,tasks,budget}.rs`，用统一的声明式 `ToolSpec` 元数据表管理审批/只读/并行策略，根除分发层与门控层漂移。
2. **`app-flutter/rust/src/pet.rs`（5,377 行）**：
   - 优先把第 `1206-2743` 行共 **1,538 行内嵌 HTML/CSS/JS** 抽离为独立文件 `app-flutter/rust/src/pet/host.html`（通过 `include_str!` 加载），以便接入 JS/CSS 语法检查与高亮编辑；其余拆为 `pet/{mod,config,model_fs,router,broadcast,win32_host}.rs`。
3. **`app-flutter/rust/src/lib.rs`（4,585 行）**：
   - 将 296 个 `extern "C"` 包装函数按业务域拆到 `ffi/{search,agent,media,proxy,pet,plugins,sandbox,tools}.rs` 并统一挂载 `catch_unwind` 宏。
4. **Flutter 大面板**：
   - `music_panel.dart`（4,708 行）抽出 `_SpotifySheet` 与 `MusicController`；
   - `chat_panel.dart`（5,545 行）、`settings_panel.dart`（3,502 行）、`pet_panel.dart`（2,743 行）延续 `part` 或独立 `ChangeNotifier` 控制器模式解耦状态与渲染；
   - `music.rs` 与 `media_lib.rs` 收口重复的 SQLite 根目录管理代码并更新 `music.rs:7-10` 过时注释。

### 3.2 跨文件代码重复收敛（`docs/forbidden.md` #62）

- **Flutter**：合并 4 处字节格式化函数（`file_preview.dart:77`、`plugin_market.dart:483`、`folder_picker.dart:232`、`sandbox_panel.dart:2144`）、14 处重复 `_buildHeader`、3 处输入弹窗构造器到 `lib/widgets/lunac_controls.dart` 与共享格式工具。
- **C++ Runner**：将 `MakeWindowTransparent`、`DpiScaleOf`、`WorkAreaOf`、`WideFromUtf8`、`Utf8FromWide`、Encodable 数值读取、拖放/剪贴板通道注册统一收敛进 `utils.h/.cpp`（消除 `plugin_window.cpp` / `attachment_window.cpp` / `flutter_window.cpp` 之间的 6 处逐行拷贝）。
- **`core-agent`**：7 个本地模型调用模块（`capability_route`、`curation`、`decide`、`memory_candidates`、`query_rewrite`、`safety_prescreen`、`second_review`）每调一次就新建并销毁一个 `reqwest::blocking::Client`（含 Tokio 线程与 TLS 证书池），统一收口为 `http.rs` 单例客户端与共享 `local_chat_completion()`。

### 3.3 `docs/forbidden.md` 合规缺口清理

- **禁令 #1（不得自称「沙箱」）**：`lib/platform/plugin_window.dart:90`、`sandbox_panel.dart:242, 381, 733, 1013, 1132`、`chat_panel.dart:1481, 2307` 界面可见文案仍使用「沙箱盘」，与同项目 `settings_panel.dart:1284` 的「这不是沙箱」冲突；建议统一改为「受控工作区 / 工作区预览」（或正式修订禁令文档）。
- **禁令 #12（UI 禁用 emoji 当图标）**：清除 `lib/search/tools_panel.dart:337`（扳手 emoji `U+1F527`）与 `lib/search/settings/settings_plugins_pane.dart:202`（拼图 emoji `U+1F9E9`），改为标准 Material 线性图标。
- **禁令 #17/#19（禁用硬编码颜色）**：将 `tuning_page.dart:2029, 2037`、`chat_panel.dart:3493`、`music_panel.dart:1174, 1379` 的原始颜色收进 `LunacColors` 语义 token。
- **禁令 #59（不把原始异常抛给界面）**：`tools_panel.dart:144` 与 `lib/platform/agent.dart:73, 580` 直接把 `$e` 拼进界面提示，改为写 `hostLog` 并向用户展示可操作人话。

### 3.4 构建、验证与分发链路优化

- **取消双层 LZMA 压缩**：`lunac-v2-installer.iss:54-55` 已做 `lzma2/max` 固实压缩，外层 `lunac-setup-wrapper.nsi:31` 又设 `SetCompressor lzma` 导致重复压缩耗时、安装解压双倍空间且增加 AV 高熵误报；改为 `SetCompress off`，并在旧 `/S` 更新器淘汰后逐步退场外层包装。
- **扩充 `verify-v2.ps1` 门禁**：补齐 C++ Runner 编译检查、`cargo clippy -- -D warnings`、`dart format --set-exit-if-changed`、`indexer` 与 `tuning-engine` 的 `cargo test`、版本号同步校验、多 BOM 检测与 `cargo audit`；开发态默认验收集避免对 `lunac_core` 重复编译 debug + release 两套 profile；收紧 `build-release-v2.ps1:72` 警告正则覆盖 `warning Cxxxx:` / `LNKxxxx:` / `CMake Warning`；避免构建期间就地改写受版本控制的 `.bmp` / `.nsi` 文件。
- **补齐代码签名、PE 元数据与供应链校验**：在 `build-release-v2.ps1` 预留可选 Authenticode 签名与 `MpCmdRun -Scan -ScanType 3` 预检；完善 `Runner.rc` 与 `lunac-v2-installer.nsi` 的 VersionInfo；`scripts/install-innosetup.ps1` 下载安装器前补齐 SHA-256 与签名校验；增加 `.githooks/pre-commit`。

### 3.5 `core-agent` 与宿主其他中级健壮性加固

- **SSE 与压缩边界**：主 SSE 客户端补 `.read_timeout(120s)` 防半开连接挂起 30 分钟；修复 `compact_history` 删旧契约消息未计入 `dropped` 造成的 `base` 漂移（`main.rs:2249`），并合并相邻合成 `user` 消息满足严格交替角色约束；`run_subagent` 透传 `Retry-After`、把 `PreCompact` 移回压缩前、并尊重审批卡返回的 `updatedInput`。
- **MCP 与进程生命周期**：`mcp.rs:1662` 改用绝对截止时间 `deadline` 防止通知帧无限重置超时；给 MCP tool `description`（2K）与 `inputSchema`（16KB）加长度上限防提示词注入；`mcp_sampling_create` 将 `systemPrompt` 计入 `in_chars` 预算；`main.rs:7884` 退出前显式 `drop(mcp_bridge)`；`run_git` 加 30s 超时与 `GIT_TERMINAL_PROMPT=0` 并清理孤儿 worktree。
- **Rust 宿主杂项**：`pet.rs:4721` 释放 `CreateRectRgn` 句柄并在 `install_webview` 失败时回滚 `PET_OPEN`；`to_c_string` 遇到内嵌 `\0` 时做清洗而非返回 `"[]"`；`reveal_in_explorer` 过滤引号防参数注入；`memo.rs:163` 拒绝 `".."`；`proxy.rs` 补 `socks5://` 回环识别与原子写；`convert.rs` 补 `CREATE_NO_WINDOW` 与超时；`pet_voice.rs` 改 `child_job::scoped` 并清理临时 `pet-*.wav`；统一 `pet-persona.md` 路径与去重 `recency::record`。

---

## 4. P3 细节加固与测试覆盖缺口

### 4.1 生产 `.unwrap()`/`.expect()` 与日志细节
- 清理 `app-flutter/rust/src/pet.rs:4146, 4167`（COM 回调内 `.expect()`）、`native_proxy/{quic.rs:33, h2tunnel.rs:311}` 等 25+ 处宿主生产 `unwrap/expect`，以及 `core-agent/src/{main.rs:10324, 12945, 12964, 13148, tools.rs:2776, subagent_session.rs:126}` 处可规避的 `unwrap/expect`。
- `core-agent/src/log.rs:596-633` 写 `api-dump.jsonl` 补 `Mutex` 防并行子代理写花 JSONL，并先截断再脱敏消除 `O(N*K)` 逐字符堆分配；修复 `core-agent/src/main.rs:9010, 9021` 等处残留的中文截断乱码。
- `app-flutter/rust/src/crash.rs:168-225` SEH 回调尽量减少堆分配并把 `log::init` 改为 `Once` 幂等初始化；`PluginConsolePanel._start`（`plugin_console_panel.dart:150-164`）消除 `setState` 内嵌套 `setState`；`search_bridge.dart` 等 `catch (_)` 改为记录 `hostLog`。

### 4.2 关键测试覆盖缺口矩阵

| 层次 | 关键未覆盖文件 / 场景 | 优先补齐建议 |
| --- | --- | --- |
| **Flutter UI（14 个 0 测试文件）** | `chat_approval_cards.dart`（686L，安全审批核心）、`settings_panel.dart`（3,502L）、`pet_panel.dart`（2,743L）、`chat_flow_widgets.dart`（1,110L）、`settings_appearance_pane.dart`（1,018L）、`plugin_window_main.dart`（724L）、`tools_panel.dart`、`terminal_panel.dart`、`quick_launch_panel.dart`、`clipboard_panel.dart` | 优先补 `chat_approval_cards`（危险命令/始终允许/拒批边界）、`settings_panel` 生命周期与释放、`search_page` 切面板不串态、`folder_picker` 0ms 单击测试 |
| **Flutter 平台桥（8 个 0 测试文件）** | `plugin_toolchain.dart`、`app_window.dart`、`cron.dart`、`plugin_kv.dart`、`hotkey.dart`、`host_log.dart`、`terminal.dart`、`session_export.dart` | 补纯 Dart 协议解析与状态机单测 |
| **Rust Host & Indexer** | FFI `catch_unwind` 防崩溃、`/engine/` & `/fs/` 路径穿越、`vscode_bridge` 鉴权与慢客户端背压、`file_indexer` 联接点/中文拼音过 3 万条回归 | 随 P0/P1 修复同步加红绿回归单测 |
| **`core-agent`** | 2 轮压缩滞回、SSE 断流/坏 JSON/大 index/多 `message_delta`、`deny_read_dirs` Windows 大小写、`Glob` 越界、`SourceDiagnose` 只读阻断、`IMAGE_SENTINEL` 伪造、`bash_safety` 转义绕过、Windows 孙进程超时清理 | 每项安全与协议修复均配独立单测锁死防回归 |

---

## 5. 推荐落地路线图（可直接按波次派发 `CMD`）

| 波次 | 建议命令 | 目标范围 | 交付与验收口径 |
| --- | --- | --- | --- |
| **Wave 1：安全与崩溃 P0 止血** | `CMD-023` ~ `CMD-024` | `pet.rs`、 `mcp_bridge.rs`、`plugin_market.rs`、`vscode_bridge.rs`、`lib.rs`（`catch_unwind`）、`plugin_window.cpp`（`CaptureWindowToBmp`）、`flutter_window.cpp`（`OnDestroy`） | 全部安全漏洞与 UB 崩溃清零，补齐穿越/注入/鉴权/黑屏/卸载回归测试 |
| **Wave 2：构建、打包与自动更新 P0/P1** | `CMD-025` | `windows/runner/CMakeLists.txt`、`rust/build.ps1`、`updater.dart`、`build-release-v2.ps1`、`publish-release.ps1`、`lunac-v2-installer.iss/.nsi`、`lunac-setup-wrapper.nsi` | 版本号单一真相源、Release 不依赖 debug 目录、卸载保留用户数据可选、去双层 LZMA、自动更新支持空格路径 |
| **Wave 3：核心交互延迟与内存瘦身** | `CMD-026` ~ `CMD-027` | `folder_picker.dart`、`search_page.dart`（`_UiMode` + 异步预览）、`music_panel.dart`（局部刷新 + `_MarqueeText` + Spotify）、`sandbox_panel.dart`、`settings_panel.dart`、`plugin_window.cpp`（2+1 引擎池 + 高 DPI）、`indexer/`（内存缓存 + 联接点 + 拼音预算 + 二进制索引） | 搜索/选文件 0ms 响应、高 DPI 插件窗尺寸准确、闲置内存与 CPU 显著下降、中文文件 100% 可搜 |
| **Wave 4：`core-agent` 可靠性与安全强化** | `CMD-028` ~ `CMD-029` | `core-agent/src/{main,tools,mcp_oauth,mcp,hooks,bash_safety,resource_hub_tools,log}.rs` + `process_tree.rs` + `http.rs` | 压缩滞回多轮可用、SSE 健壮、Windows 整树杀进程无僵尸、全部安全绕过与日志脱敏清零、`.ps1` BOM 完整 |
| **Wave 5：工程门禁与高风险测试补齐** | `CMD-030` | `scripts/verify-v2.ps1`、`.githooks/pre-commit`、`app-flutter/test/`、`forbidden.md` 合规清理 | 纳入 C++/`clippy`/`fmt`/全 crate 测试门禁，补齐 `chat_approval_cards` 与 `settings_panel` 等核心单测 |
| **Wave 6：巨型文件渐进模块化** | `CMD-031`+ | `pet.rs`（抽出 `host.html`）、`lib.rs`（`ffi/` 拆模块）、`core-agent/src/{main,tools}.rs`、`music_panel.dart`、`chat_panel.dart` | 核心文件单文件控制在 <1,500 行，Win32/Dart/Rust 公共工具单一实现 |
