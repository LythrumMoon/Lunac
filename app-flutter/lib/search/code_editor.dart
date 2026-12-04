// 预览区里的 VS Code Dark+ 风格代码编辑器（CMD-066）。
//
// 两个东西：
//   · [CodeSyntaxController]：`TextEditingController` + 手写词法着色。**零外部包**，
//     并且保证 `text.length == span.toPlainText().length`（光标 / 选区偏移 1:1 对齐）。
//   · [LunacCodeEditor]：等宽编辑器 = 行号槽 + 横向 / 纵向滚动 + `Ctrl+S` 保存快捷键。
//
// 颜色一律取自 `LunacColors.code*`（`forbidden.md` §17：`lib/search/` 内零硬编码颜色）。
// 超大文件直接降级成纯色文本：仍然 100% 保留字符，只是不逐 token 上色，避免打字卡顿。
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../theme.dart';

/// 逐 token 上色后仍然保持可编辑的文件上限（字符）。
///
/// CMD-073：从 30 万降到 5 万。30 万字符的文件每敲一个键都要重建整段 span，
/// UI 线程会明显卡死；超过 5 万只保留纯色文本（字符一个不少，只是不逐 token 上色）。
const int kMaxHighlightChars = 50000;

/// 词法 token 类型（颜色在 build 时从 [LunacColors] 现取，主题切换即时生效）。
enum CodeTokenKind { keyword, string, comment, number, type, function, punctuation }

/// 一段连续的同色区间：`[start, end)`。
class CodeSegment {
  const CodeSegment(this.start, this.end, this.kind);

  final int start;
  final int end;
  final CodeTokenKind kind;
}

/// 按文件名推断语言标识（不认识就 `plain`）。
String codeLanguageForPath(String path) {
  final name = path.split(RegExp(r'[\\/]')).last.toLowerCase();
  bool has(List<String> suffixes) =>
      suffixes.any((suffix) => name.endsWith(suffix));
  if (has(const ['.dart'])) {
    return 'dart';
  }
  if (has(const ['.rs'])) {
    return 'rust';
  }
  if (has(const ['.ts', '.tsx', '.mts', '.cts'])) {
    return 'typescript';
  }
  if (has(const ['.js', '.jsx', '.mjs', '.cjs'])) {
    return 'javascript';
  }
  if (has(const ['.py', '.pyw', '.pyi'])) {
    return 'python';
  }
  if (has(const ['.json', '.jsonc', '.json5'])) {
    return 'json';
  }
  if (has(const ['.yaml', '.yml'])) {
    return 'yaml';
  }
  if (has(const ['.html', '.htm', '.xml', '.svg', '.xhtml'])) {
    return 'html';
  }
  if (has(const ['.css', '.scss', '.less'])) {
    return 'css';
  }
  if (has(const [
    '.c',
    '.h',
    '.cc',
    '.cpp',
    '.cxx',
    '.hpp',
    '.hh',
    '.hxx',
  ])) {
    return 'cpp';
  }
  if (has(const ['.sh', '.bash', '.zsh'])) {
    return 'shell';
  }
  if (has(const ['.ps1', '.psm1', '.psd1'])) {
    return 'powershell';
  }
  if (has(const ['.md', '.markdown', '.mdx'])) {
    return 'markdown';
  }
  if (has(const ['.toml'])) {
    return 'toml';
  }
  if (has(const ['.ini', '.cfg', '.conf', '.properties'])) {
    return 'ini';
  }
  return 'plain';
}

/// 一个语法高亮的文本控制器。
class CodeSyntaxController extends TextEditingController {
  CodeSyntaxController({super.text, String? filePath, String? language})
    : _filePath = filePath ?? '',
      // ignore: prefer_initializing_formals
      _language = language;

  String _filePath;
  String? _language;

  String _cachedText = '';
  String _cachedLanguage = '';
  List<CodeSegment> _cachedSegments = const [];

  /// 文件路径（用来推断语言；也可以在构造时直接给 [language]）。
  String get filePath => _filePath;

  set filePath(String value) {
    if (_filePath == value) {
      return;
    }
    _filePath = value;
    notifyListeners();
  }

  /// 显式指定的语言；null = 按 [filePath] 推断。
  String? get languageOverride => _language;

  set languageOverride(String? value) {
    if (_language == value) {
      return;
    }
    _language = value;
    notifyListeners();
  }

  /// 当前语言标识（`dart` / `rust` / `json` / `python` …）。
  String get language => _language ?? codeLanguageForPath(_filePath);

