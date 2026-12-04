// CMD-118：预览工作区的 Markdown 阅读器。
//
// 口径：
//   · 只用 `ListView.builder` 逐块懒构建 —— 几百个行内代码 / 路径 span 的长文档
//     也只渲染视口内的块，滚动稳定 60fps；**不用 Card / Material 套壳**。
//   · 块级解析自己做（标题 / 分隔线 / 引用 / 任务清单 / 列表 / 围栏代码 /
//     表格 / 段落），行内只认 `**粗体**` / `*斜体*` / `` `代码` `` / `[标签](地址)`。
//   · 行内代码是轻量 `TextSpan`（单色字 + 圆角描边模拟药丸底），不是嵌套卡片；
//     看起来像文件路径的代码再亮一档强调色，方便扫读。
//   · 零新包、零 emoji；颜色全部取自 `LunacColors`。
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';

import '../theme.dart';

/// 行内元素的种类。
enum _InlineKind {
  text,
  bold,
  italic,
  code,
  link,

  /// `**粗体**` 里再嵌 `` `代码` ``：粗体作用域内的行内代码。
  boldCode,
}

/// 一段行内内容。[text] 是**去掉标记后**的纯文本。
class _Inline {
  const _Inline(this.kind, this.text, {this.target = ''});

  final _InlineKind kind;
  final String text;

  /// 仅 [ _InlineKind.link ] 用：链接地址。
  final String target;
}

/// 块级元素的种类。
enum _BlockKind {
  heading,
  rule,
  quote,
  taskItem,
  bulletItem,
  orderedItem,
  codeFence,

  /// 表格的**表头行**：整张表按行切成独立块，`ListView.builder` 逐行懒构建。
  tableHeader,

  /// 表格的**正文行**（每行一块）。
  tableRow,
  paragraph,
}

/// 一个块。`raw` 只给需要回调的块（任务清单要知道是第几行）。
class _Block {
  _Block(
    this.kind, {
    this.level = 1,
    this.indent = 0,
    this.lines = const <String>[],
    this.rows = const <List<String>>[],
    this.checked = false,
    this.lineIndex = -1,
    this.marker = '',
    this.lang = '',
    this.colCount = 0,
    this.rowIndex = 0,
    this.isLastRow = false,
    this.flexes = const <int>[],
  });

  final _BlockKind kind;

  /// 标题层级（1..6）；引用 / 列表不用。
  final int level;

  /// 列表 / 任务清单的缩进档（0 起）。
  final int indent;

  /// 段落 / 引用 / 标题的正文行（段落会把软换行拼回一行之外的都留着）。
  final List<String> lines;

  /// 表格行（已按 `|` 切开、去掉对齐行）。
  final List<List<String>> rows;

  /// 表格列数（缺列的行补空单元格，保证每行宽度一致）。
  final int colCount;

  /// 这一行在原表里的下标（0 = 表头；用来交替行底色）。
  final int rowIndex;

  /// 是不是表格最后一行（决定底边框，让整张表看起来还是一个盒子）。
  final bool isLastRow;

  /// 每列的宽度权重（整张表共用一份，行与行才对得齐）。
  final List<int> flexes;

  /// 任务清单是否已勾选。
  final bool checked;

  /// 任务清单 / 列表在源文里的行号（`onToggleCheckbox` 回调用）。
  final int lineIndex;

  /// 有序列表的序号文本（`1.`）或列表符号。
  final String marker;

  /// 围栏代码的语言标记（只作展示，不做高亮）。
  final String lang;
}

/// Markdown 预览（`.md` 文件的默认呈现形态）。
///
/// [text] 是文件正文；[onTapLink] 点相对 `.md` 链接时交给面板解析（相对当前
/// 文件父目录）；[onToggleCheckbox] 在可编辑时把 `- [ ]` / `- [x]` 翻面。
class MarkdownPreviewView extends StatefulWidget {
  const MarkdownPreviewView({
    super.key,
    required this.text,
    this.onTapLink,
    this.onToggleCheckbox,
  });

  final String text;
  final void Function(String target)? onTapLink;

  /// 点任务清单复选框：回传源文行号 + 目标勾选态。
  final void Function(int lineIndex, bool checked)? onToggleCheckbox;

  @override
  State<MarkdownPreviewView> createState() => _MarkdownPreviewViewState();
}

