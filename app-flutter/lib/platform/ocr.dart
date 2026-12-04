// 平台薄层：OCR（v1 `ocr` 插件的原生等价物）。
//
// 边界：引擎定位 / 子进程 / stdout JSON 解析都在 `rust/src/ocr.rs`；本文件只负责
// 几个 C ABI（`lunac_ocr_status` / `lunac_ocr_recognize` / `lunac_ocr_image`）与容错解析。
//
// 纪律：
//   · 坏 JSON / 形状不对 / 旧版库缺符号 → 明确状态或一句人话错误，**不抛异常**；
//   · 识别是阻塞子进程调用（首次加载模型要几秒），放进 `Isolate.run`，别冻住 UI 帧；
//   · 返回字符串由 Rust 分配，读完统一用 `lunac_free_string` 释放。
//   · 轨道（本地 WinRT / 云端 AI Vision）只通过 `lang` 参数表达（`"vision:zh"`），
//     老库没有 `lunac_ocr_recognize` 时自动退回一参的 `lunac_ocr_image`。
import 'dart:convert';
import 'dart:ffi';
import 'dart:isolate';

import 'package:ffi/ffi.dart';

import 'native_bridge.dart';

/// 引擎状态（`lunac_ocr_status` 的 JSON）。
class OcrStatus {
  const OcrStatus({
    required this.installed,
    required this.enginePath,
    required this.searchPaths,
    this.engine = '',
    this.cloudAvailable = false,
    this.modes = const [],
    this.error,
  });

  /// 本地引擎是否就绪（Windows 上 WinRT 是系统自带的，恒为 true）。
  final bool installed;

  /// 定位到的引擎目录；WinRT 时代恒为空串（保留键只为兼容老面板）。
  final String enginePath;

  /// 搜索过的路径（面板未安装时展示给用户，告诉他该往哪放）。
  final List<String> searchPaths;

  /// 当前本地引擎标识（`"winrt"`）；非 Windows / 旧版库为空串。
  final String engine;

  /// 云端轨道是否可用（`config/ai.json` 里配了 key；不真的发请求）。
  final bool cloudAvailable;

  /// Rust 支持的轨道（`"winrt"` / `"vision"`）；旧版库不报时为空表。
  final List<String> modes;

  /// 解析失败时的一句人话（正常时 null）。
  final String? error;

  /// 本地轨道能否用；旧版库不报 `modes` 时退化成 `installed`。
  bool get winrtReady => modes.contains('winrt') || (modes.isEmpty && installed);

  /// 云端轨道能否用；旧版库不报 `modes` 时只看有没有 key。
  bool get visionReady =>
      cloudAvailable && (modes.isEmpty || modes.contains('vision'));
}

/// 解析 Rust 返回的状态 JSON（纯函数，单测不加载 DLL）。
///
/// 坏 JSON / 缺字段都收敛成 `installed: false` + 一句原因，绝不抛异常。
OcrStatus parseOcrStatus(String raw) {
  Object? decoded;
  try {
    decoded = jsonDecode(raw);
  } catch (_) {
    return const OcrStatus(
      installed: false,
      enginePath: '',
      searchPaths: [],
      error: '引擎状态不是合法 JSON',
    );
  }
  if (decoded is! Map) {
    return const OcrStatus(
      installed: false,
      enginePath: '',
      searchPaths: [],
      error: '引擎状态格式不对',
    );
  }
  final installed = decoded['installed'];
  if (installed is! bool) {
    return const OcrStatus(
      installed: false,
      enginePath: '',
      searchPaths: [],
      error: '引擎状态缺少 installed 字段',
    );
  }
  final enginePath = decoded['enginePath'];
  final searchPaths = decoded['searchPaths'];
  final engine = decoded['engine'];
  final cloudAvailable = decoded['cloudAvailable'];
  final modes = decoded['modes'];
  return OcrStatus(
    installed: installed,
    enginePath: enginePath is String ? enginePath : '',
    searchPaths: [
      for (final path in (searchPaths is List ? searchPaths : const []))
        if (path is String && path.isNotEmpty) path,
    ],
    engine: engine is String ? engine.trim() : '',
    cloudAvailable: cloudAvailable is bool && cloudAvailable,
    modes: [
      for (final mode in (modes is List ? modes : const []))
        if (mode is String && mode.isNotEmpty) mode,
    ],
  );
}

/// 一张图的识别结果。
class OcrResult {
  const OcrResult({
    required this.text,
    required this.lines,
    this.engine = '',
    this.elapsedMs = 0,
  });

  /// 按行合并的全文（复制用）。
  final String text;