  /// 当前文本的着色区间（测试 / 调试用；不会包含纯文本间隙）。
  List<CodeSegment> get segments {
    if (_cachedText != text || _cachedLanguage != language) {
      _cachedText = text;
      _cachedLanguage = language;
      _cachedSegments = text.length > kMaxHighlightChars
          ? const []
          : highlightCode(text, language);
    }
    return _cachedSegments;
  }

  @override
  TextSpan buildTextSpan({
    required BuildContext context,
    TextStyle? style,
    required bool withComposing,
  }) {
    final source = text;
    if (source.isEmpty) {
      return TextSpan(style: style, text: '');
    }
    final runs = segments;
    if (runs.isEmpty) {
      // 超大文件 / 纯文本：整段一个 span，字符一个不少。
      return TextSpan(style: style, text: source);
    }
    final base = style ?? const TextStyle();
    final children = <InlineSpan>[];
    var cursor = 0;
    for (final run in runs) {
      if (run.start > cursor) {
        children.add(TextSpan(text: source.substring(cursor, run.start)));
      }
      children.add(
        TextSpan(
          text: source.substring(run.start, run.end),
          style: base.copyWith(color: _colorFor(run.kind)),
        ),
      );
      cursor = run.end;
    }
    if (cursor < source.length) {
      children.add(TextSpan(text: source.substring(cursor)));
    }
    return TextSpan(style: style, children: children);
  }

  static Color _colorFor(CodeTokenKind kind) => switch (kind) {
    CodeTokenKind.keyword => LunacColors.codeKeyword,
    CodeTokenKind.string => LunacColors.codeString,
    CodeTokenKind.comment => LunacColors.codeComment,
    CodeTokenKind.number => LunacColors.codeNumber,
    CodeTokenKind.type => LunacColors.codeType,
    CodeTokenKind.function => LunacColors.codeFunction,
    CodeTokenKind.punctuation => LunacColors.codePunctuation,
  };
}

/// 把源码切成着色区间；保证区间互不重叠、按起点升序，且都落在 `text` 内。
List<CodeSegment> highlightCode(String source, String language) {
  if (source.isEmpty) {
    return const [];
  }
  switch (language) {
    case 'markdown':
      return _markdown(source);
    case 'html':
      return _html(source);
    case 'css':
      return _css(source);
    case 'json':
      return _generic(
        source,
        const _SyntaxSpec(
          lineComments: false,
          blockComments: false,
          keywords: {'true', 'false', 'null'},
        ),
      );
    case 'yaml':
      return _generic(
        source,
        const _SyntaxSpec(
          hashComments: true,
          colonKeys: true,
          keywords: _yamlKeywords,
        ),
      );
    case 'toml':
    case 'ini':
      return _generic(
        source,
        const _SyntaxSpec(
          hashComments: true,
          colonKeys: true,
          keywords: _yamlKeywords,
        ),
      );
    default:
      return _generic(source, _specFor(language));
  }
}

// ── 词法 ────────────────────────────────────────────────────────────────

const Set<String> _baseKeywords = {
  'if',
  'else',
  'for',
  'while',
  'do',
  'switch',
  'case',
  'default',
  'break',
  'continue',
  'return',
  'try',
  'catch',
  'finally',
  'throw',
  'new',
  'delete',
  'in',
  'of',
  'is',
  'as',
  'with',
  'class',
  'struct',
  'enum',
  'interface',
  'extends',
  'implements',
  'import',
  'export',
  'from',
  'package',
  'using',
  'namespace',
  'public',
  'private',
  'protected',
  'static',
  'final',
  'const',
  'var',
  'let',
  'fn',
  'func',
  'function',
  'def',
  'lambda',
  'async',
  'await',
  'yield',
  'true',
  'false',
  'null',
  'nil',
  'None',
  'True',
  'False',
  'this',
  'self',
  'super',
  'impl',
  'trait',
  'where',
  'match',
  'loop',
  'mut',
  'pub',
  'use',
  'mod',
  'crate',
  'unsafe',
  'extern',
  'dyn',
  'move',
  'ref',
  'type',
  'override',
  'abstract',
  'virtual',
  'friend',
  'template',
  'typename',
  'operator',
  'sizeof',
  'assert',
  'goto',
  'register',
  'volatile',
  'mutable',
  'readonly',
  'declare',
  'get',
  'set',
  'required',
  'late',
  'when',
  'then',
  'fi',
  'done',
  'esac',
  'echo',
  'exit',
  'local',
  'global',
  'nonlocal',
  'pass',
  'raise',
  'del',
  'not',
  'and',
  'or',
  'elif',
  'except',
};

