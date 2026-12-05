// 后台 ComputerUse 会话的平台薄层（CMD-042）。
//
// 三个 FFI（`lunac_cu_list` / `lunac_cu_frame` / `lunac_cu_control`）都由宿主 Rust
// （`app-flutter/rust/src/computer_use.rs`）导出；本文件只做两件事：
//   ① 把 JSON 文本解析成 `ComputerUseSession`（**纯 Dart**，无桥也能单测）；
//   ② 把「暂停 / 接管 / 点击 / 输入」翻译成控制请求（同样纯 Dart 可测）。
//
// 桥不在（测试环境 / 还没构建 lunac_core.dll）时**一律优雅降级**：列表为空、
// 单帧为 null、控制返回 false —— 绝不抛异常把预览窗打挂。
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';

import 'native_bridge.dart';

typedef _VoidStringC = Pointer<Utf8> Function();
typedef _VoidStringDart = Pointer<Utf8> Function();
typedef _TextStringC = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _TextStringDart = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _TextTextStringC =
    Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _TextTextStringDart =
    Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _FreeC = Void Function(Pointer<Utf8>);
typedef _FreeDart = void Function(Pointer<Utf8>);

/// 一次后台浏览会话的**只读快照**。
///
/// 字段口径与 `core-agent/src/computer_use.rs` 的 `frame_manifest` 一一对应；
/// 清单里暂时没有的键（`frameSeq` / `paused` / `takeover` / `history`）一律给
/// 安全默认值 —— 宿主与 agent 是两套独立版本，读不到就当「没发生」。
class ComputerUseSession {
  const ComputerUseSession({
    required this.sessionId,
    this.url = '',
    this.title = '',
    this.width = 0,
    this.height = 0,
    this.framePath,
    this.frameSeq = 0,
    this.lastAction = '',
    this.cursorX,
    this.cursorY,
    this.status = 'running',
    this.paused = false,
    this.takeover = false,
    this.updatedAtMs = 0,
    this.history = const [],
  });

  final String sessionId;
  final String url;
  final String title;

  /// 视口尺寸（点击坐标的映射基准，来自清单的 `viewport`）。
  final int width;
  final int height;

  /// 当前帧 JPEG 的绝对路径；`null` = 这一帧不可用（边界检查没过 / 还没截过）。
  final String? framePath;

  /// 帧序号。清单暂时不写这个键 ⇒ 退化为 0，此时靠 [updatedAtMs] 判「有没有新帧」。
  final int frameSeq;
  final String lastAction;
  final double? cursorX;
  final double? cursorY;

  /// `running` / `closed`（agent 侧口径）。**暂停与接管是宿主的控制位**，不在这个字段里。
  final String status;
  final bool paused;
  final bool takeover;
  final int updatedAtMs;

  /// 最近动作的短文案（由 `lastAction` 展开，供状态栏直接显示）。
  final List<String> history;

  /// 状态栏那个中文 pill 的文案。**接管优先于暂停**：人已经在操作了，
  /// 显示「已暂停」会让人以为代理随时会抢回去。
  String get statusLabel {
    if (status == 'closed') {
      return '已关闭';
    }
    if (takeover) {
      return '人工接管中';
    }
    if (paused) {
      return '已暂停';
    }
    return '运行中';
  }

  /// 状态点的语义（`running` / `warning` / `danger` 之外的判据放在这里，
  /// 让画布只负责取色）。
  bool get isLive => status != 'closed';

  /// 坐标是否齐全（不齐就不画光标环 —— 画在左上角会导向错误结论）。
  bool get hasCursor => cursorX != null && cursorY != null;

  /// 有图且坐标齐全时，光标在**渲染后**的什么位置（由画布传入图片显示区尺寸）。
  double scaledCursorX(double drawWidth) =>
      width <= 0 ? 0 : (cursorX ?? 0) * drawWidth / width;

  double scaledCursorY(double drawHeight) =>
      height <= 0 ? 0 : (cursorY ?? 0) * drawHeight / height;