  /// 逐行文本（面板按行展示；空 = 图里没有文字）。
  final List<String> lines;

  /// 真正干活的引擎（`"winrt"` / `"vision"`）；旧版库不报时为空串。
  final String engine;

  /// Rust 侧测得的耗时（毫秒）；旧版库不报时为 0。
  final int elapsedMs;
}

/// 平台层返回：要么一份结果，要么一句可显示的错误。
class OcrReply {
  const OcrReply.ok(OcrResult this.result) : error = null;

  const OcrReply.fail(String this.error) : result = null;

  final OcrResult? result;
  final String? error;

  bool get isError => error != null;
}

/// 解析 Rust 返回的识别 JSON（纯函数，单测不加载 DLL）。
///
/// `error` 非空优先；坏 JSON / 形状不对都给明确错误。
OcrReply decodeOcrReply(String raw) {
  Object? decoded;
  try {
    decoded = jsonDecode(raw);
  } catch (_) {
    return const OcrReply.fail('识别结果不是合法 JSON');
  }
  if (decoded is! Map) {
    return const OcrReply.fail('识别结果格式不对');
  }
  final error = decoded['error'];
  if (error is String && error.trim().isNotEmpty) {
    return OcrReply.fail(error.trim());
  }
  final text = decoded['text'];
  final rawLines = decoded['lines'];
  if (text is! String && rawLines is! List) {
    return const OcrReply.fail('识别结果缺少必要字段');
  }
  final lines = <String>[
    for (final line in (rawLines is List ? rawLines : const []))
      if (line is String) line,
  ];
  final engine = decoded['engine'];
  final elapsed = decoded['elapsedMs'];
  return OcrReply.ok(
    OcrResult(
      text: text is String ? text : lines.join('\n'),
      lines: lines,
      engine: engine is String ? engine.trim() : '',
      elapsedMs: elapsed is num ? elapsed.toInt() : 0,
    ),
  );
}

typedef _StatusC = Pointer<Utf8> Function();
typedef _StatusDart = Pointer<Utf8> Function();
typedef _ImageC = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _ImageDart = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _RecognizeC = Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _RecognizeDart = Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _CaptureC = Pointer<Utf8> Function(Uint64);
typedef _CaptureDart = Pointer<Utf8> Function(int);
typedef _FreeC = Void Function(Pointer<Utf8>);
typedef _FreeDart = void Function(Pointer<Utf8>);

/// 读引擎状态；桥接不可用 / 旧版库缺符号时返回 null（面板显示「不可用」）。
OcrStatus? readOcrStatus() {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  Pointer<Utf8>? raw;
  try {
    final status = library.lookupFunction<_StatusC, _StatusDart>(
      'lunac_ocr_status',
    );
    raw = status();
    if (raw == nullptr) {
      return null;
    }
    return parseOcrStatus(raw.toDartString());
  } catch (_) {
    return null;
  } finally {
    final pointer = raw;
    if (pointer != null && pointer != nullptr) {
      try {
        library.lookupFunction<_FreeC, _FreeDart>('lunac_free_string')(pointer);
      } catch (_) {
        // 符号缺失时忽略。
      }
    }
  }
}

/// 「截屏识别」的返回：要么一张落盘的图片路径，要么一句可显示的错误。
class OcrCapture {
  const OcrCapture.ok(String this.path) : error = null;

  const OcrCapture.fail(String this.error) : path = null;

  final String? path;
  final String? error;

  bool get isError => error != null;
}

/// 解析截屏结果 JSON（纯函数，单测不加载 DLL）。
OcrCapture decodeOcrCapture(String raw) {
  Object? decoded;
  try {
    decoded = jsonDecode(raw);
  } catch (_) {
    return const OcrCapture.fail('截屏结果不是合法 JSON');
  }
  if (decoded is! Map) {
    return const OcrCapture.fail('截屏结果格式不对');
  }
  final path = decoded['path'];
  if (path is String && path.trim().isNotEmpty) {
    return OcrCapture.ok(path.trim());
  }
  final error = decoded['error'];
  return OcrCapture.fail(
    error is String && error.trim().isNotEmpty ? error.trim() : '没有截到图片',
  );
}

/// 「选择文件」：系统单选框（图片过滤）。取消 / 桥接缺失返回空串。
String pickOcrImage() {
  final library = openLunacNative().library;
  if (library == null) {
    return '';
  }
  Pointer<Utf8>? raw;
  try {
    final call = library.lookupFunction<_StatusC, _StatusDart>(
      'lunac_ocr_pick_image',
    );
    raw = call();
    if (raw == nullptr) {
      return '';
    }
    return raw.toDartString().trim();
  } catch (_) {
    return '';
  } finally {
    try {
      if (raw != null && raw != nullptr) {
        library.lookupFunction<_FreeC, _FreeDart>('lunac_free_string')(raw);
      }
    } catch (_) {
      // 符号缺失时忽略。
    }
  }
}