const Set<String> _baseTypes = {
  'int',
  'double',
  'float',
  'char',
  'bool',
  'boolean',
  'byte',
  'long',
  'short',
  'unsigned',
  'signed',
  'void',
  'string',
  'number',
  'any',
  'unknown',
  'never',
  'object',
  'usize',
  'isize',
  'u8',
  'u16',
  'u32',
  'u64',
  'u128',
  'i8',
  'i16',
  'i32',
  'i64',
  'i128',
  'f32',
  'f64',
  'str',
  'List',
  'Map',
  'Set',
  'Future',
  'Widget',
};

const Set<String> _yamlKeywords = {
  'true',
  'false',
  'null',
  'yes',
  'no',
  'on',
  'off',
  '~',
};

class _SyntaxSpec {
  const _SyntaxSpec({
    this.hashComments = false,
    this.lineComments = true,
    this.blockComments = true,
    this.colonKeys = false,
    this.keywords = _baseKeywords,
  });

  final bool hashComments;
  final bool lineComments;
  final bool blockComments;

  /// `key:` 形态（YAML / TOML / INI）把键名染成类型色。
  final bool colonKeys;
  final Set<String> keywords;
}

_SyntaxSpec _specFor(String language) {
  switch (language) {
    case 'dart':
      return _SyntaxSpec(
        keywords: {
          ..._baseKeywords,
          'part',
          'mixin',
          'typedef',
          'show',
          'hide',
          'extension',
          'on',
          'rethrow',
          'covariant',
        },
      );
    case 'rust':
      return _SyntaxSpec(
        keywords: {
          ..._baseKeywords,
          'Self',
          'Box',
          'Some',
          'Ok',
          'Err',
          'macro_rules',
        },
      );
    case 'python':
      return _SyntaxSpec(
        hashComments: true,
        keywords: {..._baseKeywords, 'source'},
      );
    case 'shell':
      return _SyntaxSpec(
        hashComments: true,
        keywords: {..._baseKeywords, 'source'},
      );
    case 'powershell':
      return _SyntaxSpec(
        hashComments: true,
        keywords: {
          ..._baseKeywords,
          'param',
          'begin',
          'process',
          'end',
          'filter',
          'foreach',
          'trap',
          'Write-Host',
          'Write-Output',
          'Get-ChildItem',
        },
      );
    case 'cpp':
      return _SyntaxSpec(
        keywords: {
          ..._baseKeywords,
          'include',
          'define',
          'ifdef',
          'ifndef',
          'endif',
          'pragma',
          'constexpr',
          'noexcept',
          'nullptr',
          'auto',
          'union',
          'inline',
        },
      );
    case 'typescript':
    case 'javascript':
      return _SyntaxSpec(
        keywords: {
          ..._baseKeywords,
          'keyof',
          'infer',
          'satisfies',
          'undefined',
        },
      );
    default:
      return _SyntaxSpec();
  }
}

List<CodeSegment> _generic(String source, _SyntaxSpec spec) {
  final n = source.length;
  final out = <CodeSegment>[];
  var i = 0;
  while (i < n) {
    final c = source.codeUnitAt(i);
    if (c == 0x20 || c == 0x09 || c == 0x0A || c == 0x0D) {
      i++;
      continue;
    }
    if (spec.blockComments &&
        c == 0x2F &&
        i + 1 < n &&
        source.codeUnitAt(i + 1) == 0x2A) {
      final close = source.indexOf('*/', i + 2);
      final end = close < 0 ? n : close + 2;
      out.add(CodeSegment(i, end, CodeTokenKind.comment));
      i = end;
      continue;
    }
    if (!spec.hashComments &&
        spec.lineComments &&
        c == 0x2F &&
        i + 1 < n &&
        source.codeUnitAt(i + 1) == 0x2F) {
      var end = source.indexOf('\n', i);
      if (end < 0) {
        end = n;
      }
      out.add(CodeSegment(i, end, CodeTokenKind.comment));
      i = end;
      continue;
    }
    if (spec.hashComments && c == 0x23) {
      var end = source.indexOf('\n', i);
      if (end < 0) {
        end = n;
      }
      out.add(CodeSegment(i, end, CodeTokenKind.comment));
      i = end;
      continue;
    }
    final stringEnd = _scanString(source, i);
    if (stringEnd > i) {
      out.add(CodeSegment(i, stringEnd, CodeTokenKind.string));
      i = stringEnd;
      continue;
    }
    if (_isDigit(c) ||
        (c == 0x2E && i + 1 < n && _isDigit(source.codeUnitAt(i + 1)))) {
      var end = i + 1;
      while (end < n) {
        final ch = source.codeUnitAt(end);
        if (_isDigit(ch) || _isIdentPart(ch) || ch == 0x2E) {
          end++;
          continue;
        }
        break;
      }
      out.add(CodeSegment(i, end, CodeTokenKind.number));
      i = end;
      continue;
    }
    if (_isIdentStart(c)) {
      var end = i + 1;
      while (end < n && _isIdentPart(source.codeUnitAt(end))) {
        end++;
      }
      final word = source.substring(i, end);
      if (spec.keywords.contains(word)) {
        out.add(CodeSegment(i, end, CodeTokenKind.keyword));
      } else if (spec.colonKeys && _colonFollows(source, end)) {
        out.add(CodeSegment(i, end, CodeTokenKind.type));
      } else if (_baseTypes.contains(word) || _looksLikeType(word)) {
        out.add(CodeSegment(i, end, CodeTokenKind.type));
      } else if (_callFollows(source, end)) {
        out.add(CodeSegment(i, end, CodeTokenKind.function));
      }
      i = end;
      continue;
    }
    if (_punctuation.contains(c)) {
      out.add(CodeSegment(i, i + 1, CodeTokenKind.punctuation));
    }
    i++;
  }
  return out;
}