  /// 造一个「本地已生效」的副本：控制类动作在宿主写盘后立刻反映到界面上，
  /// 不必等下一次 350ms 的帧轮询把状态带回来（那会有一拍延迟，按钮看着像没反应）。
  ComputerUseSession copyWith({bool? paused, bool? takeover, String? status}) {
    return ComputerUseSession(
      sessionId: sessionId,
      url: url,
      title: title,
      width: width,
      height: height,
      framePath: framePath,
      frameSeq: frameSeq,
      lastAction: lastAction,
      cursorX: cursorX,
      cursorY: cursorY,
      status: status ?? this.status,
      paused: paused ?? this.paused,
      takeover: takeover ?? this.takeover,
      updatedAtMs: updatedAtMs,
      history: history,
    );
  }

  /// 从 `lunac_cu_frame` / `lunac_cu_list` 的载荷解析。任何畸形输入 ⇒ `null`。
  static ComputerUseSession? fromJson(Object? raw) {
    if (raw is! Map) {
      return null;
    }
    final id = raw['sessionId'];
    if (id is! String || id.isEmpty) {
      return null;
    }
    final viewport = raw['viewport'];
    return ComputerUseSession(
      sessionId: id,
      url: _text(raw['url']),
      title: _text(raw['title']),
      width: viewport is Map ? _int(viewport['width']) : 0,
      height: viewport is Map ? _int(viewport['height']) : 0,
      framePath: _text(raw['framePath']).isEmpty ? null : _text(raw['framePath']),
      frameSeq: _int(raw['frameSeq']),
      lastAction: _text(raw['lastAction']),
      cursorX: _double(raw['cursorX']),
      cursorY: _double(raw['cursorY']),
      status: _text(raw['status']).isEmpty ? 'running' : _text(raw['status']),
      paused: raw['paused'] == true,
      takeover: raw['takeover'] == true,
      updatedAtMs: _int(raw['updatedAtMs']),
      history: historyFrom(raw['history']),
    );
  }

  /// `history` 可能是字符串数组、也可能是对象数组（取 `action` / `text`）。
  static List<String> historyFrom(Object? raw) {
    if (raw is! List) {
      return const [];
    }
    final out = <String>[];
    for (final item in raw) {
      if (item is String && item.isNotEmpty) {
        out.add(item);
      } else if (item is Map) {
        final label = _text(item['action']).isNotEmpty
            ? _text(item['action'])
            : _text(item['text']);
        if (label.isNotEmpty) {
          out.add(label);
        }
      }
    }
    return out;
  }

  static String _text(Object? value) => value is String ? value : '';

  static int _int(Object? value) {
    if (value is int) {
      return value;
    }
    if (value is num) {
      return value.toInt();
    }
    return 0;
  }

  static double? _double(Object? value) {
    if (value is num) {
      return value.toDouble();
    }
    return null;
  }
}

// ── FFI 调用 ────────────────────────────────────────────────────

/// `lunac_cu_list()` 解析后的会话列表，按 `updatedAtMs` 倒序（宿主已排好）。
///
/// 桥不在 / 载荷坏掉 ⇒ **空列表**（预览窗每秒问一次，不该弹红字）。
List<ComputerUseSession> listComputerUseSessions() {
  final raw = _callTextOrNull('lunac_cu_list', null, null);
  if (raw == null) {
    return const [];
  }
  final decoded = _decodeMap(raw);
  final sessions = decoded?['sessions'];
  if (sessions is! List) {
    return const [];
  }
  final out = <ComputerUseSession>[];
  for (final item in sessions) {
    final parsed = ComputerUseSession.fromJson(item);
    if (parsed != null) {
      out.add(parsed);
    }
  }
  return out;
}

/// `lunac_cu_frame(session)`：某一刻的完整快照；取不到 ⇒ `null`。
ComputerUseSession? loadComputerUseFrame(String sessionId) {
  if (sessionId.isEmpty) {
    return null;
  }
  final raw = _callTextOrNull('lunac_cu_frame', sessionId, null);
  if (raw == null) {
    return null;
  }
  final decoded = _decodeMap(raw);
  if (decoded == null || decoded['ok'] != true) {
    return null;
  }
  return ComputerUseSession.fromJson(decoded);
}

/// 一帧 JPEG 的字节（画布**异步**读，绝不在 build 里做文件 IO）。
Future<List<int>?> readComputerUseFrameBytes(String path) async {
  if (path.isEmpty) {
    return null;
  }
  try {
    final file = File(path);
    if (!await file.exists()) {
      return null;
    }
    return await file.readAsBytes();
  } catch (_) {
    return null;
  }
}