/// 「截屏识别」：拉起系统截图浮层，等剪贴板出现新图（阻塞，放进后台 isolate）。
Future<OcrCapture> captureScreenForOcr({
  Duration timeout = const Duration(seconds: 60),
}) async {
  try {
    final raw = await Isolate.run(
      () => _callCapture(timeout.inMilliseconds),
    );
    return decodeOcrCapture(raw);
  } catch (e) {
    return OcrCapture.fail('截屏失败：$e');
  }
}

String _callCapture(int timeoutMs) {
  final library = openLunacNative().library;
  if (library == null) {
    return jsonEncode({'path': '', 'error': 'OCR 不可用（rust 桥接未加载）'});
  }
  Pointer<Utf8>? raw;
  try {
    final call = library.lookupFunction<_CaptureC, _CaptureDart>(
      'lunac_ocr_capture_screen',
    );
    raw = call(timeoutMs);
    if (raw == nullptr) {
      return jsonEncode({'path': '', 'error': '截屏没有返回内容'});
    }
    return raw.toDartString();
  } catch (e) {
    return jsonEncode({'path': '', 'error': '截屏失败：$e'});
  } finally {
    try {
      if (raw != null && raw != nullptr) {
        library.lookupFunction<_FreeC, _FreeDart>('lunac_free_string')(raw);
      }
    } catch (_) {
      // 符号缺失时忽略。
    }
  }
}

/// 轨道 → 传给 Rust 的 `lang` 参数（纯函数，单测覆盖）。
///
/// Rust 侧用前缀选轨道：`"vision"` / `"vision:zh"` = 云端，`"zh"` / `"chs"` = 本地 WinRT。
String ocrLangArgument({required String mode, String lang = 'zh'}) {
  final code = lang.trim();
  if (mode.trim().toLowerCase() != 'vision') {
    return code.isEmpty ? 'zh' : code;
  }
  return code.isEmpty ? 'vision' : 'vision:$code';
}

/// 识别一张图片里的文字。识别是阻塞调用，放到独立 isolate 里跑。
///
/// [mode]：`'winrt'`（本地极速，默认）/ `'vision'`（高精度云端）。
/// [lang]：标准语言码（`'zh'` / `'en'` …）；云端轨道由本文件补 `vision:` 前缀。
Future<OcrReply> recognizeImage(
  String path, {
  String mode = 'winrt',
  String lang = 'zh',
}) async {
  final argument = ocrLangArgument(mode: mode, lang: lang);
  try {
    final raw = await Isolate.run(() => _callNative(path, argument));
    return decodeOcrReply(raw);
  } catch (e) {
    return OcrReply.fail('识别失败：$e');
  }
}

String _callNative(String path, String lang) {
  final library = openLunacNative().library;
  if (library == null) {
    return jsonEncode({'error': 'OCR 不可用（rust 桥接未加载）'});
  }
  Pointer<Utf8>? pathPtr;
  Pointer<Utf8>? langPtr;
  Pointer<Utf8>? raw;
  try {
    pathPtr = path.toNativeUtf8();
    // 优先两参的 `lunac_ocr_recognize`（能选轨道）；老库只有一参的 `lunac_ocr_image`。
    Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>)? recognize;
    try {
      recognize = library.lookupFunction<_RecognizeC, _RecognizeDart>(
        'lunac_ocr_recognize',
      );
    } catch (_) {
      recognize = null;
    }
    if (recognize != null) {
      final langPointer = lang.toNativeUtf8();
      langPtr = langPointer;
      raw = recognize(pathPtr, langPointer);
    } else {
      final call = library.lookupFunction<_ImageC, _ImageDart>(
        'lunac_ocr_image',
      );
      raw = call(pathPtr);
    }
    if (raw == nullptr) {
      return jsonEncode({'error': 'OCR 没有返回内容'});
    }
    return raw.toDartString();
  } catch (e) {
    return jsonEncode({'error': '识别失败：$e'});
  } finally {
    try {
      if (raw != null && raw != nullptr) {
        library.lookupFunction<_FreeC, _FreeDart>('lunac_free_string')(raw);
      }
    } catch (_) {
      // 符号缺失时忽略。
    }
    if (pathPtr != null) {
      malloc.free(pathPtr);
    }
    if (langPtr != null) {
      malloc.free(langPtr);
    }
  }
}
