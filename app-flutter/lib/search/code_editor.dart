// 预览区里的 VS Code Dark+ 风格代码编辑器（CMD-066）。
//
// 两个东西：
//   · [CodeSyntaxController]：`TextEditingController` + 手写词法着色。**零外部包**，
//     并且保证 `text.length == span.toPlainText().length`（光标 / 选区偏移 1:1 对齐）。
//   · [LunacCodeEditor]：等宽编辑器 = 行号槽 + 横向 / 纵向滚动 + `Ctrl+S` 保存快捷键。
//
// 颜色一律取自 `LunacColors.code*`（`forbidden.md` §17：`lib/search/` 内零硬编码颜色）。
// CMD-122：超过 [kMaxHighlightChars] 的大文件不再降级成纯灰文本，而是切到
// 「按行虚拟化的只读高亮视图」（[ListView.builder] 只给可见行建 span，单帧 < 1ms），
// 需要编辑时点右上角小药丸切回原始 `TextField`。小文件仍然走 `TextField` 路径。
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
  // CMD-122：VS Code 常见语言的干净后缀映射。
  if (has(const ['.go'])) {
    return 'go';
  }
  if (has(const ['.java'])) {
    return 'java';
  }
  if (has(const ['.cs', '.csx'])) {
    return 'csharp';
  }
  if (has(const ['.kt', '.kts'])) {
    return 'kotlin';
  }
  if (has(const ['.swift'])) {
    return 'swift';
  }
  if (has(const ['.sql'])) {
    return 'sql';
  }
  if (has(const ['.vue'])) {
    return 'vue';
  }
  if (has(const ['.svelte'])) {
    return 'svelte';
  }
  if (has(const ['.bat', '.cmd'])) {
    return 'batch';
  }
  if (name == 'dockerfile' ||
      name.endsWith('.dockerfile') ||
      name.startsWith('dockerfile.')) {
    return 'dockerfile';
  }
  if (name == 'makefile' ||
      name == 'gnumakefile' ||
      name == 'bsdmakefile' ||
      has(const ['.mk', '.make'])) {
    return 'makefile';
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

/// 单行词法入口（CMD-122C：大文件虚拟化视图按行调用，只给可见行算 token）。
List<CodeSegment> tokenizeCode(String source, String language) =>
    highlightCode(source, language);

/// 把单行 token 拼成一个 [TextSpan]；[style] 是默认（未着色）文本样式。
///
/// 与 [CodeSyntaxController.buildTextSpan] 同一套颜色规则，只是作用域缩到一行，
/// 因此单帧成本只跟可见行数有关，跟文件总长度无关。
TextSpan buildSingleLineSpan(
  String line,
  String language, {
  TextStyle? style,
}) {
  final base = style ?? const TextStyle();
  if (line.isEmpty) {
    return TextSpan(text: line, style: base);
  }
  final runs = tokenizeCode(line, language);
  if (runs.isEmpty) {
    return TextSpan(text: line, style: base);
  }
  final children = <InlineSpan>[];
  var cursor = 0;
  for (final run in runs) {
    if (run.start > cursor) {
      children.add(TextSpan(text: line.substring(cursor, run.start)));
    }
    children.add(
      TextSpan(
        text: line.substring(run.start, run.end),
        style: base.copyWith(color: CodeSyntaxController._colorFor(run.kind)),
      ),
    );
    cursor = run.end;
  }
  if (cursor < line.length) {
    children.add(TextSpan(text: line.substring(cursor)));
  }
  return TextSpan(style: base, children: children);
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
    // CMD-122：Vue / Svelte 的 `<template>` + `<script>` + `<style>` 结构与 HTML 同构。
    case 'vue':
    case 'svelte':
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

// ── CMD-122：VS Code Dark+ 关键字表（新增语言） ────────────────────────

const Set<String> _goKeywords = {
  ..._baseKeywords,
  'map',
  'chan',
  'go',
  'defer',
  'select',
  'range',
  'fallthrough',
  'iota',
  'goroutine',
};

const Set<String> _javaKeywords = {
  ..._baseKeywords,
  'throws',
  'instanceof',
  'synchronized',
  'transient',
  'native',
  'strictfp',
  'record',
  'sealed',
  'permits',
  'non-sealed',
  'byte',
};

const Set<String> _csharpKeywords = {
  ..._baseKeywords,
  'delegate',
  'event',
  'internal',
  'base',
  'params',
  'out',
  'lock',
  'fixed',
  'checked',
  'unchecked',
  'typeof',
  'nameof',
  'partial',
  'record',
  'init',
  'value',
  'stackalloc',
};

const Set<String> _kotlinKeywords = {
  ..._baseKeywords,
  'fun',
  'val',
  'object',
  'data',
  'sealed',
  'companion',
  'suspend',
  'inline',
  'reified',
  'typealias',
  'init',
  'constructor',
  'by',
  'lazy',
  'it',
  'open',
  'internal',
  'tailrec',
  'infix',
  'annotation',
};

const Set<String> _swiftKeywords = {
  ..._baseKeywords,
  'protocol',
  'extension',
  'guard',
  'defer',
  'repeat',
  'init',
  'deinit',
  'subscript',
  'lazy',
  'weak',
  'unowned',
  'mutating',
  'typealias',
  'associatedtype',
  'some',
  'any',
  'throws',
  'rethrows',
  'inout',
  'willSet',
  'didSet',
  'fileprivate',
  'open',
  'convenience',
};

const Set<String> _sqlKeywords = {
  'select',
  'from',
  'where',
  'insert',
  'into',
  'values',
  'update',
  'set',
  'delete',
  'create',
  'table',
  'drop',
  'alter',
  'add',
  'index',
  'view',
  'join',
  'inner',
  'left',
  'right',
  'outer',
  'full',
  'cross',
  'on',
  'group',
  'by',
  'order',
  'having',
  'limit',
  'offset',
  'union',
  'all',
  'distinct',
  'as',
  'and',
  'or',
  'not',
  'null',
  'is',
  'in',
  'between',
  'like',
  'exists',
  'case',
  'when',
  'then',
  'else',
  'end',
  'primary',
  'key',
  'foreign',
  'references',
  'default',
  'unique',
  'constraint',
  'begin',
  'commit',
  'rollback',
  'transaction',
  'with',
  'asc',
  'desc',
  'count',
  'sum',
  'avg',
  'min',
  'max',
  'cast',
  'coalesce',
  'true',
  'false',
  'int',
  'varchar',
  'text',
  'boolean',
  'timestamp',
};

const Set<String> _batchKeywords = {
  'echo',
  'set',
  'setlocal',
  'endlocal',
  'if',
  'else',
  'goto',
  'call',
  'exit',
  'for',
  'in',
  'do',
  'not',
  'exist',
  'defined',
  'errorlevel',
  'start',
  'title',
  'shift',
  'pushd',
  'popd',
  'cd',
  'mkdir',
  'del',
  'copy',
  'move',
  'dir',
  'pause',
  'choice',
  'cls',
  'type',
  'find',
  'findstr',
  'rem',
  'timeout',
  'xcopy',
  'robocopy',
  'powershell',
};

const Set<String> _makefileKeywords = {
  'ifeq',
  'ifneq',
  'ifdef',
  'ifndef',
  'else',
  'endif',
  'include',
  'export',
  'unexport',
  'define',
  'endef',
  'override',
  'vpath',
  'all',
  'clean',
  'install',
  'build',
  'test',
  'dist',
  'check',
  '.PHONY',
  '.SUFFIXES',
  'shell',
  'wildcard',
  'patsubst',
  'subst',
};

const Set<String> _dockerfileKeywords = {
  'from',
  'run',
  'cmd',
  'label',
  'maintainer',
  'expose',
  'env',
  'add',
  'copy',
  'entrypoint',
  'volume',
  'user',
  'workdir',
  'arg',
  'onbuild',
  'stopsignal',
  'healthcheck',
  'shell',
  'as',
  'apt-get',
};

class _SyntaxSpec {
  const _SyntaxSpec({
    this.hashComments = false,
    this.lineComments = true,
    this.blockComments = true,
    this.dashComments = false,
    this.remComments = false,
    this.colonKeys = false,
    this.caseInsensitiveKeywords = false,
    this.keywords = _baseKeywords,
  });

  final bool hashComments;
  final bool lineComments;
  final bool blockComments;

  /// SQL 的 `-- 注释`。
  final bool dashComments;

  /// Batch 的 `REM` / `::` 整行注释。
  final bool remComments;

  /// `key:` 形态（YAML / TOML / INI）把键名染成类型色。
  final bool colonKeys;

  /// SQL / Batch / Dockerfile 的关键字大小写不敏感（表里一律小写）。
  final bool caseInsensitiveKeywords;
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
    case 'go':
      return _SyntaxSpec(keywords: _goKeywords);
    case 'java':
      return _SyntaxSpec(keywords: _javaKeywords);
    case 'csharp':
      return _SyntaxSpec(keywords: _csharpKeywords);
    case 'kotlin':
      return _SyntaxSpec(keywords: _kotlinKeywords);
    case 'swift':
      return _SyntaxSpec(keywords: _swiftKeywords);
    case 'sql':
      return _SyntaxSpec(
        lineComments: false,
        dashComments: true,
        caseInsensitiveKeywords: true,
        keywords: _sqlKeywords,
      );
    case 'batch':
      return _SyntaxSpec(
        lineComments: false,
        blockComments: false,
        remComments: true,
        caseInsensitiveKeywords: true,
        keywords: _batchKeywords,
      );
    case 'makefile':
      return _SyntaxSpec(
        hashComments: true,
        blockComments: false,
        keywords: _makefileKeywords,
      );
    case 'dockerfile':
      return _SyntaxSpec(
        hashComments: true,
        blockComments: false,
        caseInsensitiveKeywords: true,
        keywords: _dockerfileKeywords,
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
    if (spec.dashComments &&
        c == 0x2D &&
        i + 1 < n &&
        source.codeUnitAt(i + 1) == 0x2D) {
      var end = source.indexOf('\n', i);
      if (end < 0) {
        end = n;
      }
      out.add(CodeSegment(i, end, CodeTokenKind.comment));
      i = end;
      continue;
    }
    if (spec.remComments && _remCommentAt(source, i)) {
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
      final probe = spec.caseInsensitiveKeywords ? word.toLowerCase() : word;
      if (spec.keywords.contains(probe)) {
        out.add(CodeSegment(i, end, CodeTokenKind.keyword));
      } else if (spec.caseInsensitiveKeywords && _baseTypes.contains(probe)) {
        out.add(CodeSegment(i, end, CodeTokenKind.type));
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

/// Batch 的整行注释：`REM ...` / `:: ...`（必须在行首或空白之后）。
bool _remCommentAt(String source, int i) {
  if (i > 0) {
    final prev = source.codeUnitAt(i - 1);
    if (prev != 0x0A && prev != 0x0D && prev != 0x20 && prev != 0x09) {
      return false;
    }
  }
  final n = source.length;
  if (source.codeUnitAt(i) == 0x3A) {
    return i + 1 < n && source.codeUnitAt(i + 1) == 0x3A;
  }
  return i + 3 <= n &&
      source.substring(i, i + 3).toLowerCase() == 'rem' &&
      (i + 3 == n || !_isIdentPart(source.codeUnitAt(i + 3)));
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
    // 闭合标签（`</script>`）不能当成开标签再委派一次内嵌词法，否则余下整篇
    // 文档都会被按 JS / CSS 重扫（`<style>` 正文就再也拿不到 CSS 着色）。
    var isClosingTag = false;
    if (j < n &&
        (source.codeUnitAt(j) == 0x2F || source.codeUnitAt(j) == 0x21)) {
      isClosingTag = source.codeUnitAt(j) == 0x2F;
      j++;
    }
    final tagStart = j;
    while (j < n && _isIdentPart(source.codeUnitAt(j))) {
      j++;
    }
    if (j > tagStart) {
      out.add(CodeSegment(tagStart, j, CodeTokenKind.keyword));
    }
    // CMD-122：记录标签名，供 `<script>` / `<style>` 内嵌语言委派使用。
    final tagName = source.substring(tagStart, j).toLowerCase();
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
    // CMD-122：`<script>` / `<style>` 的正文交给 JS / CSS 词法（偏移 1:1 原样保留）。
    if (!isClosingTag && (tagName == 'script' || tagName == 'style')) {
      final close = _findTagClose(source, tagName, j);
      final bodyEnd = close < 0 ? n : close;
      if (bodyEnd > j) {
        final inner = source.substring(j, bodyEnd);
        final nested = highlightCode(
          inner,
          tagName == 'script' ? 'javascript' : 'css',
        );
        for (final run in nested) {
          out.add(
            CodeSegment(j + run.start, j + run.end, run.kind),
          );
        }
      }
      if (close < 0) {
        break;
      }
      j = close;
    }
    i = j;
  }
  return out;
}

/// 从 [from] 开始找 `</tag>` 的起点；找不到返回 `-1`。
int _findTagClose(String source, String tag, int from) {
  final n = source.length;
  final needle = '</$tag';
  for (var at = from; at + needle.length <= n; at++) {
    if (source.codeUnitAt(at) != 0x3C) {
      continue;
    }
    var hit = true;
    for (var k = 0; k < needle.length; k++) {
      final c = source.codeUnitAt(at + k);
      final want = needle.codeUnitAt(k);
      final same = c == want || (c >= 0x41 && c <= 0x5A && c + 0x20 == want);
      if (!same) {
        hit = false;
        break;
      }
    }
    if (!hit) {
      continue;
    }
    final after = at + needle.length;
    if (after >= n || !_isIdentPart(source.codeUnitAt(after))) {
      return at;
    }
  }
  return -1;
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

  // ── CMD-122C：大文件按行虚拟化彩色浏览 ──────────────────────────────
  /// 用户点了右上角小药丸 → 大文件也退回原始 `TextField`（纯色、可编辑）。
  bool _forceLargeFileEdit = false;

  /// 缓存：按行切好的源码 + 每行的语言标识（`html` / `javascript` / `css` …）。
  List<String> _virtualLines = const [];
  List<String> _virtualLineLangs = const [];
  String _virtCacheText = '';
  String _virtCacheLanguage = '\u0000';

  static const double _virtualRowHeight = 20.0;
  static const double _virtualGutterWidth = 56.0;

  bool get _isLargeFile =>
      widget.controller.text.length > kMaxHighlightChars;

  bool get _useVirtualViewer => _isLargeFile && !_forceLargeFileEdit;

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

  /// 只在 `text` 或 `language` 变化时重算逐行缓存（4,800 行也就一次 split）。
  void _ensureVirtualLines() {
    final controller = widget.controller;
    final text = controller.text;
    final language = controller.language;
    if (_virtCacheText == text &&
        _virtCacheLanguage == language &&
        _virtualLines.isNotEmpty) {
      return;
    }
    _virtCacheText = text;
    _virtCacheLanguage = language;
    final lines = text.split('\n');
    _virtualLines = lines;
    _virtualLineLangs = _lineLanguages(lines, language);
  }

  /// 逐行推断语言：HTML / Vue / Svelte 里 `<script>` 正文算 `javascript`，
  /// `<style>` 正文算 `css`，其余保持原语言。跨行开闭标签都能跟上。
  static List<String> _lineLanguages(List<String> lines, String language) {
    final delegates =
        language == 'html' || language == 'vue' || language == 'svelte';
    if (!delegates) {
      return List<String>.filled(lines.length, language, growable: false);
    }
    const tagScript = '<script';
    const tagStyle = '<style';
    var current = language;
    final out = List<String>.filled(lines.length, language);
    for (var i = 0; i < lines.length; i++) {
      final lower = lines[i].toLowerCase();
      // 行首若是闭合标签，先把语言切回去再判本行。
      if (lower.contains('</script')) {
        current = language;
      } else if (lower.contains('</style')) {
        current = language;
      }
      out[i] = current;
      if (lower.contains(tagScript) && !lower.contains('</script')) {
        current = 'javascript';
      } else if (lower.contains(tagStyle) && !lower.contains('</style')) {
        current = 'css';
      }
    }
    return out;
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

    // CMD-122C：大文件默认走「按行虚拟化 + 只给可见行上色」的只读视图。
    if (_useVirtualViewer) {
      return CallbackShortcuts(
        bindings: {
          const SingleActivator(LogicalKeyboardKey.keyS, control: true): () {
            widget.onSave?.call();
          },
        },
        child: Focus(autofocus: false, child: _buildVirtualBody(style)),
      );
    }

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
            // 大文件切回彩色浏览的小药丸（_forceLargeFileEdit 时才有）。
            if (_isLargeFile && _forceLargeFileEdit)
              Positioned(
                top: 6,
                right: 10,
                child: _buildVirtualPill(
                  'editor-back-to-color',
                  '返回彩色浏览',
                  () => setState(() => _forceLargeFileEdit = false),
                ),
              ),
          ],
        ),
      ),
    );
  }

  /// 大文件的只读彩色浏览视图：`ListView.builder` + `itemExtent`，只建可见行。
  Widget _buildVirtualBody(TextStyle style) {
    _ensureVirtualLines();
    final rowStyle = style.copyWith(height: 20 / 12);
    return Stack(
      children: [
        Positioned.fill(
          child: SelectionArea(
            child: Scrollbar(
              child: ListView.builder(
                key: const ValueKey('editor-virtual-list'),
                primary: true,
                itemCount: _virtualLines.length,
                itemExtent: _virtualRowHeight,
                itemBuilder: (context, index) {
                  final line = _virtualLines[index];
                  final lineLang = _virtualLineLangs[index];
                  return _buildVirtualRow(index, line, lineLang, rowStyle);
                },
              ),
            ),
          ),
        ),
        if (!widget.readOnly)
          Positioned(
            top: 6,
            right: 10,
            child: _buildVirtualPill(
              'editor-large-file-pill',
              '大文件彩色浏览 · 点击编辑',
              () => setState(() => _forceLargeFileEdit = true),
            ),
          ),
      ],
    );
  }

  Widget _buildVirtualRow(
    int index,
    String line,
    String lineLang,
    TextStyle style,
  ) {
    // 缩进引导线：每 2 空格一条极淡竖线（纯装饰，不影响字符对齐）。
    final guides = <Widget>[];
    if (line.isNotEmpty) {
      var spaces = 0;
      while (spaces < line.length && line.codeUnitAt(spaces) == 0x20) {
        spaces++;
      }
      final charWidth = (style.fontSize ?? 12) * 0.6;
      for (var level = 1; level * 2 <= spaces; level++) {
        guides.add(
          Positioned(
            left: 10 + level * 2 * charWidth,
            top: 2,
            bottom: 2,
            child: Container(
              width: 1,
              color: LunacColors.divider.withValues(alpha: 0.35),
            ),
          ),
        );
      }
    }
    return Row(
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        SizedBox(
          width: _virtualGutterWidth,
          child: Padding(
            padding: const EdgeInsets.only(right: 8),
            child: Text(
              '${index + 1}',
              textAlign: TextAlign.right,
              style: style.copyWith(
                color: LunacColors.textMuted,
                height: 1,
              ),
            ),
          ),
        ),
        Container(width: 1, color: LunacColors.border, height: _virtualRowHeight),
        Expanded(
          child: Stack(
            children: [
              ...guides,
              Padding(
                padding: const EdgeInsets.only(left: 10),
                child: Align(
                  alignment: Alignment.centerLeft,
                  child: Text.rich(
                    buildSingleLineSpan(line, lineLang, style: style),
                    maxLines: 1,
                    softWrap: false,
                    overflow: TextOverflow.clip,
                  ),
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildVirtualPill(String id, String label, VoidCallback onTap) {
    return Material(
      color: LunacColors.surfaceHover,
      borderRadius: BorderRadius.circular(10),
      child: InkWell(
        key: ValueKey(id),
        borderRadius: BorderRadius.circular(10),
        onTap: onTap,
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
          decoration: BoxDecoration(
            border: Border.all(color: LunacColors.divider),
            borderRadius: BorderRadius.circular(10),
          ),
          child: Text(
            label,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
          ),
        ),
      ),
    );
  }
}