const Set<int> _punctuation = {
  0x7B, // {
  0x7D, // }
  0x28, // (
  0x29, // )
  0x5B, // [
  0x5D, // ]
  0x3B, // ;
  0x2C, // ,
};

bool _colonFollows(String source, int from) {
  var i = from;
  while (i < source.length) {
    final c = source.codeUnitAt(i);
    if (c == 0x20 || c == 0x09) {
      i++;
      continue;
    }
    return c == 0x3A;
  }
  return false;
}

bool _callFollows(String source, int from) {
  var i = from;
  while (i < source.length) {
    final c = source.codeUnitAt(i);
    if (c == 0x20 || c == 0x09) {
      i++;
      continue;
    }
    return c == 0x28;
  }
  return false;
}

bool _looksLikeType(String word) {
  if (word.length < 2) {
    return false;
  }
  final first = word.codeUnitAt(0);
  return first >= 0x41 && first <= 0x5A;
}

bool _isDigit(int c) => c >= 0x30 && c <= 0x39;

bool _isIdentStart(int c) =>
    (c >= 0x41 && c <= 0x5A) ||
    (c >= 0x61 && c <= 0x7A) ||
    c == 0x5F ||
    c == 0x24 ||
    c > 0x7F;

bool _isIdentPart(int c) => _isIdentStart(c) || _isDigit(c);

/// 从 [start] 开始若是一个字符串字面量，返回其结束位置（不含），否则原样返回。
int _scanString(String source, int start) {
  final quote = source.codeUnitAt(start);
  if (quote != 0x22 && quote != 0x27 && quote != 0x60) {
    return start;
  }
  final n = source.length;
  // Rust 生命周期 `'a`：不是字符字面量，别把整段染成字符串。
  if (quote == 0x27 &&
      start + 2 < n &&
      _isIdentStart(source.codeUnitAt(start + 1)) &&
      source.codeUnitAt(start + 2) != 0x27) {
    return start;
  }
  // Dart / Python 的三引号。
  if (start + 2 < n &&
      source.codeUnitAt(start + 1) == quote &&
      source.codeUnitAt(start + 2) == quote) {
    final marker = String.fromCharCode(quote) * 3;
    final close = source.indexOf(marker, start + 3);
    return close < 0 ? n : close + 3;
  }
  var i = start + 1;
  while (i < n) {
    final c = source.codeUnitAt(i);
    if (c == 0x5C) {
      i += 2;
      continue;
    }
    if (c == quote) {
      return i + 1;
    }
    i++;
  }
  return n;
}

// ── Markdown / HTML / CSS ───────────────────────────────────────────────

List<CodeSegment> _markdown(String source) {
  final out = <CodeSegment>[];
  var i = 0;
  var inFence = false;
  while (i < source.length) {
    var end = source.indexOf('\n', i);
    if (end < 0) {
      end = source.length;
    }
    final line = source.substring(i, end);
    final trimmed = line.trimLeft();
    final offset = i + (line.length - trimmed.length);
    if (trimmed.startsWith('```') || trimmed.startsWith('~~~')) {
      out.add(CodeSegment(i, end, CodeTokenKind.comment));
      inFence = !inFence;
    } else if (inFence) {
      if (trimmed.isNotEmpty) {
        out.add(CodeSegment(offset, end, CodeTokenKind.string));
      }
    } else if (trimmed.startsWith('#')) {
      out.add(CodeSegment(offset, end, CodeTokenKind.keyword));
    } else if (trimmed.startsWith('>')) {
      out.add(CodeSegment(offset, end, CodeTokenKind.comment));
    } else if (trimmed.startsWith('- ') || trimmed.startsWith('* ')) {
      out.add(CodeSegment(offset, offset + 1, CodeTokenKind.punctuation));
      _inlineMarkdown(source, offset + 1, end, out);
    } else {
      _inlineMarkdown(source, i, end, out);
    }
    i = end + 1;
  }
  return out;
}

