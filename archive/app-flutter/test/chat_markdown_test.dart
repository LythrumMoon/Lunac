// 对话正文轻量 markdown 的解析与渲染测试（不加载 DLL）。
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/chat_markdown.dart';
import 'package:lunac/theme.dart';

Widget _wrap(
  String text, {
  void Function(String url)? onOpenUrl,
  void Function(String path)? onOpenFile,
}) => MaterialApp(
  theme: buildLunacTheme(),
  home: Scaffold(
    body: SingleChildScrollView(
      padding: const EdgeInsets.all(12),
      child: ChatMarkdownView(
        text: text,
        onOpenUrl: onOpenUrl,
        onOpenFile: onOpenFile,
      ),
    ),
  ),
);

/// 收集界面上所有 [TextSpan]，按文本内容查。
List<TextSpan> _spans(WidgetTester tester) {
  final found = <TextSpan>[];
  void visit(InlineSpan span) {
    if (span is! TextSpan) {
      return;
    }
    found.add(span);
    for (final child in span.children ?? const <InlineSpan>[]) {
      visit(child);
    }
  }

  for (final rich in tester.widgetList<RichText>(find.byType(RichText))) {
    visit(rich.text);
  }
  return found;
}

TextSpan _spanOf(WidgetTester tester, String text) => _spans(
  tester,
).firstWhere((span) => span.text == text, orElse: () => const TextSpan());

/// 文本里某个片段所在位置的全局坐标（用于精确点击某个 span）。
Offset _positionOf(
  WidgetTester tester,
  String needle, {
  int offsetInNeedle = 2,
}) {
  for (final element in find.byType(RichText).evaluate()) {
    final paragraph = element.renderObject! as RenderParagraph;
    final index = paragraph.text.toPlainText().indexOf(needle);
    if (index < 0) {
      continue;
    }
    final caret = paragraph.getOffsetForCaret(
      TextPosition(offset: index + offsetInNeedle),
      Rect.zero,
    );
    return paragraph.localToGlobal(caret + const Offset(1, 7));
  }
  throw TestFailure('界面上找不到 $needle');
}

