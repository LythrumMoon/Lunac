// CMD-122：预览区代码编辑器（`lib/search/code_editor.dart`）的回归测试。
//
// 覆盖三块：
//   · `codeLanguageForPath` 对 VS Code 常见语言（.go / .java / .cs / .sql / .vue /
//     .bat / Dockerfile / Makefile）的后缀识别。
//   · HTML 词法把 `<script>` 正文交给 JS 词法、`<style>` 正文交给 CSS 词法，
//     并且 `text.length == span.toPlainText().length`（光标 / 选区 1:1 对齐）。
//   · 超过 [kMaxHighlightChars] 的大文件（6 万字符含 `<script>`）走兜底路径渲染不抛异常。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/code_editor.dart';
import 'package:lunac/theme.dart';

Widget harness(CodeSyntaxController controller, {String filePath = ''}) =>
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 720,
          height: 480,
          child: LunacCodeEditor(
            controller: controller,
            filePath: filePath,
            readOnly: true,
          ),
        ),
      ),
    );

/// 取出某种 token 类型的全部原文（按出现顺序）。
List<String> tokensOf(
  String source,
  List<CodeSegment> segments,
  CodeTokenKind kind,
) => [
  for (final run in segments)
    if (run.kind == kind) source.substring(run.start, run.end),
];