class _MarkdownPreviewViewState extends State<MarkdownPreviewView> {
  List<_Block> _blocks = const <_Block>[];

  /// 自己的滚动控制器：不抢 `PrimaryScrollController`（预览面板里可能还有别的滚动区）。
  final ScrollController _scroll = ScrollController();

  /// 行内解析缓存：同一行文本只解析一次，token 对象跨帧保持同一身份
  /// （链接识别器按 token 身份缓存，滚动时不会每帧新建手势）。
  final Map<String, List<_Inline>> _inlineCache = <String, List<_Inline>>{};

  /// 链接 token -> 识别器（重新解析时整批释放）。
  final Map<_Inline, TapGestureRecognizer> _linkRecognizers =
      Map<_Inline, TapGestureRecognizer>.identity();

  @override
  void initState() {
    super.initState();
    _parse();
  }

  @override
  void didUpdateWidget(covariant MarkdownPreviewView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.text != widget.text) {
      _parse();
    }
  }

  @override
  void dispose() {
    _disposeRecognizers();
    _scroll.dispose();
    super.dispose();
  }

  void _disposeRecognizers() {
    for (final recognizer in _linkRecognizers.values) {
      recognizer.dispose();
    }
    _linkRecognizers.clear();
    _inlineCache.clear();
  }

  /// 重新切块（解析只在正文变化时做一次；滚动时只是按块懒构建）。
  void _parse() {
    _disposeRecognizers();
    _blocks = _parseBlocks(widget.text);
  }

  void _tap(_Inline token) {
    final target = token.target.trim();
    if (target.isEmpty) {
      return;
    }
    widget.onTapLink?.call(target);
  }

  @override
  Widget build(BuildContext context) {
    final blocks = _blocks;
    // 整块阅读区只放**一个** `SelectionArea`：块内全是轻量 `Text` / `Text.rich`，
    // 不再每行每格各建一个 `EditableText`（大表滚动时那样会瞬间建出几百个）。
    return Scrollbar(
      controller: _scroll,
      child: SelectionArea(
        child: ListView.builder(
          key: const ValueKey('markdown-preview-list'),
          controller: _scroll,
          padding: const EdgeInsets.fromLTRB(18, 12, 18, 28),
          itemCount: blocks.length,
          itemBuilder: (context, index) => _buildBlock(blocks[index]),
        ),
      ),
    );
  }

  Widget _buildBlock(_Block block) {
    switch (block.kind) {
      case _BlockKind.heading:
        return _buildHeading(block);
      case _BlockKind.rule:
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 12),
          child: Container(height: 1, color: LunacColors.border),
        );
      case _BlockKind.quote:
        return _buildQuote(block);
      case _BlockKind.taskItem:
        return _buildTaskItem(block);
      case _BlockKind.bulletItem:
        return _buildListItem(block, dot: true);
      case _BlockKind.orderedItem:
        return _buildListItem(block, dot: false);
      case _BlockKind.codeFence:
        return _buildCodeFence(block);
      case _BlockKind.tableHeader:
      case _BlockKind.tableRow:
        return _buildTableRow(block);
      case _BlockKind.paragraph:
        return _buildParagraph(block);
    }
  }

  // ── 块级渲染 ────────────────────────────────────────────────────────

  static double _headingSize(int level) {
    switch (level) {
      case 1:
        return 21;
      case 2:
        return 17;
      case 3:
        return 14.5;
      default:
        return 13.5;
    }
  }

  Widget _buildHeading(_Block block) {
    final level = block.level;
    final size = _headingSize(level);
    final semibold = level >= 4;
    final text = block.lines.isEmpty ? '' : block.lines.first;
    final content = Text.rich(
      TextSpan(
        children: _spansFor(
          text,
          TextStyle(
            color: LunacColors.text,
            fontSize: size,
            fontWeight: semibold ? FontWeight.w600 : FontWeight.w700,
            height: 1.35,
          ),
        ),
      ),
    );
    final padding = EdgeInsets.only(
      top: level == 1 ? 16 : (level == 2 ? 14 : 11),
      bottom: level == 1 ? 8 : (level == 2 ? 6 : 4),
    );
    if (level != 1) {
      return Padding(padding: padding, child: content);
    }
    // 一级标题左侧一条 3px 强调竖线（`Border` 撑满行高，不用 `IntrinsicHeight`）。
    return Padding(
      padding: padding,
      child: Container(
        decoration: BoxDecoration(
          border: Border(
            left: BorderSide(
              color: LunacColors.accent.withValues(alpha: 0.55),
              width: 3,
            ),
          ),
        ),
        padding: const EdgeInsets.only(left: 8),
        child: content,
      ),
    );
  }

  Widget _buildQuote(_Block block) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 5),
      child: Container(
        decoration: BoxDecoration(
          color: LunacColors.surface.withValues(alpha: 0.7),
          borderRadius: BorderRadius.circular(5),
          border: Border(
            left: BorderSide(
              color: LunacColors.accent.withValues(alpha: 0.5),
              width: 2.5,
            ),
          ),
        ),
        padding: const EdgeInsets.fromLTRB(10, 7, 10, 7),
        child: Text.rich(
          TextSpan(
            children: _spansFor(
              block.lines.join('\n'),
              TextStyle(
                color: LunacColors.textDim,
                fontSize: 13,
                height: 1.6,
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildTaskItem(_Block block) {
    final editable = widget.onToggleCheckbox != null;
    final lineIndex = block.lineIndex;
    final text = block.lines.isEmpty ? '' : block.lines.first;
    final checked = block.checked;
    final body = _TaskBody(
      spans: _spansFor(
        text,
        TextStyle(
          color: checked ? LunacColors.textMuted : LunacColors.text,
          fontSize: 13.5,
          height: 1.6,
          decoration: checked ? TextDecoration.lineThrough : null,
          decorationColor: LunacColors.textMuted,
        ),
      ),
      checked: checked,
      onToggle: editable && lineIndex >= 0
          ? () => widget.onToggleCheckbox!(lineIndex, !checked)
          : null,
    );
    return Padding(
      padding: EdgeInsets.only(
        left: block.indent * 18.0,
        top: 2,
        bottom: 2,
      ),
      child: body,
    );
  }

  Widget _buildListItem(_Block block, {required bool dot}) {
    final marker = dot ? '•' : block.marker;
    return Padding(
      padding: EdgeInsets.only(
        left: block.indent * 18.0,
        top: 1.5,
        bottom: 1.5,
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: dot ? 14 : 22,
            child: Text(
              marker,
              textAlign: dot ? TextAlign.center : TextAlign.right,
              style: TextStyle(
                color: LunacColors.textMuted,
                fontSize: 13,
                height: 1.6,
              ),
            ),
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Text.rich(
              TextSpan(
                children: _spansFor(
                  block.lines.isEmpty ? '' : block.lines.first,
                  TextStyle(
                    color: LunacColors.text,
                    fontSize: 13.5,
                    height: 1.6,
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildCodeFence(_Block block) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 7),
      child: Container(
        width: double.infinity,
        decoration: BoxDecoration(
          color: LunacColors.terminal,
          borderRadius: BorderRadius.circular(6),
          border: Border.all(color: LunacColors.border),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (block.lang.isNotEmpty)
              Padding(
                padding: const EdgeInsets.fromLTRB(10, 6, 10, 0),
                child: Text(
                  block.lang,
                  style: TextStyle(
                    color: LunacColors.textMuted,
                    fontSize: 9.5,
                    letterSpacing: 0.4,
                  ),
                ),
              ),
            SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              padding: const EdgeInsets.fromLTRB(10, 7, 10, 9),
              child: Text(
                block.lines.join('\n'),
                style: TextStyle(
                  color: LunacColors.textDim,
                  fontSize: 12,
                  height: 1.5,
                  fontFamily: 'Consolas',
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  /// 表格的**一行**（表头也是行）：宽度用 `Expanded(flex:)` 分给各列，
  /// 左右 / 行间描边 + 交替底色拼出「一整张表」的观感，但每一行都是
  /// `ListView.builder` 里的独立条目 —— 66 KB 的大表也只建视口内的那几行。
  Widget _buildTableRow(_Block block) {
    final isHeader = block.kind == _BlockKind.tableHeader;
    final cells = block.rows.isEmpty ? const <String>[] : block.rows.first;
    final columns = block.colCount == 0 ? cells.length : block.colCount;
    final flexes = block.flexes.length == columns
        ? block.flexes
        : List<int>.filled(columns, 4);
    final striped = !isHeader && block.rowIndex.isOdd;
    return Padding(
      padding: EdgeInsets.only(top: isHeader ? 7 : 0, bottom: block.isLastRow ? 7 : 0),
      child: Container(
        decoration: BoxDecoration(
          color: isHeader
              ? LunacColors.surfaceHover.withValues(alpha: 0.5)
              : striped
              ? LunacColors.surfaceHover.withValues(alpha: 0.22)
              : null,
          border: Border(
            left: BorderSide(color: LunacColors.border),
            right: BorderSide(color: LunacColors.border),
            bottom: BorderSide(color: LunacColors.border),
            top: isHeader
                ? BorderSide(color: LunacColors.border)
                : BorderSide.none,
          ),
        ),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            for (var col = 0; col < columns; col++)
              Expanded(
                flex: flexes[col],
                child: Container(
                  padding: const EdgeInsets.fromLTRB(9, 6, 9, 6),
                  decoration: col == columns - 1
                      ? null
                      : BoxDecoration(
                          border: Border(
                            right: BorderSide(color: LunacColors.border),
                          ),
                        ),
                  child: Text.rich(
                    TextSpan(
                      children: _spansFor(
                        col < cells.length ? cells[col] : '',
                        TextStyle(
                          color: LunacColors.text,
                          fontSize: 12.5,
                          height: 1.45,
                          fontWeight: isHeader
                              ? FontWeight.w600
                              : FontWeight.w400,
                        ),
                      ),
                    ),
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildParagraph(_Block block) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Text.rich(
        TextSpan(
          children: _spansFor(
            block.lines.join('\n'),
            TextStyle(
              color: LunacColors.text,
              fontSize: 13.5,
              height: 1.6,
            ),
          ),
        ),
      ),
    );
  }

  // ── 行内 span ───────────────────────────────────────────────────────

  /// 把一段行内文本变成 [TextSpan] 列表：粗体 / 斜体 / 代码 / 链接。
  List<InlineSpan> _spansFor(String text, TextStyle base) {
    final spans = <InlineSpan>[];
    for (final token in _tokensFor(text)) {
      switch (token.kind) {
        case _InlineKind.text:
          spans.add(TextSpan(text: token.text, style: base));
          break;
        case _InlineKind.bold:
          spans.add(
            TextSpan(
              text: token.text,
              style: base.copyWith(fontWeight: FontWeight.w700),
            ),
          );
          break;
        case _InlineKind.italic:
          spans.add(
            TextSpan(
              text: token.text,
              style: base.copyWith(fontStyle: FontStyle.italic),
            ),
          );
          break;
        case _InlineKind.boldCode:
          spans.add(_codeSpan(token.text, base, bold: true));
          break;
        case _InlineKind.code:
          spans.add(_codeSpan(token.text, base));
          break;
        case _InlineKind.link:
          spans.add(
            TextSpan(
              text: token.text,
              style: base.copyWith(
                color: LunacColors.accent,
                decoration: TextDecoration.underline,
              ),
              recognizer: _linkRecognizers.putIfAbsent(
                token,
                () => TapGestureRecognizer()..onTap = () => _tap(token),
              ),
            ),
          );
          break;
      }
    }
    return spans;
  }

  /// 取一行（或单元格）的行内 token：按文本缓存，token 身份跨帧稳定。
  List<_Inline> _tokensFor(String text) {
    return _inlineCache.putIfAbsent(text, () => _parseInline(text));
  }

  /// 行内代码：单色字体 + 药丸描边（**不套 Card / Material**）。
  /// 像是文件路径的代码再亮一档强调色，扫读时一眼能挑出来。
  InlineSpan _codeSpan(String text, TextStyle base, {bool bold = false}) {
    final isPath = _looksLikePath(text);
    return TextSpan(
      text: text,
      style: base.copyWith(
        fontFamily: 'Consolas',
        fontSize: base.fontSize == null ? 12.5 : base.fontSize! - 0.7,
        fontWeight: bold ? FontWeight.w700 : FontWeight.w500,
        color: isPath ? LunacColors.accent : LunacColors.text,
        backgroundColor: isPath
            ? LunacColors.accent.withValues(alpha: 0.12)
            : LunacColors.surfaceHover.withValues(alpha: 0.75),
        height: 1.5,
      ),
    );
  }
}

/// 任务清单的一行：圆形复选框图标 + 可选中正文。
class _TaskBody extends StatelessWidget {
  const _TaskBody({
    required this.spans,
    required this.checked,
    this.onToggle,
  });

  final List<InlineSpan> spans;
  final bool checked;
  final VoidCallback? onToggle;

  @override
  Widget build(BuildContext context) {
    final icon = Icon(
      checked ? Icons.check_circle_outline : Icons.radio_button_unchecked,
      size: 15,
      color: checked ? LunacColors.accent : LunacColors.textMuted,
    );
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (onToggle != null)
          _CheckboxTapTarget(
            checked: checked,
            onTap: onToggle!,
            child: icon,
          )
        else
          Padding(padding: const EdgeInsets.only(top: 1), child: icon),
        const SizedBox(width: 7),
        Expanded(
          child: Text.rich(TextSpan(children: spans)),
        ),
      ],
    );
  }
}

/// 点击热区（图标 15px 太小，撑到 22px 才容易点中）。
class _CheckboxTapTarget extends StatelessWidget {
  const _CheckboxTapTarget({
    required this.checked,
    required this.onTap,
    required this.child,
  });

  final bool checked;
  final VoidCallback onTap;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Semantics(
      checked: checked,
      label: checked ? '已完成' : '未完成',
      child: Tooltip(
        message: checked ? '标记为未完成' : '标记为已完成',
        child: InkWell(
          borderRadius: BorderRadius.circular(11),
          onTap: onTap,
          child: SizedBox(
            width: 22,
            height: 22,
            child: Center(child: child),
          ),
        ),
      ),
    );
  }
}

// ── 解析 ──────────────────────────────────────────────────────────────
//
// 纯函数：不依赖 widget 状态。`MarkdownPreviewView` 只在正文变化时跑一次，
// 之后每次滚动只是按块懒构建。

const Set<String> _pathExtensions = {
  '.rs',
  '.dart',
  '.md',
  '.json',
  '.ps1',
  '.ts',
  '.js',
  '.py',
  '.toml',
};

/// 行内代码看起来像文件路径吗（`/` `\` 或已知扩展名）。
bool _looksLikePath(String text) {
  final code = text.trim();
  if (code.isEmpty) {
    return false;
  }
  if (code.contains('/') || code.contains(r'\')) {
    return true;
  }
  final lower = code.toLowerCase();
  for (final ext in _pathExtensions) {
    if (lower.endsWith(ext)) {
      return true;
    }
  }
  return false;
}

/// 解析行内标记：`**粗体**` / `*斜体*` / `` `代码` `` / `[标签](地址)`。
///
/// 未闭合的标记原样当文本（避免吞掉正文）。
List<_Inline> _parseInline(String line) {
  final tokens = <_Inline>[];
  final buffer = StringBuffer();

  void flush() {
    if (buffer.isNotEmpty) {
      tokens.add(_Inline(_InlineKind.text, buffer.toString()));
      buffer.clear();
    }
  }

  var index = 0;
  final length = line.length;
  while (index < length) {
    final char = line[index];

    // 行内代码：最高优先级（代码里的 `*` 不该被当成强调）。
    if (char == '`') {
      final close = line.indexOf('`', index + 1);
      if (close > index + 1) {
        flush();
        tokens.add(_Inline(_InlineKind.code, line.substring(index + 1, close)));
        index = close + 1;
        continue;
      }
      buffer.write(char);
      index++;
      continue;
    }

    // 链接 `[标签](地址)`。
    if (char == '[') {
      final labelEnd = line.indexOf(']', index + 1);
      if (labelEnd > index + 1 &&
          labelEnd + 1 < length &&
          line[labelEnd + 1] == '(') {
        final urlEnd = line.indexOf(')', labelEnd + 2);
        if (urlEnd > labelEnd + 2) {
          flush();
          tokens.add(
            _Inline(
              _InlineKind.link,
              line.substring(index + 1, labelEnd),
              target: line.substring(labelEnd + 2, urlEnd),
            ),
          );
          index = urlEnd + 1;
          continue;
        }
      }
      buffer.write(char);
      index++;
      continue;
    }

    // 粗体 `**...**`。
    if (char == '*' && index + 1 < length && line[index + 1] == '*') {
      final close = line.indexOf('**', index + 2);
      if (close > index + 1) {
        flush();
        final inner = line.substring(index + 2, close);
        // 粗体里只有一段代码 ⇒ 直接出「粗体代码」，避免再嵌一层。
        final onlyCode = _onlyCodeSpan(inner);
        if (onlyCode != null) {
          tokens.add(_Inline(_InlineKind.boldCode, onlyCode));
        } else {
          tokens.add(_Inline(_InlineKind.bold, _stripInline(inner)));
        }
        index = close + 2;
        continue;
      }
    }

    // 斜体 `*...*`（单个星号，且紧跟非空白）。
    if (char == '*' && index + 1 < length && line[index + 1] != ' ') {
      final close = line.indexOf('*', index + 1);
      if (close > index + 1) {
        flush();
        tokens.add(
          _Inline(_InlineKind.italic, _stripInline(line.substring(index + 1, close))),
        );
        index = close + 1;
        continue;
      }
    }

    buffer.write(char);
    index++;
  }
  flush();
  return tokens;
}

/// `inner` 是不是恰好一整段 `` `代码` ``：是则返回代码正文。
String? _onlyCodeSpan(String inner) {
  final text = inner.trim();
  if (text.length > 2 && text.startsWith('`') && text.endsWith('`')) {
    final body = text.substring(1, text.length - 1);
    if (!body.contains('`')) {
      return body;
    }
  }
  return null;
}

/// 粗体 / 斜体内部再有的反引号：去掉标记只留正文（不再嵌代码样式）。
String _stripInline(String text) {
  return text.replaceAll('`', '');
}

final RegExp _headingPattern = RegExp(r'^(#{1,6})\s+(.*)$');
final RegExp _rulePattern = RegExp(r'^\s*([-*_])\s*(?:\1\s*){2,}$');
final RegExp _taskPattern = RegExp(r'^(\s*)[-*]\s+\[([ xX])\]\s+(.*)$');
final RegExp _bulletPattern = RegExp(r'^(\s*)[-*]\s+(.*)$');
final RegExp _orderedPattern = RegExp(r'^(\s*)(\d+[.)])\s+(.*)$');
final RegExp _quotePattern = RegExp(r'^\s*>\s?(.*)$');
final RegExp _fencePattern = RegExp(r'^\s*```(.*)$');
final RegExp _tableSeparator = RegExp(r'^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$');

/// 把整段正文切成块。空行只用来断段，不产出空块。
List<_Block> _parseBlocks(String text) {
  final lines = text.replaceAll('\r\n', '\n').replaceAll('\r', '\n').split('\n');
  final blocks = <_Block>[];
  var index = 0;

  List<String> paragraph = <String>[];
  void flushParagraph() {
    if (paragraph.isNotEmpty) {
      blocks.add(_Block(_BlockKind.paragraph, lines: List<String>.of(paragraph)));
      paragraph = <String>[];
    }
  }

  while (index < lines.length) {
    final line = lines[index];
    final trimmed = line.trim();

    // 空行：断段。
    if (trimmed.isEmpty) {
      flushParagraph();
      index++;
      continue;
    }

    // 围栏代码：一直吃到收尾的 ```（没有收尾就到文末）。
    final fence = _fencePattern.firstMatch(line);
    if (fence != null) {
      flushParagraph();
      final code = <String>[];
      final lang = fence.group(1)!.trim();
      index++;
      while (index < lines.length) {
        if (_fencePattern.hasMatch(lines[index])) {
          index++;
          break;
        }
        code.add(lines[index]);
        index++;
      }
      blocks.add(_Block(_BlockKind.codeFence, lines: code, lang: lang));
      continue;
    }

    // 标题。
    final heading = _headingPattern.firstMatch(trimmed);
    if (heading != null) {
      flushParagraph();
      blocks.add(
        _Block(
          _BlockKind.heading,
          level: heading.group(1)!.length,
          lines: [heading.group(2)!.trim()],
        ),
      );
      index++;
      continue;
    }

    // 分隔线（`---` / `***`）：注意要排在列表之前，否则 `---` 会被当成列表。
    if (_rulePattern.hasMatch(trimmed)) {
      flushParagraph();
      blocks.add(_Block(_BlockKind.rule));
      index++;
      continue;
    }

    // 引用：连续的 `>` 行合并成一块。
    if (_quotePattern.hasMatch(line)) {
      flushParagraph();
      final quoted = <String>[];
      while (index < lines.length) {
        final match = _quotePattern.firstMatch(lines[index]);
        if (match == null) {
          break;
        }
        quoted.add(match.group(1)!);
        index++;
      }
      blocks.add(_Block(_BlockKind.quote, lines: quoted));
      continue;
    }

    // 表格：`| a | b |` + 对齐行。
    if (trimmed.startsWith('|') &&
        index + 1 < lines.length &&
        _tableSeparator.hasMatch(lines[index + 1])) {
      flushParagraph();
      final rows = <List<String>>[_splitRow(lines[index])];
      index += 2;
      while (index < lines.length) {
        final candidate = lines[index].trim();
        if (!candidate.startsWith('|')) {
          break;
        }
        rows.add(_splitRow(candidate));
        index++;
      }
      // 按**行**切块：表头一块、每个正文行一块。整表当成一个块时，
      // 66 KB 的验收表会在滚动瞬间同时建出几百个单元格（每个格子一个
      // `EditableText`），帧时间直接飙到几百毫秒；按行切之后
      // `ListView.builder` 只建视口内的那几行。
      final columns = rows.fold<int>(
        0,
        (max, row) => row.length > max ? row.length : max,
      );
      final flexes = _columnFlexes(rows, columns);
      for (var row = 0; row < rows.length; row++) {
        blocks.add(
          _Block(
            row == 0 ? _BlockKind.tableHeader : _BlockKind.tableRow,
            rows: [rows[row]],
            colCount: columns,
            rowIndex: row,
            isLastRow: row == rows.length - 1,
            flexes: flexes,
          ),
        );
      }
      continue;
    }

    // 任务清单（`- [x]` / `- [ ]`，允许缩进）。
    final task = _taskPattern.firstMatch(line);
    if (task != null) {
      flushParagraph();
      blocks.add(
        _Block(
          _BlockKind.taskItem,
          indent: _indentLevel(task.group(1)!),
          checked: task.group(2)!.toLowerCase() == 'x',
          lines: [task.group(3)!],
          lineIndex: index,
        ),
      );
      index++;
      continue;
    }

    // 有序列表。
    final ordered = _orderedPattern.firstMatch(line);
    if (ordered != null) {
      flushParagraph();
      blocks.add(
        _Block(
          _BlockKind.orderedItem,
          indent: _indentLevel(ordered.group(1)!),
          marker: ordered.group(2)!,
          lines: [ordered.group(3)!],
          lineIndex: index,
        ),
      );
      index++;
      continue;
    }

    // 无序列表。
    final bullet = _bulletPattern.firstMatch(line);
    if (bullet != null) {
      flushParagraph();
      blocks.add(
        _Block(
          _BlockKind.bulletItem,
          indent: _indentLevel(bullet.group(1)!),
          lines: [bullet.group(2)!],
          lineIndex: index,
        ),
      );
      index++;
      continue;
    }

    // 普通正文行：连续的正文行合成一段（软换行保留）。
    paragraph.add(trimmed);
    index++;
  }
  flushParagraph();
  return blocks;
}

/// 缩进档：2 个空格 / 1 个 Tab 算一档（最多 4 档，防止深缩进顶出视口）。
int _indentLevel(String leading) {
  var spaces = 0;
  for (final unit in leading.runes) {
    spaces += unit == 0x09 ? 2 : 1;
  }
  final level = spaces ~/ 2;
  return level > 4 ? 4 : level;
}

/// 表格各列的宽度权重：按该列最长文本估宽（夹在 70..320），再折算成整数
/// flex 给 `Expanded` —— 同一张表的所有行共用这一份，行与行才对得齐。
List<int> _columnFlexes(List<List<String>> rows, int columns) {
  final flexes = <int>[];
  for (var col = 0; col < columns; col++) {
    var longest = 0;
    for (final row in rows) {
      final width = (col < row.length ? row[col] : '').runes.length;
      if (width > longest) {
        longest = width;
      }
    }
    flexes.add((longest * 7.0 + 26).clamp(70.0, 320.0).round());
  }
  return flexes;
}

/// 表格行切列：去掉首尾的 `|`，按未转义的 `|` 切开。
List<String> _splitRow(String line) {
  var text = line.trim();
  if (text.startsWith('|')) {
    text = text.substring(1);
  }
  if (text.endsWith('|')) {
    text = text.substring(0, text.length - 1);
  }
  return [for (final cell in text.split('|')) cell.trim()];
}