void _inlineMarkdown(
  String source,
  int start,
  int end,
  List<CodeSegment> out,
) {
  var i = start;
  while (i < end) {
    final c = source.codeUnitAt(i);
    if (c == 0x60) {
      final close = source.indexOf('`', i + 1);
      if (close > i && close < end) {
        out.add(CodeSegment(i, close + 1, CodeTokenKind.string));
        i = close + 1;
        continue;
      }
    }
    if (c == 0x2A && i + 1 < end && source.codeUnitAt(i + 1) == 0x2A) {
      final close = source.indexOf('**', i + 2);
      if (close > i && close < end) {
        out.add(CodeSegment(i, close + 2, CodeTokenKind.type));
        i = close + 2;
        continue;
      }
    }
    if (c == 0x5B) {
      final labelEnd = source.indexOf(']', i + 1);
      if (labelEnd > i && labelEnd < end) {
        final target =
            labelEnd + 1 < end && source.codeUnitAt(labelEnd + 1) == 0x28
            ? source.indexOf(')', labelEnd + 2)
            : -1;
        if (target > labelEnd && target < end) {
          out.add(CodeSegment(i, target + 1, CodeTokenKind.string));
          i = target + 1;
          continue;
        }
      }
    }
    i++;
  }
}

List<CodeSegment> _html(String source) {
  final n = source.length;
  final out = <CodeSegment>[];
  var i = 0;
  while (i < n) {
    if (i + 3 < n && source.startsWith('<!--', i)) {
      final close = source.indexOf('-->', i + 4);
      final end = close < 0 ? n : close + 3;
      out.add(CodeSegment(i, end, CodeTokenKind.comment));
      i = end;
      continue;
    }
    if (source.codeUnitAt(i) != 0x3C) {
      i++;
      continue;
    }
    var j = i + 1;
    if (j < n &&
        (source.codeUnitAt(j) == 0x2F || source.codeUnitAt(j) == 0x21)) {
      j++;
    }
    final tagStart = j;
    while (j < n && _isIdentPart(source.codeUnitAt(j))) {
      j++;
    }
    if (j > tagStart) {
      out.add(CodeSegment(tagStart, j, CodeTokenKind.keyword));
    }
    while (j < n) {
      final c = source.codeUnitAt(j);
      if (c == 0x3E) {
        j++;
        break;
      }
      if (c == 0x22 || c == 0x27) {
        final end = _scanString(source, j);
        out.add(CodeSegment(j, end, CodeTokenKind.string));
        j = end;
        continue;
      }
      if (_isIdentStart(c)) {
        var end = j + 1;
        while (end < n && _isIdentPart(source.codeUnitAt(end))) {
          end++;
        }
        out.add(CodeSegment(j, end, CodeTokenKind.type));
        j = end;
        continue;
      }
      j++;
    }
    i = j;
  }
  return out;
}

List<CodeSegment> _css(String source) {
  final n = source.length;
  final out = <CodeSegment>[];
  var i = 0;
  while (i < n) {
    final c = source.codeUnitAt(i);
    if (c == 0x2F && i + 1 < n && source.codeUnitAt(i + 1) == 0x2A) {
      final close = source.indexOf('*/', i + 2);
      final end = close < 0 ? n : close + 2;
      out.add(CodeSegment(i, end, CodeTokenKind.comment));
      i = end;
      continue;
    }
    final stringEnd = _scanString(source, i);
    if (stringEnd > i) {
      out.add(CodeSegment(i, stringEnd, CodeTokenKind.string));
      i = stringEnd;
      continue;
    }
    if (_isDigit(c)) {
      var end = i + 1;
      while (end < n) {
        final ch = source.codeUnitAt(end);
        if (_isDigit(ch) || _isIdentPart(ch) || ch == 0x2E) {
          end++;
          continue;
        }
        break;
      }
      out.add(CodeSegment(i, end, CodeTokenKind.number));
      i = end;
      continue;
    }
    if (_isIdentStart(c)) {
      var end = i + 1;
      while (end < n && _isIdentPart(source.codeUnitAt(end))) {
        end++;
      }
      var look = end;
      while (look < n) {
        final ch = source.codeUnitAt(look);
        if (ch == 0x20 || ch == 0x09) {
          look++;
          continue;
        }
        break;
      }
      final next = look < n ? source.codeUnitAt(look) : 0;
      final kind = next == 0x3A
          ? CodeTokenKind.function
          : (next == 0x7B || next == 0x2C || i == 0)
          ? CodeTokenKind.type
          : null;
      if (kind != null) {
        out.add(CodeSegment(i, end, kind));
      }
      i = end;
      continue;
    }
    if (_punctuation.contains(c) || c == 0x3A) {
      out.add(CodeSegment(i, i + 1, CodeTokenKind.punctuation));
    }
    i++;
  }
  return out;
}

