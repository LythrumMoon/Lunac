// 通用文本匹配（英文包含 / 英文子序列 + 拼音全拼 / 首字母 / 模糊）。
//
// 口径的唯一实现是 Rust 的 `lunac_text_match`（与启动器的 `search_entries` 共用
// `indexer::pinyin`），Dart 只做调用与降级：
//   · 有桥接：一次 FFI 调用，拼音表 / 模糊规则永远不会两边漂移；
//   · 无桥接（单测 / 旧 DLL）：退化为「英文包含 + 英文子序列」，仍然不会误报。
//
// 用户 2026-11-22：所有插件与应用程序都要支持拼音 + 英文模糊搜索。
import 'dart:ffi';

import 'package:ffi/ffi.dart';

import 'native_bridge.dart';

typedef _MatchC = Int32 Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _MatchDart = int Function(Pointer<Utf8>, Pointer<Utf8>);

/// 命中的 FFI 函数指针（查一次缓存住：曲库筛选每次按键会调上千次）。
_MatchDart? _cachedMatch;
bool _symbolMissing = false;

/// [text] 是否命中 [query]（空查询 = 命中）。
bool textMatches(String text, String query) {
  final needle = query.trim();
  if (needle.isEmpty) {
    return true;
  }
  if (!_symbolMissing) {
    final library = openLunacNative().library;
    if (library != null) {
      try {
        _cachedMatch ??= library.lookupFunction<_MatchC, _MatchDart>(
          'lunac_text_match',
        );
      } catch (_) {
        _symbolMissing = true;
      }
      final match = _cachedMatch;
      if (match != null) {
        Pointer<Utf8>? textPtr;
        Pointer<Utf8>? queryPtr;
        try {
          textPtr = text.toNativeUtf8();
          queryPtr = needle.toNativeUtf8();
          return match(textPtr, queryPtr) == 1;
        } finally {
          if (textPtr != null) {
            malloc.free(textPtr);
          }
          if (queryPtr != null) {
            malloc.free(queryPtr);
          }
        }
      }
    }
  }
  return textMatchesFallback(text, needle);
}

/// 无桥接时的口径：只有「英文包含 / 英文子序列」（拼音必须有拼音表，不能瞎猜）。
bool textMatchesFallback(String text, String query) {
  final haystack = text.toLowerCase();
  final needle = query.trim().toLowerCase();
  if (needle.isEmpty || haystack.contains(needle)) {
    return true;
  }
  final fuzzy =
      needle.length >= 2 &&
      needle.runes.every(
        (run) =>
            (run >= 0x30 && run <= 0x39) || // 0-9
            (run >= 0x61 && run <= 0x7a), // a-z（已小写）
      );
  if (!fuzzy) {
    return false;
  }
  var index = 0;
  for (final run in haystack.runes) {
    if (index >= needle.length) {
      break;
    }
    if (run == needle.codeUnitAt(index)) {
      index++;
    }
  }
  return index == needle.length;
}