void main() {
  group('codeLanguageForPath', () {
    test('.go / .java / .cs / .sql / .vue 后缀', () {
      expect(codeLanguageForPath(r'D:\repo\main.go'), 'go');
      expect(codeLanguageForPath('/repo/service/Main.java'), 'java');
      expect(codeLanguageForPath(r'C:\repo\Program.cs'), 'csharp');
      expect(codeLanguageForPath('/repo/schema.sql'), 'sql');
      expect(codeLanguageForPath('/repo/App.vue'), 'vue');
    });

    test('.bat 走 batch，Dockerfile / Makefile 靠文件名', () {
      expect(codeLanguageForPath(r'C:\repo\build.bat'), 'batch');
      expect(codeLanguageForPath('Dockerfile'), 'dockerfile');
      expect(codeLanguageForPath('dockerfile.dev'), 'dockerfile');
      expect(codeLanguageForPath('/repo/Makefile'), 'makefile');
      expect(codeLanguageForPath('notes.txt'), 'plain');
    });
  });

  group('highlightCode(html)', () {
    const source =
        '<html>\n'
        '<script>\n'
        'function demo() { var x = 1; return x; }\n'
        '</script>\n'
        '<style>\n'
        '.box { color: #fff; margin: 4px; }\n'
        '</style>\n'
        '</html>';

    final segments = highlightCode(source, 'html');

    test('<script> 正文按 JS 关键字上色', () {
      final bodyStart = source.indexOf('<script>') + '<script>'.length;
      final bodyEnd = source.indexOf('</script>');
      expect(bodyStart, greaterThan(0));
      expect(bodyEnd, greaterThan(bodyStart));

      final keywords = tokensOf(source, segments, CodeTokenKind.keyword);
      for (final word in const ['function', 'var', 'return']) {
        expect(keywords, contains(word), reason: '$word 应被识别为 JS 关键字');
      }
      // 三条关键字必须落在 `<script>` 正文区间内，而不是标签属性里。
      for (final run in segments) {
        if (run.kind != CodeTokenKind.keyword) {
          continue;
        }
        final word = source.substring(run.start, run.end);
        if (word == 'function' || word == 'var' || word == 'return') {
          expect(run.start, greaterThanOrEqualTo(bodyStart));
          expect(run.end, lessThanOrEqualTo(bodyEnd));
        }
      }
    });

    test('<style> 正文按 CSS 词法上色', () {
      final styleStart = source.indexOf('<style>') + '<style>'.length;
      final styleEnd = source.indexOf('</style>');
      expect(styleEnd, greaterThan(styleStart));

      // CSS 的 `属性名:` 走 function 色，数字带单位走 number 色。
      final functions = tokensOf(source, segments, CodeTokenKind.function);
      final numbers = tokensOf(source, segments, CodeTokenKind.number);
      expect(functions, contains('color'));
      expect(functions, contains('margin'));
      expect(numbers, contains('4px'));
    });

    test('区间互不重叠、升序，且都落在文本内', () {
      var last = 0;
      for (final run in segments) {
        expect(run.start, greaterThanOrEqualTo(last));
        expect(run.end, greaterThan(run.start));
        expect(run.end, lessThanOrEqualTo(source.length));
        last = run.end;
      }
    });

    testWidgets('buildTextSpan 保持 1:1 长度对齐', (tester) async {
      final controller = CodeSyntaxController(
        text: source,
        filePath: 'page.html',
      );
      await tester.pumpWidget(harness(controller, filePath: 'page.html'));
      await tester.pump();

      final context = tester.element(find.byType(TextField));
      final span = controller.buildTextSpan(
        context: context,
        style: const TextStyle(),
        withComposing: false,
      );
      expect(span.toPlainText(), source);
      expect(span.toPlainText().length, source.length);
      expect(controller.text.length, span.toPlainText().length);
      expect(tester.takeException(), isNull);

      await tester.pumpWidget(const SizedBox.shrink());
      controller.dispose();
    });
  });

  group('LunacCodeEditor 大文件', () {
    String buildHugeHtml() {
      final buffer = StringBuffer('<html>\n<head>\n<script>\n');
      var index = 0;
      while (buffer.length < 60000) {
        buffer.writeln('function f$index() { var v = $index; return v; }');
        index++;
      }
      buffer.write('</script>\n</head>\n<body><p>hello</p></body>\n</html>');
      return buffer.toString();
    }

    testWidgets('6 万字符 .html 走虚拟化视图且 JS 关键字仍上色', (tester) async {
      final source = buildHugeHtml();
      expect(source.length, greaterThan(kMaxHighlightChars));

      final controller = CodeSyntaxController(
        text: source,
        filePath: 'huge.html',
      );
      await tester.pumpWidget(harness(controller, filePath: 'huge.html'));
      await tester.pump();

      // 整段 span 路径仍然不逐 token 着色（大文件不重建全量片段）。
      expect(controller.segments, isEmpty);

      // 走的必须是虚拟化视图：ListView.builder + SelectionArea，没有 TextField。
      expect(find.byType(ListView), findsOneWidget);
      expect(find.byType(SelectionArea), findsOneWidget);
      expect(find.byType(TextField), findsNothing);

      // 可见行里的 JS 关键字拿到了非默认颜色（`Text.rich` 会把 span 再包一层，
      // 所以要递归下去找叶子 span）。
      final keywords = <String, Color?>{};
      void walk(InlineSpan span) {
        if (span is! TextSpan) {
          return;
        }
        final word = span.text?.trim();
        if (word == 'function' || word == 'return') {
          keywords[word!] = span.style?.color;
        }
        for (final child in span.children ?? const <InlineSpan>[]) {
          walk(child);
        }
      }

      for (final richText in tester.widgetList<RichText>(
        find.descendant(
          of: find.byType(ListView),
          matching: find.byType(RichText),
        ),
      )) {
        walk(richText.text);
      }
      expect(keywords.keys, containsAll(const ['function', 'return']));
      final defaultColor = LunacColors.codeKeyword;
      for (final entry in keywords.entries) {
        expect(
          entry.value,
          isNotNull,
          reason: '${entry.key} 应有显式颜色',
        );
        expect(
          entry.value,
          defaultColor,
          reason: '${entry.key} 应拿到关键字色而不是默认文本色',
        );
      }
      expect(tester.takeException(), isNull);

      await tester.pumpWidget(const SizedBox.shrink());
      controller.dispose();
    });

    testWidgets('点药丸可以切到原始 TextField 再切回彩色浏览', (tester) async {
      final controller = CodeSyntaxController(
        text: buildHugeHtml(),
        filePath: 'huge.html',
      );
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: SizedBox(
              width: 720,
              height: 480,
              child: LunacCodeEditor(
                controller: controller,
                filePath: 'huge.html',
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.text('大文件彩色浏览 · 点击编辑'), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('editor-large-file-pill')));
      await tester.pumpAndSettle();
      expect(find.byType(TextField), findsOneWidget);
      expect(find.text('返回彩色浏览'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('editor-back-to-color')));
      await tester.pumpAndSettle();
      expect(find.byType(ListView), findsOneWidget);
      expect(tester.takeException(), isNull);

      await tester.pumpWidget(const SizedBox.shrink());
      controller.dispose();
    });
  });
}