// ── 编辑器组件 ──────────────────────────────────────────────────────────

/// 预览区的等宽语法高亮编辑器。
class LunacCodeEditor extends StatefulWidget {
  const LunacCodeEditor({
    super.key,
    required this.controller,
    this.filePath = '',
    this.readOnly = false,
    this.onSave,
    this.focusNode,
    this.lineNumbers = true,
  });

  final CodeSyntaxController controller;
  final String filePath;

  /// `true` = 只读（截断的大文件走这条兜底）。
  final bool readOnly;

  /// `Ctrl+S`（以及外部「保存」按钮）落到这里。
  final VoidCallback? onSave;
  final FocusNode? focusNode;
  final bool lineNumbers;

  @override
  State<LunacCodeEditor> createState() => LunacCodeEditorState();
}

class LunacCodeEditorState extends State<LunacCodeEditor> {
  final ScrollController _vertical = ScrollController();
  final ScrollController _gutter = ScrollController();
  final FocusNode _findFocus = FocusNode();
  final TextEditingController _findText = TextEditingController();
  final TextEditingController _replaceText = TextEditingController();
  FocusNode? _ownedFocus;

  FocusNode get _focus => widget.focusNode ?? (_ownedFocus ??= FocusNode());

  int _measuredLength = -1;
  double _measuredWidth = 0;

  bool _findOpen = false;
  bool _replaceOpen = false;
  List<int> _matches = const [];
  int _matchIndex = 0;

  @override
  void initState() {
    super.initState();
    widget.controller.addListener(_onTextChanged);
    _vertical.addListener(_syncGutter);
    _findText.addListener(_refreshMatches);
  }

