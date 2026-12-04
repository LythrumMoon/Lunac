# 闪退日志（v2）

> 2026-11-22 起，Lunac v2 把「崩溃现场」单独落盘，不再只混在按日期滚动的
> `lunac-YYYY-MM-DD.log` 里。

## 文件在哪

默认目录：`<exe 根>\temp\logs\`（`LUNAC_LOG_DIR` 可改）。

| 文件 | 什么时候出现 | 内容 |
| --- | --- | --- |
| `crash-YYYYMMDD-HHMMSS.log` | 真的崩了（Dart 未捕获异常 / Rust panic / 原生异常 / 上次异常退出） | 抬头（UTC 时间、`kind`、pid、版本）+ 正文与 stack |
| `crash-YYYYMMDD-HHMMSS.dmp` | Windows 原生崩溃 | minidump（`MiniDumpWithDataSegs \| MiniDumpWithIndirectlyReferencedMemory`），WinDbg `!analyze -v` 可开 |
| `session.marker` | 每次启动写入、正常退出删除 | 上一次运行的 pid / 启动时间 / 版本；下次启动看到它还在 ⇒ 写一条 `unclean-exit` |

> `crash-*.log` 只在**有内容**时创建。正常启动不会生成空崩溃文件。

## `kind` 的含义

- `dart-uncaught`：`PlatformDispatcher.onError`（root isolate 的未捕获异常）。
- `dart-flutter`：`FlutterError.onError`（framework / widget 错误）。
- `panic`：Rust panic（带 backtrace）。
- `native`：Windows 未处理的结构化异常（带异常码、异常地址、minidump 路径）。
- `unclean-exit`：上次进程没走正常退出（闪退 / 强杀 / 断电）；正文里有上次会话信息。
- `start`：保留给启动锚点（当前正常启动只写普通日志，不制造空崩溃文件）。

## 怎么读

```powershell
Get-ChildItem "$env:ProgramFiles\Lunac\temp\logs" -Filter 'crash-*' |
  Sort-Object LastWriteTime -Descending | Select-Object -First 5
Get-Content (Get-ChildItem "$env:ProgramFiles\Lunac\temp\logs" -Filter 'crash-*.log' |
  Sort-Object LastWriteTime -Descending | Select-Object -First 1)
```

minidump：

```powershell
windbg -z .\crash-20261122-120000.dmp -c "!analyze -v; q"
```

## 运行时冒烟（关插件 / 小窗 / 调音持久化）

这些路径只能在真实原生窗口里验证。用**编译期开关**构建一个临时 debug 包（正式包
`kSmokeMode` 恒为 false，整段代码会被摇树掉）：

```powershell
flutter build windows --debug `
  --dart-define=LUNAC_SMOKE=true `
  --dart-define=LUNAC_SMOKE_MUSIC=C:/temp/silent.wav `
  --dart-define=LUNAC_SMOKE_MINI_SECONDS=5 `
  --dart-define=LUNAC_SMOKE_CLOSE_SECONDS=60
```

启动后自动：设 `preamp=-3.5` → 打开音乐插件 → 播放静音 WAV → 第 2 秒进小窗、
第 7 秒退出小窗。然后从外部给插件窗口发 `WM_CLOSE`（模拟 Alt+F4），检查：

- 日志出现 `[plugin-window] closeRequested id=music` → `teardown id=music quiesced=true`；
- `temp\logs\` 没有 `crash-*`，进程仍然存活；
- 窗口矩形 `1280×720 → 360×148 → 1280×720`（小窗模式是**真窗口**，不是面板浮层）；
- `[smoke] tuning-after-close ... preamp=-3.5`（关插件不重置调音）。

`LUNAC_SINGLE_SUFFIX` 让这个 debug 包与已安装的 Lunac 同时运行（实例名追加后缀）。

### 桌宠生命周期冒烟

```powershell
flutter build windows --debug `
  --dart-define=LUNAC_SMOKE=true `
  --dart-define=LUNAC_SMOKE_PET_IMAGE=D:/.../tray_icon.png `
  --dart-define=LUNAC_SMOKE_PET_QUIT_AFTER=28
```

外部脚本：显示 10 秒后杀掉所有命令行里带 `...\ModuleData\pet\webview2` 的
`msedgewebview2.exe`；6 秒后应看到一批**新 PID**，日志出现
`webview process failed; rebuilding` → `webview rebuilt`；自动退出后再查，进程数应为 0，
日志出现 `quit requested` → `window destroyed; webview closed`。

实测结果（2026-11-22）：`before kill=6 → after rebuild=6（全新 PID）→ after quit=0`，
宿主进程存活、无 `crash-*`。

### motion3 全链路冒烟（2026-11-23）

用真实 Live2D 模型跑「新建模板 → 列表 → 播放 → 删除」，验证控制台页签切换、
WebView 消息队列和动作文件写入/删除。页面里的 demo 只在 `LUNAC_PET_CONSOLE_DEMO`
存在时启用（正式包不受影响）：

```powershell
$env:LUNAC_PET_CONSOLE_DEMO = "1"
flutter build windows --debug `
  --dart-define=LUNAC_SMOKE=true `
  --dart-define=LUNAC_SMOKE_PET_MODEL=C:/.../haru/haru_greeter_t03.model3.json `
  --dart-define=LUNAC_SMOKE_PET_QUIT_AFTER=40
```

期望日志（顺序固定，`ok=true`）：

```text
[lunac-pet] motion-new lunac_xxx.motion3.json ok=true
[lunac-pet] motion-smoke step=created ok=true name=lunac_xxx.motion3.json
[lunac-pet] motion-play index=N
[lunac-pet] motion-smoke step=play ok=true
[lunac-pet] motion-delete lunac_xxx.motion3.json ok=true
[lunac-pet] motion-smoke step=delete ok=true
```

结束后模型目录里不应残留 `lunac_*.motion3.json`，`temp\logs\` 不应出现 `crash-*`。
实测（2026-11-23）：三步全部 `ok=true`，`crash=0`、`residual=0`。

## 实现落点

- Rust：`app-flutter/rust/src/crash.rs`（写文件 / panic hook / 原生异常 / session.marker）。
- FFI：`lunac_crash_log`、`lunac_log_shutdown`（`app-flutter/rust/src/lib.rs`）。
- Dart：`app-flutter/lib/platform/host_log.dart`（`reportCrash`、`shutdownHostLog`）。
- 正常退出：`app-flutter/lib/platform/app_window.dart` 的 `quitApp()` 调 `shutdownHostLog()`。

## 边界（如实记）

- minidump 只有 Windows；其它平台保留 Dart / panic 两条来源。
- 只写「进程内还能执行代码」的崩溃。栈被彻底破坏、或系统直接杀进程时，只能靠
  Windows 事件查看器 / WER 的系统级 dump —— 这种情况会留下 `unclean-exit` 记录。
- 不要在日志里放密钥：`log.rs` 的既有打码规则继续生效；崩溃正文只写异常与 stack。
