// 宿主落盘日志的 Dart 薄层（对齐 v1 `temp\logs\lunac-*.log`）。
//
// 边界：**不在这里拼文件路径 / 不做轮转** —— 目录、文件名、保留天数、密钥打码全在
// Rust 侧（`app-flutter/rust/src/log.rs`）。Dart 只做两件事：
//   1. App 启动时把 Rust 的 logger 打开（`lunac_log_init`）；
//   2. 把 Dart 侧无人接收的异常（Flutter framework 错误 / isolate 未捕获错误）
//      转成一条 ERROR 落盘 —— release 是 GUI 子系统，没有控制台，不落盘就彻底丢了。
//
// 开关与级别由环境变量控制（与 Rust 同一口径）：`LUNAC_LOG=off` 关闭，
// `LUNAC_LOG_LEVEL=error|warn|info|debug`（缺省 info）。日志关着时本文件的调用全部是空操作。
import 'dart:ffi';

import 'package:ffi/ffi.dart';
import 'package:flutter/foundation.dart';

import 'native_bridge.dart';

/// 级别取值必须与 `rust/src/lib.rs` 的 `lunac_log_write` 分派一致。
const int _levelError = 1;
const int _levelWarn = 2;
const int _levelInfo = 3;
const int _levelDebug = 4;

typedef _InitC = Void Function();
typedef _InitDart = void Function();
typedef _WriteC = Void Function(Uint32, Pointer<Utf8>);
typedef _WriteDart = void Function(int, Pointer<Utf8>);
typedef _CrashC = Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _CrashDart = Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _FreeC = Void Function(Pointer<Utf8>);
typedef _FreeDart = void Function(Pointer<Utf8>);
typedef _ShutdownC = Void Function();
typedef _ShutdownDart = void Function();

/// 日志是否已经初始化过（桥接库缺失时也置 true，避免每次写都重试查符号）。
bool _initialized = false;
/// 桥接可用但函数查不到（旧 DLL）：后续调用直接放弃。
bool _unavailable = false;
/// 旧 DLL 没有 `lunac_crash_log`：只停掉闪退日志，正常日志继续写。
bool _crashUnavailable = false;

/// 打开 Rust 侧 logger（幂等）。桥接不可用时静默返回 —— 骨架窗口仍要能起来。
void initHostLog() {
  if (_initialized) {
    return;
  }
  _initialized = true;
  final library = openLunacNative().library;
  if (library == null) {
    _unavailable = true;
    return;
  }
  try {
    library.lookupFunction<_InitC, _InitDart>('lunac_log_init')();
  } catch (_) {
    // 旧桥没有这个符号：整体降级为「不落盘」，不抛给调用方。
    _unavailable = true;
  }
}

/// 写一条 INFO。
void hostLogInfo(String message) => _write(_levelInfo, message);

/// 写一条 WARN。
void hostLogWarn(String message) => _write(_levelWarn, message);

/// 写一条 ERROR。
void hostLogError(String message) => _write(_levelError, message);

/// 写一条 DEBUG（`LUNAC_LOG_LEVEL` 没到 debug 时 Rust 侧会丢弃）。
void hostLogDebug(String message) => _write(_levelDebug, message);

/// 写一条**闪退日志**（`temp\logs\crash-*.log`），同时留一行 ERROR 在正常日志里。
///
/// `kind` 用稳定短词：`dart-uncaught` / `dart-flutter` / `isolate`。返回崩溃文件路径
/// （空串 = 桥接不可用或写失败）。**绝不抛异常**：崩溃处理器自己崩掉就什么都没了。
String reportCrash(String kind, String detail) {
  _write(_levelError, '$kind: $detail');
  if (!_initialized) {
    initHostLog();
  }
  if (_unavailable || _crashUnavailable) {
    return '';
  }
  final library = openLunacNative().library;
  if (library == null) {
    return '';
  }
  Pointer<Utf8>? kindText;
  Pointer<Utf8>? detailText;
  var path = '';
  try {
    final crash = library.lookupFunction<_CrashC, _CrashDart>(
      'lunac_crash_log',
    );
    final free = library.lookupFunction<_FreeC, _FreeDart>(
      'lunac_free_string',
    );
    kindText = kind.toNativeUtf8();
    detailText = detail.toNativeUtf8();
    final raw = crash(kindText, detailText);
    if (raw != nullptr) {
      path = raw.toDartString();
      free(raw);
    }
  } catch (_) {
    // 旧 DLL 没有这些符号：已经写过正常日志，到此为止。
    _crashUnavailable = true;
  } finally {
    if (kindText != null) {
      malloc.free(kindText);
    }
    if (detailText != null) {
      malloc.free(detailText);
    }
  }
  return path;
}

/// 正常退出时调用：删掉会话标记，避免下次启动误报「上次闪退」。
void shutdownHostLog() {
  if (!_initialized || _unavailable) {
    return;
  }
  final library = openLunacNative().library;
  if (library == null) {
    return;
  }
  try {
    library.lookupFunction<_ShutdownC, _ShutdownDart>('lunac_log_shutdown')();
  } catch (_) {
    // 旧桥没有这个符号：忽略。
  }
}

/// 把 Flutter 错误附带的结构化信息（「The relevant error-causing widget was」等）
/// 拼进闪退日志。否则只有一个 `RenderFlex overflowed`，根本不知道是哪个页面。
String _flutterErrorInfo(FlutterErrorDetails details) {
  try {
    final collector = details.informationCollector;
    if (collector == null) {
      return '';
    }
    final buffer = StringBuffer();
    for (final node in collector()) {
      buffer.writeln(node.toString());
    }
    return buffer.toString();
  } catch (_) {
    return '';
  }
}

/// 接管 Dart 侧无人接收的异常。
///
/// 必须在 `WidgetsFlutterBinding.ensureInitialized()` **之后**调用：绑定初始化会重置
/// `FlutterError.onError`。两类错误都只在 debug 下额外 `debugPrint` 一份，release 只落盘。
void installDartLogHooks() {
  final previous = FlutterError.onError;
  FlutterError.onError = (details) {
    reportCrash(
      'dart-flutter',
      'flutter error: ${details.exceptionAsString()}'
      '${details.context == null ? '' : ' (${details.context})'}'
      '${details.library == null ? '' : ' lib=${details.library}'}'
      '${_flutterErrorInfo(details)}'
      '${details.stack == null ? '' : '\n${details.stack}'}',
    );
    if (kDebugMode) {
      debugPrint('[host-log] flutter error: ${details.exceptionAsString()}');
    }
    // 交回原处理器（debug 下仍会在控制台打红屏信息）。
    previous?.call(details);
  };
  PlatformDispatcher.instance.onError = (error, stack) {
    reportCrash('dart-uncaught', 'uncaught: $error\n$stack');
    if (kDebugMode) {
      debugPrint('[host-log] uncaught: $error');
    }
    // false = 没有完全消费：debug 下仍让 Flutter 自己报出来。
    return false;
  };
}

void _write(int level, String message) {
  if (!_initialized) {
    initHostLog();
  }
  if (_unavailable) {
    return;
  }
  final library = openLunacNative().library;
  if (library == null) {
    return;
  }
  Pointer<Utf8>? text;
  try {
    text = message.toNativeUtf8();
    library.lookupFunction<_WriteC, _WriteDart>('lunac_log_write')(level, text);
  } catch (_) {
    _unavailable = true;
  } finally {
    if (text != null) {
      malloc.free(text);
    }
  }
}