  @override
  void didUpdateWidget(LunacCodeEditor oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      oldWidget.controller.removeListener(_onTextChanged);
      widget.controller.addListener(_onTextChanged);
    }
  }

  @override
  void dispose() {
    widget.controller.removeListener(_onTextChanged);
    _vertical.removeListener(_syncGutter);
    _vertical.dispose();
    _gutter.dispose();
    _findText.dispose();
    _replaceText.dispose();
    _findFocus.dispose();
    _ownedFocus?.dispose();
    super.dispose();
  }

  void _onTextChanged() {
    // 文本变化后宽度估算失效；行号数量由 build 现算。
    if (_findOpen && _findText.text.isNotEmpty) {
      _refreshMatches();
    }
    setState(() {});
  }

  void _syncGutter() {
    if (!_gutter.hasClients || !_vertical.hasClients) {
      return;
    }
    final target = _vertical.offset
        .clamp(0.0, math.max(0.0, _gutter.position.maxScrollExtent))
        .toDouble();
    if ((_gutter.offset - target).abs() > 0.5) {
      _gutter.jumpTo(target);
    }
  }

  /// 打开查找（[replace] = true 时同时打开替换行）。菜单 / `Ctrl+F` / `Ctrl+H` 共用。
  void openFind({bool replace = false}) {
    setState(() {
      _findOpen = true;
      _replaceOpen = replace || _replaceOpen;
    });
    _refreshMatches();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _findFocus.requestFocus();
      }
    });
  }

  void closeFind() {
    if (!_findOpen) {
      return;
    }
    setState(() {
      _findOpen = false;
      _replaceOpen = false;
      _matches = const [];
      _matchIndex = 0;
    });
  }

  void _refreshMatches() {
    final query = _findText.text;
    final source = widget.controller.text;
    final matches = <int>[];
    if (query.isNotEmpty) {
      final lower = source.toLowerCase();
      final needle = query.toLowerCase();
      var at = lower.indexOf(needle);
      while (at >= 0) {
        matches.add(at);
        at = lower.indexOf(needle, at + needle.length);
      }
    }
    final index = matches.isEmpty
        ? 0
        : _matchIndex.clamp(0, matches.length - 1).toInt();
    if (!mounted) {
      _matches = matches;
      _matchIndex = index;
      return;
    }
    setState(() {
      _matches = matches;
      _matchIndex = index;
    });
    if (matches.isNotEmpty) {
      _selectMatch(index);
    }
  }

  void _selectMatch(int index) {
    if (index < 0 || index >= _matches.length) {
      return;
    }
    final start = _matches[index];
    final end = start + _findText.text.length;
    widget.controller.selection = TextSelection(
      baseOffset: start,
      extentOffset: end,
    );
  }

  void _goMatch(int delta) {
    if (_matches.isEmpty) {
      return;
    }
    final next = (_matchIndex + delta) % _matches.length;
    setState(() => _matchIndex = next < 0 ? next + _matches.length : next);
    _selectMatch(_matchIndex);
  }

  void _replaceCurrent() {
    if (widget.readOnly ||
        _matches.isEmpty ||
        _findText.text.isEmpty ||
        _matchIndex < 0 ||
        _matchIndex >= _matches.length) {
      return;
    }
    final start = _matches[_matchIndex];
    final end = start + _findText.text.length;
    final source = widget.controller.text;
    final replacement = _replaceText.text;
    final next = '${source.substring(0, start)}$replacement'
        '${source.substring(end)}';
    widget.controller.value = TextEditingValue(
      text: next,
      selection: TextSelection.collapsed(offset: start + replacement.length),
    );
    _refreshMatches();
  }

  void _replaceAll() {
    if (widget.readOnly || _matches.isEmpty || _findText.text.isEmpty) {
      return;
    }
    final source = widget.controller.text;
    final replacement = _replaceText.text;
    final pattern = RegExp(
      RegExp.escape(_findText.text),
      caseSensitive: false,
    );
    final next = source.replaceAllMapped(pattern, (_) => replacement);
    widget.controller.value = TextEditingValue(
      text: next,
      selection: const TextSelection.collapsed(offset: 0),
    );
    _refreshMatches();
  }

  double _estimateWidth(String text, TextStyle style) {
    if (_measuredLength == text.length) {
      return _measuredWidth;
    }
    var longest = 0;
    var current = 0;
    for (var i = 0; i < text.length; i++) {
      final c = text.codeUnitAt(i);
      if (c == 0x0A) {
        if (current > longest) {
          longest = current;
        }
        current = 0;
      } else if (c == 0x09) {
        current += 4;
      } else {
        current++;
      }
    }
    if (current > longest) {
      longest = current;
    }
    final charWidth = (style.fontSize ?? 12) * 0.62;
    _measuredLength = text.length;
    _measuredWidth = longest * charWidth + 48;
    return _measuredWidth;
  }

  Widget _buildFindBar() {
    final count = _matches.isEmpty
        ? '0 / 0'
        : '${_matchIndex + 1} / ${_matches.length}';
    final fieldStyle = TextStyle(color: LunacColors.text, fontSize: 11.5);
    final hintStyle = TextStyle(
      color: LunacColors.textMuted,
      fontSize: 11.5,
    );
    return Material(
      key: const ValueKey('editor-find-bar'),
      color: LunacColors.surfaceHover,
      elevation: 6,
      borderRadius: BorderRadius.circular(6),
      child: Container(
        padding: const EdgeInsets.fromLTRB(8, 4, 4, 4),
        decoration: BoxDecoration(
          border: Border.all(color: LunacColors.divider),
          borderRadius: BorderRadius.circular(6),
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                SizedBox(
                  width: 168,
                  child: TextField(
                    key: const ValueKey('editor-find-field'),
                    controller: _findText,
                    focusNode: _findFocus,
                    style: fieldStyle,
                    cursorColor: LunacColors.accent,
                    decoration: InputDecoration(
                      isDense: true,
                      border: InputBorder.none,
                      hintText: '查找',
                      hintStyle: hintStyle,
                      contentPadding: EdgeInsets.zero,
                    ),
                    onSubmitted: (_) => _goMatch(1),
                  ),
                ),
                const SizedBox(width: 6),
                Text(
                  count,
                  key: const ValueKey('editor-find-count'),
                  style: TextStyle(
                    color: LunacColors.textMuted,
                    fontSize: 10.5,
                  ),
                ),
                const SizedBox(width: 4),
                _findIcon(
                  'editor-find-prev',
                  Icons.keyboard_arrow_up,
                  '上一处',
                  _matches.isEmpty ? null : () => _goMatch(-1),
                ),
                _findIcon(
                  'editor-find-next',
                  Icons.keyboard_arrow_down,
                  '下一处',
                  _matches.isEmpty ? null : () => _goMatch(1),
                ),
                _findIcon(
                  'editor-find-replace-toggle',
                  _replaceOpen ? Icons.swap_horiz : Icons.find_replace,
                  _replaceOpen ? '隐藏替换' : '替换',
                  () => setState(() => _replaceOpen = !_replaceOpen),
                ),
                _findIcon(
                  'editor-find-close',
                  Icons.close,
                  '关闭',
                  closeFind,
                ),
              ],
            ),
            if (_replaceOpen) ...[
              const SizedBox(height: 3),
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  SizedBox(
                    width: 168,
                    child: TextField(
                      key: const ValueKey('editor-replace-field'),
                      controller: _replaceText,
                      style: fieldStyle,
                      cursorColor: LunacColors.accent,
                      decoration: InputDecoration(
                        isDense: true,
                        border: InputBorder.none,
                        hintText: '替换为',
                        hintStyle: hintStyle,
                        contentPadding: EdgeInsets.zero,
                      ),
                      onSubmitted: (_) => _replaceCurrent(),
                    ),
                  ),
                  const SizedBox(width: 6),
                  _findTextButton(
                    'editor-replace-one',
                    '替换',
                    _matches.isEmpty ? null : _replaceCurrent,
                  ),
                  const SizedBox(width: 4),
                  _findTextButton(
                    'editor-replace-all',
                    '全部替换',
                    _matches.isEmpty ? null : _replaceAll,
                  ),
                ],
              ),
            ],
          ],
        ),
      ),
    );
  }

  Widget _findIcon(
    String id,
    IconData icon,
    String tooltip,
    VoidCallback? onPressed,
  ) {
    return IconButton(
      key: ValueKey(id),
      tooltip: tooltip,
      icon: Icon(icon, size: 15),
      color: LunacColors.textDim,
      visualDensity: VisualDensity.compact,
      padding: EdgeInsets.zero,
      constraints: const BoxConstraints(minWidth: 24, minHeight: 24),
      onPressed: onPressed,
    );
  }

  Widget _findTextButton(String id, String label, VoidCallback? onPressed) {
    return TextButton(
      key: ValueKey(id),
      onPressed: onPressed,
      style: TextButton.styleFrom(
        foregroundColor: onPressed == null
            ? LunacColors.textMuted
            : LunacColors.accent,
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
        minimumSize: Size.zero,
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
      ),
      child: Text(label, style: const TextStyle(fontSize: 11)),
    );
  }

  @override
  Widget build(BuildContext context) {
    final style = TextStyle(
      color: LunacColors.textDim,
      fontSize: 12,
      height: 1.5,
      fontFamily: 'Consolas',
      fontFamilyFallback: const ['Courier New', 'monospace'],
    );
    final text = widget.controller.text;
    final lineCount = '\n'.allMatches(text).length + 1;
    final gutterWidth = math.max(
      28.0,
      (lineCount.toString().length * 7 + 16).toDouble(),
    );

    final body = LayoutBuilder(
      builder: (context, constraints) {
        final available = constraints.maxWidth.isFinite
            ? constraints.maxWidth
            : 600.0;
        final width = math.max(
          available - (widget.lineNumbers ? gutterWidth : 0) - 1,
          _estimateWidth(text, style),
        );
        return Row(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (widget.lineNumbers)
              SizedBox(
                width: gutterWidth,
                child: ClipRect(
                  child: SingleChildScrollView(
                    controller: _gutter,
                    physics: const NeverScrollableScrollPhysics(),
                    child: Padding(
                      padding: const EdgeInsets.fromLTRB(0, 8, 8, 8),
                      child: Text(
                        [for (var line = 1; line <= lineCount; line++) '$line']
                            .join('\n'),
                        textAlign: TextAlign.right,
                        style: style.copyWith(
                          color: LunacColors.textMuted,
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            Container(width: 1, color: LunacColors.border),
            Expanded(
              child: SingleChildScrollView(
                scrollDirection: Axis.horizontal,
                child: SizedBox(
                  width: width,
                  height: constraints.maxHeight,
                  child: TextField(
                    controller: widget.controller,
                    focusNode: _focus,
                    readOnly: widget.readOnly,
                    expands: true,
                    maxLines: null,
                    minLines: null,
                    scrollController: _vertical,
                    style: style,
                    cursorColor: LunacColors.accent,
                    keyboardType: TextInputType.multiline,
                    textAlignVertical: TextAlignVertical.top,
                    decoration: const InputDecoration(
                      isDense: true,
                      border: InputBorder.none,
                      contentPadding: EdgeInsets.fromLTRB(10, 8, 10, 8),
                    ),
                  ),
                ),
              ),
            ),
          ],
        );
      },
    );

    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.keyS, control: true): () {
          widget.onSave?.call();
        },
        const SingleActivator(LogicalKeyboardKey.keyF, control: true): () {
          openFind();
        },
        const SingleActivator(LogicalKeyboardKey.keyH, control: true): () {
          openFind(replace: true);
        },
        const SingleActivator(LogicalKeyboardKey.escape): closeFind,
      },
      child: Focus(
        autofocus: false,
        child: Stack(
          children: [
            Positioned.fill(child: body),
            if (_findOpen)
              Positioned(top: 6, right: 10, child: _buildFindBar()),
          ],
        ),
      ),
    );
  }
}