void main() {
  test('inline parser strips markers and finds local paths', () {
    final tokens = parseChatInline(
      r'**重点** 与 `code` 看 D:\Lunac\temp\transStorage\a.glb。',
    );
    expect(
      tokens.any((t) => t.kind == ChatInlineKind.bold && t.text == '重点'),
      isTrue,
    );
    expect(
      tokens.any((t) => t.kind == ChatInlineKind.code && t.text == 'code'),
      isTrue,
    );
    final path = tokens.where((t) => t.kind == ChatInlineKind.path).single;
    // 句末中文句号要剥掉，路径本身保持原样。
    expect(path.text, r'D:\Lunac\temp\transStorage\a.glb');

    // 反引号包住的整条路径也是路径泡泡（模型习惯这么写）。
    final quoted = parseChatInline(r'`D:\Lunac\temp\transStorage\b.glb`');
    expect(quoted.single.kind, ChatInlineKind.path);
    expect(quoted.single.text, r'D:\Lunac\temp\transStorage\b.glb');

    // http(s) 不是本机路径，而是可点击的 URL；未闭合的 ** 原样保留。
    final url = parseChatInline('https://api.example.com/v1/chat/completions')
        .single;
    expect(url.kind, ChatInlineKind.url);
    expect(url.text, 'https://api.example.com/v1/chat/completions');
    expect(
      parseChatInline('https://example.com/a')
          .every((t) => t.kind != ChatInlineKind.path),
      isTrue,
    );
    expect(parseChatInline('**没收尾').map((t) => t.text).join(), '**没收尾');
  });

  test('block parser handles headings, lists, quotes, code and tables', () {
    final blocks = parseChatBlocks(
      '# 标题\n\n'
      '第一段\n第二行\n\n'
      '- 苹果\n- 香蕉\n\n'
      '1. 第一步\n2. 第二步\n\n'
      '> 引用一句\n\n'
      '```dart\nfinal a = 1;\n```\n\n'
      '| 部件 | 距离 |\n'
      '|---|---|\n'
      '| 眉 | 0.15 |\n'
      '| 唇 | 0.16 |\n\n'
      '---\n',
    );
    expect(blocks.map((b) => b.kind), [
      ChatBlockKind.heading,
      ChatBlockKind.paragraph,
      ChatBlockKind.bullet,
      ChatBlockKind.ordered,
      ChatBlockKind.quote,
      ChatBlockKind.code,
      ChatBlockKind.table,
      ChatBlockKind.divider,
    ]);
    expect(blocks[0].level, 1);
    expect(blocks[0].text, '标题');
    expect(blocks[1].text, '第一段\n第二行');
    expect(blocks[2].items, ['苹果', '香蕉']);
    expect(blocks[3].items, ['第一步', '第二步']);
    expect(blocks[4].text, '引用一句');
    expect(blocks[5].text, 'final a = 1;');
    expect(blocks[6].table!.header, ['部件', '距离']);
    expect(blocks[6].table!.rows, [
      ['眉', '0.15'],
      ['唇', '0.16'],
    ]);
  });

  testWidgets('renders bold without asterisks, tables and path chips', (
    tester,
  ) async {
    await tester.pumpWidget(
      _wrap(
        '**没做成的部分**\n\n'
        '| 部件 | 距离 |\n'
        '|---|---|\n'
        '| 眉 | 0.15 |\n\n'
        r'文件在 D:\Lunac\temp\transStorage\npc-catalog\evelyn\a.glb 里。',
      ),
    );
    await tester.pump();

    // `**` 不再出现在界面上。
    expect(find.textContaining('**', findRichText: true), findsNothing);
    expect(find.textContaining('没做成的部分', findRichText: true), findsWidgets);
    // 表格按表格画，竖线不再是正文。
    expect(find.byType(Table), findsOneWidget);
    expect(find.textContaining('| 部件 |', findRichText: true), findsNothing);

    // 本机路径变成可点击的小泡泡（Tooltip 带完整路径）。
    expect(
      find.byTooltip(r'打开 D:\Lunac\temp\transStorage\npc-catalog\evelyn\a.glb'),
      findsOneWidget,
    );
  });

  testWidgets('clicking a URL hands it to the preview callback', (
    tester,
  ) async {
    String? opened;
    await tester.pumpWidget(
      _wrap(
        'POST https://api.example.com/v1/chat/completions 返回 401',
        onOpenUrl: (url) => opened = url,
      ),
    );
    await tester.pump();
    // 字号放大后正文可能换行，点 RichText 中心不一定落在链接上 ⇒ 精确点链接内部。
    await tester.tapAt(
      _positionOf(
        tester,
        'https://api.example.com/v1/chat/completions',
        offsetInNeedle: 8,
      ),
    );
    await tester.pump();
    expect(opened, 'https://api.example.com/v1/chat/completions');
  });

  // ── CMD-124A：正文排版 / 文件路径胶囊 ─────────────────────────────

  testWidgets('正文 14.5 / 行高 1.35，加粗是 w700 且与正文同色', (tester) async {
    await tester.pumpWidget(_wrap('**重点**\n\n第二段'));
    await tester.pump();

    final bold = _spanOf(tester, '重点');
    expect(bold.style!.fontSize, 14.5);
    expect(bold.style!.height, 1.35);
    expect(bold.style!.height, lessThanOrEqualTo(1.4));
    expect(bold.style!.fontWeight, FontWeight.w700);
    expect(bold.style!.color, LunacColors.text);

    final body = _spanOf(tester, '第二段');
    expect(body.style!.fontSize, 14.5);
    expect(body.style!.height, lessThanOrEqualTo(1.4));
    // 正文不压暗：满亮度文字色。
    expect(body.style!.color, LunacColors.text);
    expect(body.style!.color!.a, 1.0);

    // 标题按比例放大：H1 20 / H2 17 / H3 15.5。
    await tester.pumpWidget(_wrap('# 一级\n\n## 二级\n\n### 三级'));
    await tester.pump();
    expect(_spanOf(tester, '一级').style!.fontSize, 20);
    expect(_spanOf(tester, '二级').style!.fontSize, 17);
    expect(_spanOf(tester, '三级').style!.fontSize, 15.5);
  });

  test('文件路径与函数符号分成两种行内类型', () {
    expect(looksLikeInlineFilePath('app-flutter/rust/src/pet.rs'), isTrue);
    expect(looksLikeInlineFilePath('src/theme.dart'), isTrue);
    expect(looksLikeInlineFilePath('lib\\search\\chat_markdown.dart'), isTrue);
    expect(looksLikeInlineFilePath('resumeEnabledHotkeys()'), isFalse);
    expect(looksLikeInlineFilePath('SetWorkspace'), isFalse);
    expect(looksLikeInlineFilePath('flutter analyze --no-pub'), isFalse);

    final tokens = parseChatInline(
      '改了 `app-flutter/rust/src/pet.rs` 里的 '
      '`resumeEnabledHotkeys()`，顺便看 `theme.dart`。',
    );
    expect(
      tokens.any(
        (t) => t.kind == ChatInlineKind.filePath && t.text == 'app-flutter/rust/src/pet.rs',
      ),
      isTrue,
    );
    expect(
      tokens.any(
        (t) => t.kind == ChatInlineKind.code && t.text == 'resumeEnabledHotkeys()',
      ),
      isTrue,
    );
    expect(
      tokens.any((t) => t.kind == ChatInlineKind.filePath && t.text == 'theme.dart'),
      isTrue,
    );
  });

  testWidgets('文件路径胶囊点一下就交给预览区，样式与普通代码不同', (tester) async {
    final opened = <String>[];
    await tester.pumpWidget(
      _wrap(
        '改了 `app-flutter/rust/src/pet.rs` 里的 `resumeEnabledHotkeys()`。',
        onOpenFile: opened.add,
      ),
    );
    await tester.pump();

    final pathSpan = _spanOf(tester, 'app-flutter/rust/src/pet.rs');
    final codeSpan = _spanOf(tester, 'resumeEnabledHotkeys()');

    // 路径：主色胶囊底；代码：函数色 + 中性 tint 底 ⇒ 一眼分得开。
    expect(pathSpan.style!.color, LunacColors.accent);
    expect(pathSpan.style!.backgroundColor, isNotNull);
    expect(pathSpan.style!.backgroundColor!.a, lessThan(1.0));
    expect(codeSpan.style!.color, LunacColors.codeFunction);
    expect(codeSpan.style!.color, isNot(LunacColors.accent));
    expect(pathSpan.recognizer, isA<TapGestureRecognizer>());

    await tester.tapAt(
      _positionOf(tester, 'app-flutter/rust/src/pet.rs', offsetInNeedle: 6),
    );
    await tester.pump();
    expect(opened, ['app-flutter/rust/src/pet.rs']);

    // 没有回调时不可点（只当高亮文本），不崩。
    await tester.pumpWidget(_wrap('见 `theme.dart`'));
    await tester.pump();
    expect(_spanOf(tester, 'theme.dart').recognizer, isNull);
  });

  testWidgets('本机绝对路径泡泡优先交给 onOpenFile', (tester) async {
    final opened = <String>[];
    await tester.pumpWidget(
      _wrap(
        r'文件在 D:\Lunac\temp\transStorage\a.glb 里。',
        onOpenFile: opened.add,
      ),
    );
    await tester.pump();

    await tester.tap(
      find.byTooltip(r'打开 D:\Lunac\temp\transStorage\a.glb'),
    );
    await tester.pump();
    expect(opened, [r'D:\Lunac\temp\transStorage\a.glb']);
  });
}