/// 状态类控制：`pause` / `resume` / `takeover` / `release` / `close`。
bool sendComputerUseControl(String sessionId, Map<String, Object?> payload) {
  if (sessionId.isEmpty || payload.isEmpty) {
    return false;
  }
  final raw = _callTextOrNull(
    'lunac_cu_control',
    sessionId,
    jsonEncode(payload),
  );
  final decoded = raw == null ? null : _decodeMap(raw);
  return decoded != null && decoded['ok'] == true;
}

bool pauseComputerUse(String sessionId) =>
    sendComputerUseControl(sessionId, const {'action': 'pause'});

bool resumeComputerUse(String sessionId) =>
    sendComputerUseControl(sessionId, const {'action': 'resume'});

bool takeoverComputerUse(String sessionId) =>
    sendComputerUseControl(sessionId, const {'action': 'takeover'});

bool releaseComputerUse(String sessionId) =>
    sendComputerUseControl(sessionId, const {'action': 'release'});

bool closeComputerUse(String sessionId) =>
    sendComputerUseControl(sessionId, const {'action': 'close'});

/// 人工接管下的一次点击（视口坐标，不是控件坐标）。
bool sendComputerUseClick(
  String sessionId,
  num x,
  num y, {
  String button = 'left',
}) =>
    sendComputerUseControl(sessionId, {
      'action': 'click',
      'x': x,
      'y': y,
      'button': button,
    });

/// 人工接管下转发一段文本。
bool sendComputerUseType(String sessionId, String text) =>
    sendComputerUseControl(sessionId, {'action': 'type', 'text': text});

/// 人工接管下转发一个按键（`Enter` / `Backspace` / `Tab` …）。
bool sendComputerUseKey(String sessionId, String key) =>
    sendComputerUseControl(sessionId, {'action': 'key', 'key': key});

/// 人工接管下的滚轮（`dx` / `dy` 与浏览器口径一致：dy 正 = 向下滚）。
bool sendComputerUseScroll(
  String sessionId,
  num dx,
  num dy, {
  num? x,
  num? y,
}) =>
    sendComputerUseControl(sessionId, <String, Object?>{
      'action': 'scroll',
      'delta_x': dx,
      'delta_y': dy,
      'x': ?x,
      'y': ?y,
    });

// ── 内部桥接 ────────────────────────────────────────────────────

Map<String, dynamic>? _decodeMap(String text) {
  try {
    final decoded = jsonDecode(text);
    if (decoded is Map) {
      return Map<String, dynamic>.from(decoded);
    }
  } catch (_) {
    // 载荷不是 JSON（桥版本不匹配 / 空串）：当成「没有」。
  }
  return null;
}

/// 按入参个数分派三个 FFI 符号；桥不在 ⇒ `null`。
String? _callTextOrNull(String symbol, String? first, String? second) {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  Pointer<Utf8>? a;
  Pointer<Utf8>? b;
  Pointer<Utf8>? raw;
  try {
    if (first == null) {
      final call = library.lookupFunction<_VoidStringC, _VoidStringDart>(
        symbol,
      );
      raw = call();
    } else if (second == null) {
      final call = library.lookupFunction<_TextStringC, _TextStringDart>(
        symbol,
      );
      a = first.toNativeUtf8();
      raw = call(a);
    } else {
      final call = library.lookupFunction<_TextTextStringC, _TextTextStringDart>(
        symbol,
      );
      a = first.toNativeUtf8();
      b = second.toNativeUtf8();
      raw = call(a, b);
    }
    if (raw == nullptr) {
      return null;
    }
    return raw.toDartString();
  } catch (_) {
    return null;
  } finally {
    if (a != null) {
      malloc.free(a);
    }
    if (b != null) {
      malloc.free(b);
    }
    _free(library, raw);
  }
}

void _free(DynamicLibrary library, Pointer<Utf8>? pointer) {
  if (pointer == null || pointer == nullptr) {
    return;
  }
  try {
    library.lookupFunction<_FreeC, _FreeDart>('lunac_free_string')(pointer);
  } catch (_) {
    // 旧桥没有 `lunac_free_string`：宁可漏一次释放，也不抛给调用方。
  }
}
