// CMD-118：Markdown 预览渲染器（`lib/search/markdown_preview_view.dart`）的回归测试。
//
// 覆盖：标题字号、引用块、任务清单图标 / 点击回写、嵌套列表缩进、行内路径代码、
// 以及点相对 `.md` 链接时的回调。
import 'package:flutter/material.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/markdown_preview_view.dart';
import 'package:lunac/theme.dart';

Widget harness(
  String text, {
  void Function(String target)? onTapLink,
  void Function(int lineIndex, bool checked)? onToggleCheckbox,
}) => MaterialApp(
  home: Scaffold(
    body: SizedBox(
      width: 640,
      height: 560,
      child: MarkdownPreviewView(
        text: text,
        onTapLink: onTapLink,
        onToggleCheckbox: onToggleCheckbox,
      ),
    ),
  ),
);

/// 取出所有行内 span（深度优先），用于断言样式。
List<TextSpan> spansOf(WidgetTester tester, Finder finder) {
  final result = <TextSpan>[];
  void walk(InlineSpan span) {
    if (span is TextSpan) {
      result.add(span);
      for (final child in span.children ?? const <InlineSpan>[]) {
        walk(child);
      }
    }
  }

  for (final widget in tester.widgetList<SelectableText>(finder)) {
    final span = widget.textSpan;
    if (span != null) {
      walk(span);
    }
  }
  return result;
}

/// 某个文本对应的行内 span（找不到时返回 null）。
TextSpan? spanWithText(WidgetTester tester, String text) {
  for (final span in spansOf(tester, find.byType(SelectableText))) {
    if (span.text == text) {
      return span;
    }
  }
  return null;
}

void main() {
  testWidgets('标题按 # / ## 分级：21px 粗体 / 17px 粗体', (tester) async {
    await tester.pumpWidget(harness('# 一级标题\n\n## 二级标题\n\n### 三级标题'));

    final h1 = spanWithText(tester, '一级标题');
    final h2 = spanWithText(tester, '二级标题');
    final h3 = spanWithText(tester, '三级标题');
    expect(h1, isNotNull);
    expect(h2, isNotNull);
    expect(h3, isNotNull);
    expect(h1!.style!.fontSize, 21);
    expect(h1.style!.fontWeight, FontWeight.w700);
    expect(h2!.style!.fontSize, 17);
    expect(h2.style!.fontWeight, FontWeight.w700);
    expect(h3!.style!.fontSize, 14.5);
    expect(tester.takeException(), isNull);
  });

  testWidgets('引用块合并连续 > 行，正文 13px 且读得出来', (tester) async {
    await tester.pumpWidget(harness('> 第一行引用\n> 第二行引用\n\n正文段落'));

    final quote = spanWithText(tester, '第一行引用\n第二行引用');
    expect(quote, isNotNull, reason: '连续的 > 行要合并成一块');
    expect(quote!.style!.fontSize, 13);
    expect(spanWithText(tester, '正文段落')!.style!.fontSize, 13.5);
  });

  testWidgets('任务清单：勾选 / 未勾选图标不同，点击回传行号与目标态', (tester) async {
    final toggles = <String>[];
    await tester.pumpWidget(
      harness(
        '- [x] 已完成的项\n- [ ] 未完成的项\n',
        onToggleCheckbox: (lineIndex, checked) {
          toggles.add('$lineIndex:$checked');
        },
      ),
    );

    expect(find.byIcon(Icons.check_circle_outline), findsOneWidget);
    expect(find.byIcon(Icons.radio_button_unchecked), findsOneWidget);

    await tester.tap(find.byIcon(Icons.check_circle_outline));
    await tester.pump();
    await tester.tap(find.byIcon(Icons.radio_button_unchecked));
    await tester.pump();
    expect(toggles, ['0:false', '1:true']);
  });

  testWidgets('不可编辑时复选框点击不回写（没有回调就不放热区）', (tester) async {
    await tester.pumpWidget(harness('- [ ] 只读项\n'));
    await tester.tap(find.byIcon(Icons.radio_button_unchecked));
    await tester.pump();
    expect(tester.takeException(), isNull, reason: '只读预览点了也不能崩');
  });

  testWidgets('嵌套列表：子项按 indentLevel * 18 向右缩进', (tester) async {
    await tester.pumpWidget(
      harness('- 一级项\n  - 二级项\n    - 三级项\n\n1. 有序一\n2. 有序二'),
    );

    final first = tester.getTopLeft(find.text('一级项', findRichText: true));
    final second = tester.getTopLeft(find.text('二级项', findRichText: true));
    final third = tester.getTopLeft(find.text('三级项', findRichText: true));
    expect(second.dx - first.dx, moreOrLessEquals(18, epsilon: 0.5));
    expect(third.dx - second.dx, moreOrLessEquals(18, epsilon: 0.5));
    // 有序列表的序号原样显示。
    expect(spanWithText(tester, '2.') ?? spanWithText(tester, '有序二'), isNotNull);
    expect(find.text('2.', findRichText: true), findsOneWidget);
  });

  testWidgets('行内代码：普通代码用暗底，像文件路径的代码换成强调色', (tester) async {
    await tester.pumpWidget(
      harness('改 `pubspec.yaml` 和 `lib/search/a.dart` 两处'),
    );

    final plain = spanWithText(tester, 'pubspec.yaml');
    final path = spanWithText(tester, 'lib/search/a.dart');
    expect(plain, isNotNull);
    expect(path, isNotNull);
    expect(plain!.style!.fontFamily, 'Consolas');
    expect(path!.style!.fontFamily, 'Consolas');
    expect(
      path.style!.color,
      LunacColors.accent,
      reason: '文件路径要亮一档，扫读时才挑得出来',
    );
    expect(plain.style!.color, isNot(LunacColors.accent));
  });

  testWidgets('相对 .md 链接可点，回调收到原始目标', (tester) async {
    final tapped = <String>[];
    await tester.pumpWidget(
      harness('[设计文档](docs/design.md)\n\n[外站](https://example.com)', onTapLink: tapped.add),
    );

    // 链接 span 必须挂上 TapGestureRecognizer（可点），颜色是强调色 + 下划线。
    final docLink = spanWithText(tester, '设计文档');
    expect(docLink, isNotNull);
    expect(docLink!.recognizer, isA<TapGestureRecognizer>());
    expect(docLink.style!.color, LunacColors.accent);
    expect(docLink.style!.decoration, TextDecoration.underline);

    // 真点第一段（链接占满整段）：命中识别器，回调拿到原始目标。
    final first = tester.getTopLeft(find.byType(SelectableText).first);
    await tester.tapAt(first + const Offset(12, 9));
    await tester.pump();
    expect(tapped, ['docs/design.md']);

    final second = tester.getTopLeft(find.byType(SelectableText).at(1));
    await tester.tapAt(second + const Offset(8, 9));
    await tester.pump();
    expect(tapped, ['docs/design.md', 'https://example.com']);
  });

  testWidgets('围栏代码块保留原样文本，表格按行渲染', (tester) async {
    await tester.pumpWidget(
      harness('```dart\nvoid main() {}\n```\n\n| 名字 | 值 |\n| --- | --- |\n| a | 1 |'),
    );

    expect(find.text('void main() {}'), findsOneWidget);
    expect(find.text('dart'), findsOneWidget);
    for (final cell in const ['名字', '值', 'a', '1']) {
      expect(
        spanWithText(tester, cell),
        isNotNull,
        reason: '表格单元格 $cell 应该渲染出来',
      );
    }
  });
}
