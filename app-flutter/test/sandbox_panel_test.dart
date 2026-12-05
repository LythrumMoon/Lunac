// CMD-065 / CMD-066：Route A 内嵌预览区的回归测试。
//
// 覆盖：
//   · `embedded: true` 时没有任何最小化 / 置顶 / 关窗键（整个 AI 窗只保留聊天侧那组）；
//   · Windows 路径去重（大小写 + `/` vs `\`）不会给同一个文件开两个标签；
//   · 1 MiB 截断停在多字节 UTF-8 中间时不会把正常文本误判成二进制；
//   · VS Code Dark+ 语法高亮（Dart / Rust / JSON / Python）字符 1:1 保留；
//   · 可编辑预览 + 「保存」按钮（位于「打开」左侧）与脏标记；
//   · Trae 风格改动审阅条（处数 / 跳转 / 编辑-Diff 切换 / 撤销还原）；
//   · `embedded: true` 下底部终端可展开、收起。
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/agent.dart';
import 'package:lunac/platform/change_review.dart';
import 'package:lunac/platform/chat_history.dart';
import 'package:lunac/platform/sandbox.dart';
import 'package:lunac/search/code_editor.dart';
import 'package:lunac/search/sandbox_panel.dart';
import 'package:lunac/search/side_chat.dart';
import 'package:lunac/search/terminal_panel.dart';
import 'package:lunac/widgets/lunac_controls.dart';

/// 一个不碰 FFI 的内嵌预览面板（数据源全部注入）。
Widget embeddedHarness(
  SandboxController controller, {
  VoidCallback? onClose,
  bool readOnly = false,
  SandboxFile? Function(String path)? loadFile,
  SandboxDirListing? Function(String rel)? loadDir,
  SandboxListing Function()? loadListing,
  ChangeDiff? Function(String path)? loadChangeDiff,
  bool Function(String path, String content)? saveFile,
  bool Function(String path)? revertChangeFile,
  String? Function(String key)? loadLayout,
  void Function(String key, String value)? saveLayout,
  Widget? sideChat,
  bool aiBusy = false,
  Future<String?> Function(String? path)? applyWorkspace,
  Future<String?> Function()? pickWorkspace,
}) => MaterialApp(
  home: Scaffold(
    body: SizedBox(
      width: 720,
      height: 560,
      child: SandboxPanel(
        embedded: true,
        controller: controller,
        onClose: onClose ?? () {},
        aiBusy: aiBusy,
        sideChatBuilder: sideChat == null ? null : () => sideChat,
        applyWorkspace: applyWorkspace,
        pickWorkspace: pickWorkspace,
        loadStatus: () => SandboxStatus(path: r'C:\ws', readOnly: readOnly),
        loadListing: loadListing ?? () => const SandboxListing(
          path: r'C:\ws',
          entries: [
            SandboxEntry(
              path: 'notes/a.dart',
              name: 'a.dart',
              isDir: false,
              size: 12,
              modifiedMs: 0,
            ),
          ],
        ),
        loadDir: loadDir,
        loadFile: (path) => loadFile?.call(path) ?? SandboxFile(
          ok: true,
          kind: 'text',
          path: path,
          name: path.split(RegExp(r'[\\/]')).last,
          text: 'hello',
        ),
        pullTabs: () => const [],
        loadChangeDiff: loadChangeDiff ?? (_) => null,
        saveFile: saveFile,
        revertChangeFile: revertChangeFile,
        loadLayout: loadLayout,
        saveLayout: saveLayout,
      ),
    ),
  ),
);

void main() {
  test('normalizePathKey：大小写不敏感 + 斜杠统一', () {
    expect(
      normalizePathKey(r'C:\Work\Src\A.Dart'),
      normalizePathKey('c:/work/src/a.dart'),
    );
    expect(normalizePathKey(r'D:\X'), normalizePathKey(r'd:\x'));
  });

  test('1 MiB 截断停在 UTF-8 多字节中间：裁掉残序列后仍是文本，不误判 binary', () {
    final dir = Directory.systemTemp.createTempSync('lunac_utf8_');
    try {
      final file = File('${dir.path}${Platform.pathSeparator}big.txt');
      // 'aaaa' + '中'(E4 B8 AD) + 'b'；按 6 字节截断，正好停在 0xB8 后续字节。
      file.writeAsBytesSync(<int>[
        0x61,
        0x61,
        0x61,
        0x61,
        0xE4,
        0xB8,
        0xAD,
        0x62,
      ]);
      final preview = readAbsolutePreviewFile(file.path, capBytes: 6);
      expect(preview.ok, isTrue);
      expect(preview.kind, 'text', reason: '截断在字符中间不能标成二进制');
      expect(preview.truncated, isTrue);
      expect(preview.text, 'aaaa');

      // 完整读取同一文件时中文照常解出来。
      final whole = readAbsolutePreviewFile(file.path);
      expect(whole.kind, 'text');
      expect(whole.text, 'aaaa中b');
    } finally {
      dir.deleteSync(recursive: true);
    }
  });

  test('trimIncompleteUtf8 只裁末尾不完整的那一段', () {
    final complete = utf8.encode('你好');
    expect(trimIncompleteUtf8(complete), complete);

    final cut = <int>[...utf8.encode('你'), 0xE5, 0xA5]; // '好' 的前两字节
    expect(utf8.decode(trimIncompleteUtf8(cut)), '你');
  });

  testWidgets('embedded 预览不画最小化 / 置顶 / 关窗键', (tester) async {
    final controller = SandboxController();
    await tester.pumpWidget(embeddedHarness(controller));
    await tester.pump();

    expect(find.byIcon(Icons.push_pin), findsNothing);
    expect(find.byIcon(Icons.push_pin_outlined), findsNothing);
    expect(find.byIcon(Icons.remove), findsNothing);
    // 内嵌模式也不画独立的「返回」关窗键。
    expect(find.byIcon(Icons.arrow_back), findsNothing);
    // 面板本身确实在：工作区标签常驻。
    expect(find.text('工作区'), findsWidgets);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('同一 Windows 文件的大小写 / 斜杠变体只开一个标签', (tester) async {
    final dir = Directory.systemTemp.createTempSync('lunac_tabs_');
    try {
      final file = File('${dir.path}${Platform.pathSeparator}A.TXT');
      file.writeAsStringSync('hello');

      final controller = SandboxController();
      await tester.pumpWidget(embeddedHarness(controller));
      await tester.pump();

      final upper = file.path.replaceAll('/', r'\');
      final lower = upper.toLowerCase().replaceAll(r'\', '/');
      controller.openFile(upper);
      await tester.pump();
      controller.openFile(lower);
      await tester.pump();

      // 工作区 + 这一个文件 = 2 个标签（修复前会是 3 个）。
      expect(sandboxTabCount(controller), 2);

      await tester.pumpWidget(const SizedBox.shrink());
    } finally {
      dir.deleteSync(recursive: true);
    }
  });

  // CMD-130A：没有 diff 快照时 Preview 必须**照常显示文件**，只加一条非阻断横幅。
  // 修复前的守卫是 `hasFile && (diff == null || diff.error.isEmpty)` —— 恰恰把
  // 「有 error 文案」这种最常见的情况挡在门外，用户看到的是满屏报错。
  testWidgets('快照缺失时仍然渲染文件视图，不弹拦截错误页', (tester) async {
    // 绝对路径走 `readAbsolutePreviewFile`（真读盘）：用一份真实临时文件。
    final dir = Directory.systemTemp.createTempSync('lunac_nosnap_');
    try {
      final file = File(
        '${dir.path}${Platform.pathSeparator}harness.rs',
      );
      file.writeAsStringSync('fn main() {}\n');

      final controller = SandboxController();
      await tester.pumpWidget(
        embeddedHarness(
          controller,
          // Rust 侧 `no_snapshot` 的真实形状：ok=false + 中性文案。
          loadChangeDiff: (_) => const ChangeDiff(
            ok: false,
            error: '暂无本次会话改动快照',
          ),
        ),
      );
      await tester.pump();

      controller.openChange(file.path);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));

      // 文件正文在：不是空白、不是错误页。
      expect(find.textContaining('fn main()'), findsWidgets, reason: '必须显示文件内容');
      // 非阻断横幅在。
      expect(
        find.byKey(const ValueKey('change-snapshot-missing')),
        findsOneWidget,
        reason: '提示降级为一条横幅，不占据整屏',
      );
      expect(find.textContaining('当前以文件视图展示'), findsOneWidget);
      expect(find.text('没有改动快照'), findsNothing);

      await tester.pumpWidget(const SizedBox.shrink());
    } finally {
      dir.deleteSync(recursive: true);
    }
  });

  testWidgets('CodeSyntaxController：四种语言上色且字符 1:1 保留', (tester) async {
    await tester.pumpWidget(const MaterialApp(home: Text('ctx')));
    final context = tester.element(find.text('ctx'));

    const cases = <String, String>{
      'a.dart': 'void main() { final n = 42; // note\n  print("ok"); }',
      'a.rs': 'fn main() { let x: u32 = 7; /* note */ println!("hi"); }',
      'a.json': '{"name": "lunac", "count": 3, "ok": true}',
      'a.py': 'def run(x):\n    # note\n    return "v" if x else None\n',
    };
    for (final entry in cases.entries) {
      final controller = CodeSyntaxController(
        text: entry.value,
        filePath: entry.key,
      );
      final span = controller.buildTextSpan(
        context: context,
        style: const TextStyle(),
        withComposing: false,
      );
      expect(span.toPlainText(), entry.value, reason: entry.key);
      expect(
        span.toPlainText().length,
        entry.value.length,
        reason: '${entry.key} 光标 / 选区偏移必须 1:1',
      );
      final colored = span.children!
          .whereType<TextSpan>()
          .where((child) => child.style?.color != null)
          .toList();
      expect(colored, isNotEmpty, reason: '${entry.key} 至少要有彩色 token');
      final colors = colored.map((child) => child.style!.color).toSet();
      expect(colors.length, greaterThanOrEqualTo(2), reason: entry.key);
    }
  });

  testWidgets('编辑文件标记未保存；「保存」在「打开」左侧且保存后清除脏态', (
    tester,
  ) async {
    final controller = SandboxController();
    String? savedPath;
    String? savedText;
    var saveCalls = 0;
    await tester.pumpWidget(
      embeddedHarness(
        controller,
        loadFile: (path) => SandboxFile(
          ok: true,
          kind: 'text',
          path: path,
          name: 'a.dart',
          size: 14,
          text: 'void old() {}',
        ),
        saveFile: (path, content) {
          saveCalls++;
          savedPath = path;
          savedText = content;
          return true;
        },
      ),
    );
    await tester.pump();
    controller.openFile('notes/a.dart');
    await tester.pump();

    expect(find.byType(LunacCodeEditor), findsOneWidget);
    final clean = tester.widget<LunacButton>(
      find.byKey(const ValueKey('preview-save-btn')),
    );
    expect(clean.onPressed, isNull, reason: '未修改时「保存」应禁用');

    await tester.enterText(
      find.byType(TextField),
      'void main() { print(1); }',
    );
    await tester.pump();

    final dirty = tester.widget<LunacButton>(
      find.byKey(const ValueKey('preview-save-btn')),
    );
    expect(dirty.onPressed, isNotNull, reason: '有修改时「保存」应可用');
    final saveX = tester
        .getCenter(find.byKey(const ValueKey('preview-save-btn')))
        .dx;
    final openX = tester
        .getCenter(find.widgetWithText(LunacButton, '打开'))
        .dx;
    expect(saveX, lessThan(openX), reason: '「保存」必须在「打开」左边');

    await tester.tap(find.byKey(const ValueKey('preview-save-btn')));
    await tester.pump();

    expect(saveCalls, 1);
    expect(savedPath, 'notes/a.dart');
    expect(savedText, 'void main() { print(1); }');
    final saved = tester.widget<LunacButton>(
      find.byKey(const ValueKey('preview-save-btn')),
    );
    expect(saved.onPressed, isNull, reason: '保存后应清除脏态');
  });

  testWidgets('Trae 审阅条：处数 / 跳转 / 编辑-Diff / 撤销还原', (tester) async {
    final dir = Directory.systemTemp.createTempSync('lunac_review_');
    try {
      final file = File('${dir.path}${Platform.pathSeparator}a.dart')
        ..writeAsStringSync('void old() {}\n');
      final controller = SandboxController();
      String? revertedPath;
      await tester.pumpWidget(
        embeddedHarness(
          controller,
          loadChangeDiff: (_) => const ChangeDiff(
            ok: true,
            added: 3,
            removed: 2,
            lines: [
              ChangeDiffLine(kind: 'same', text: 'void main() {'),
              ChangeDiffLine(kind: 'add', text: '  print(1);'),
              ChangeDiffLine(kind: 'add', text: '  print(2);'),
              ChangeDiffLine(kind: 'same', text: ''),
              ChangeDiffLine(kind: 'del', text: '  old();'),
              ChangeDiffLine(kind: 'del', text: '  older();'),
              ChangeDiffLine(kind: 'same', text: '}'),
            ],
          ),
          loadFile: (path) => SandboxFile(
            ok: true,
            kind: 'text',
            path: path,
            name: 'a.dart',
            text: 'void old() {}\n',
          ),
          revertChangeFile: (path) {
            revertedPath = path;
            return true;
          },
        ),
      );
      await tester.pump();
      controller.openChange(file.path);
      await tester.pump();

      expect(find.byKey(const ValueKey('trae-review-bar')), findsOneWidget);
      expect(find.text('AI 改动 2 处（+3 / -2）'), findsOneWidget);
      expect(find.text('1 / 2'), findsOneWidget);

      await tester.tap(find.byTooltip('下一处改动'));
      await tester.pump();
      expect(find.text('2 / 2'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('preview-mode-edit')));
      await tester.pump();
      expect(find.byType(LunacCodeEditor), findsOneWidget);
      expect(find.text('+  print(1);'), findsNothing);

      await tester.tap(find.byKey(const ValueKey('preview-mode-diff')));
      await tester.pump();
      expect(find.text('+  print(1);'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('trae-revert-btn')));
      await tester.pump();
      expect(revertedPath, file.path);
      expect(find.byKey(const ValueKey('trae-review-bar')), findsNothing);
    } finally {
      dir.deleteSync(recursive: true);
    }
  });

  testWidgets('embedded 底部终端可展开 / 收起', (tester) async {
    final controller = SandboxController();
    await tester.pumpWidget(embeddedHarness(controller));
    await tester.pump();
    expect(find.byType(TerminalView), findsNothing);

    await tester.tap(find.byKey(const ValueKey('preview-menu-terminal')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('展开底部终端（Ctrl+`）'));
    // CMD-109：菜单关闭后按钮要从锁展开态收回（180ms），等它走完再看文案。
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(TerminalView), findsOneWidget);
    expect(find.text('终端'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('preview-menu-terminal')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('收起底部终端（Ctrl+`）'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.text('终端'), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-070B：AI 改动 / 全部文件双档 + 单层懒加载 ────────────────

  testWidgets('项目工作区默认 AI 改动（带 +/− 徽标），全部文件逐层懒加载', (tester) async {
    final requested = <String>[];
    final rootEntries = <SandboxEntry>[
      const SandboxEntry(
        path: 'src',
        name: 'src',
        isDir: true,
        size: 0,
        modifiedMs: 0,
      ),
      for (var i = 0; i < 2105; i++)
        SandboxEntry(
          path: 'f$i.txt',
          name: 'f$i.txt',
          isDir: false,
          size: i,
          modifiedMs: 0,
        ),
    ];
    SandboxDirListing listing(String rel, List<SandboxEntry> entries) =>
        SandboxDirListing(
          ok: true,
          path: r'C:\ws',
          rel: rel,
          readOnly: true,
          entries: entries,
        );

    final controller = SandboxController();
    await tester.pumpWidget(
      embeddedHarness(
        controller,
        readOnly: true,
        loadDir: (rel) {
          requested.add(rel);
          if (rel.isEmpty) {
            return listing('', rootEntries);
          }
          if (rel == 'src') {
            return listing('src', const [
              SandboxEntry(
                path: 'src/nested.dart',
                name: 'nested.dart',
                isDir: false,
                size: 5,
                modifiedMs: 0,
              ),
            ]);
          }
          return listing(rel, const []);
        },
        loadChangeDiff: (_) => const ChangeDiff(
          ok: true,
          existed: true,
          added: 3,
          removed: 2,
          lines: [
            ChangeDiffLine(kind: 'same', text: 'void main() {'),
            ChangeDiffLine(kind: 'add', text: '  print(1);'),
          ],
        ),
      ),
    );
    await tester.pump();

    // 默认视图：项目工作区 → `AI 改动`。
    expect(find.text('AI 改动'), findsOneWidget);
    expect(find.text('全部文件'), findsOneWidget);
    expect(find.text('AI 还没有改动文件\n通过 Write / Edit / 命令产生的改动会出现在这里'), findsOneWidget);

    controller.openChange(r'C:\ws\src\a.dart');
    await tester.pump();

    final row = find.byKey(const ValueKey(r'ai-change-C:\ws\src\a.dart'));
    expect(row, findsOneWidget);
    expect(find.text('+3'), findsOneWidget);
    expect(find.text('/ -2'), findsOneWidget);
    expect(find.text('src/a.dart'), findsOneWidget, reason: '显示工作区相对路径');
    expect(find.text('f0.txt'), findsNothing, reason: 'AI 改动不混入全部文件');

    // 切到全部文件：只加载根这一层，展开 src 才取下一层。
    await tester.tap(find.text('全部文件'));
    await tester.pump();
    expect(requested, contains(''));
    expect(requested, isNot(contains('src')), reason: '未展开不取子目录');
    expect(find.text('f0.txt'), findsOneWidget);

    await tester.tap(find.text('src'));
    await tester.pump();
    expect(requested, contains('src'));
    expect(find.text('nested.dart'), findsOneWidget);

    // 2105 个文件 + src 目录都进入单层缓存（旧实现 2000 条封顶会丢掉后面的条目）。
    expect(sandboxDirEntryCount(controller, ''), 2106);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-070B：预览尺寸落盘 / 恢复 ────────────────────────────────

  testWidgets('终端高度从 ai 布局存储恢复，拖动后立刻回写', (tester) async {
    final store = <String, String>{
      'preview-explorer-width': '240',
      'terminal-height': '300',
    };
    final controller = SandboxController();
    await tester.pumpWidget(
      embeddedHarness(
        controller,
        loadLayout: (key) => store[key],
        saveLayout: (key, value) => store[key] = value,
      ),
    );
    await tester.pump();

    expect(sandboxTerminalHeight(controller), 300);

    await tester.tap(find.byKey(const ValueKey('preview-menu-terminal')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('展开底部终端（Ctrl+`）'));
    await tester.pump();
    expect(find.byType(TerminalView), findsOneWidget);

    await tester.drag(
      find.byKey(const ValueKey('terminal-splitter')),
      const Offset(0, -40),
    );
    await tester.pump();

    expect(sandboxTerminalHeight(controller), 340);
    expect(store['terminal-height'], '340');

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('多标签终端：新开 / 切换 / 关闭互不串会话', (tester) async {
    final started = <String>[];
    final stopped = <String>[];
    final written = <String>[];

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 700,
            height: 260,
            child: TerminalView(
              startSession: (id, cwd) {
                started.add(id);
                return TerminalSessionStart(
                  ok: true,
                  id: id,
                  mode: 'pipes',
                );
              },
              readSession: (id) => TerminalSessionChunk(
                ok: true,
                id: id,
                alive: true,
                mode: 'pipes',
              ),
              writeSession: (id, data) {
                written.add('$id:$data');
                return true;
              },
              stopSession: (id) {
                stopped.add(id);
                return true;
              },
              pollInterval: const Duration(days: 1),
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(started, ['default']);
    expect(find.text('终端 1'), findsOneWidget);
    // CMD-074：标签只显示终端名，不再挂 PS / CMD 与 管道 / ConPTY 徽标。
    expect(find.text('管道'), findsNothing);
    expect(find.text('PS'), findsNothing);
    expect(find.text('CMD'), findsNothing);

    await tester.tap(find.byKey(const ValueKey('terminal-new-tab')));
    await tester.pump();
    expect(started.length, 2);
    expect(find.text('终端 2'), findsOneWidget, reason: '新标签自动激活');

    await tester.tap(find.text('终端 1'));
    await tester.pump();
    await tester.enterText(find.byType(TextField), 'dir');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    expect(written.last, startsWith('default:'), reason: '输入写回当前标签的会话');

    await tester.tap(find.byKey(const ValueKey('terminal-close-default')));
    await tester.pump();
    expect(stopped, ['default']);
    expect(find.text('终端 1'), findsNothing);
    expect(find.text('终端 2'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-073：审阅 JSON / 并排 Diff / 分组菜单 / 侧对话 / 二进制兜底 ──

  test('ChangeDiff.fromJson 解析 modifiedMs / oldLine / newLine（snake + camel）', () {
    final snake = ChangeDiff.fromJson({
      'ok': true,
      'added': 1,
      'removed': 1,
      'modified_ms': 1712345678000,
      'lines': [
        {'kind': 'same', 'text': 'a', 'old_line': 1, 'new_line': 1},
        {'kind': 'del', 'text': 'b', 'old_line': 2, 'new_line': null},
        {'kind': 'add', 'text': 'c', 'old_line': null, 'new_line': 2},
      ],
    });
    expect(snake, isNotNull);
    expect(snake!.modifiedMs, 1712345678000);
    expect(snake.lines[1].oldLine, 2);
    expect(snake.lines[1].newLine, isNull);
    expect(snake.lines[2].oldLine, isNull);
    expect(snake.lines[2].newLine, 2);

    final camel = ChangeDiff.fromJson({
      'ok': true,
      'modifiedMs': 42,
      'lines': [
        {'kind': 'add', 'text': 'x', 'newLine': 7},
      ],
    });
    expect(camel!.modifiedMs, 42);
    expect(camel.lines.single.newLine, 7);
  });

  testWidgets('改动标签默认并排 Diff：左右行号对齐，可切统一 / 编辑', (tester) async {
    final dir = Directory.systemTemp.createTempSync('lunac_split_');
    try {
      final file = File('${dir.path}${Platform.pathSeparator}a.dart')
        ..writeAsStringSync('old\n');
      final controller = SandboxController();
      await tester.pumpWidget(
        embeddedHarness(
          controller,
          loadChangeDiff: (_) => const ChangeDiff(
            ok: true,
            added: 1,
            removed: 1,
            modifiedMs: 99,
            lines: [
              ChangeDiffLine(kind: 'same', text: 'keep', oldLine: 1, newLine: 1),
              ChangeDiffLine(kind: 'del', text: 'old', oldLine: 2, newLine: null),
              ChangeDiffLine(kind: 'add', text: 'fresh', oldLine: null, newLine: 2),
            ],
          ),
        ),
      );
      await tester.pump();
      controller.openChange(file.path);
      await tester.pump();

      expect(find.byKey(const ValueKey('diff-split-view')), findsOneWidget);
      expect(find.text('原文件'), findsOneWidget);
      expect(find.text('现文件'), findsOneWidget);
      expect(find.text('old'), findsOneWidget);
      expect(find.text('fresh'), findsOneWidget);
      final oldX = tester.getTopLeft(find.text('old')).dx;
      final freshX = tester.getTopLeft(find.text('fresh')).dx;
      expect(oldX, lessThan(freshX), reason: '原文件在左、现文件在右');

      await tester.tap(find.byKey(const ValueKey('preview-mode-diff')));
      await tester.pump();
      expect(find.byKey(const ValueKey('diff-split-view')), findsNothing);
      expect(find.text('+fresh'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('preview-mode-edit')));
      await tester.pump();
      expect(find.byType(LunacCodeEditor), findsOneWidget);
    } finally {
      dir.deleteSync(recursive: true);
    }
  });

  testWidgets('顶栏 4 组 Icon 菜单齐全；文件菜单含查找 / 替换 / 资源管理器', (tester) async {
    final controller = SandboxController();
    await tester.pumpWidget(embeddedHarness(controller));
    await tester.pump();

    for (final key in const [
      'preview-menu-file',
      'preview-menu-terminal',
      'preview-menu-session',
      'preview-sidebar-toggle',
    ]) {
      expect(find.byKey(ValueKey(key)), findsOneWidget, reason: key);
    }

    await tester.tap(find.byKey(const ValueKey('preview-menu-file')));
    await tester.pumpAndSettle();
    expect(find.text('查找（Ctrl+F）'), findsOneWidget);
    expect(find.text('查找并替换（Ctrl+H）'), findsOneWidget);
    expect(find.text('在资源管理器中打开工作区'), findsOneWidget);
    // 关掉菜单，避免影响后续用例的 teardown。
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();
  });

  testWidgets('4 组菜单独占顶栏；标签行零按钮（不再重复）', (tester) async {
    final controller = SandboxController();
    await tester.pumpWidget(embeddedHarness(controller));
    await tester.pump();

    final bar = find.byKey(const ValueKey('preview-action-bar'));
    final tabBar = find.byKey(const ValueKey('preview-tab-bar'));
    expect(bar, findsOneWidget);
    expect(tabBar, findsOneWidget);

    for (final key in const [
      'preview-menu-file',
      'preview-menu-terminal',
      'preview-menu-session',
      'preview-sidebar-toggle',
    ]) {
      expect(
        find.descendant(of: bar, matching: find.byKey(ValueKey(key))),
        findsOneWidget,
        reason: '$key 应在顶栏',
      );
      expect(
        find.descendant(of: tabBar, matching: find.byKey(ValueKey(key))),
        findsNothing,
        reason: '$key 不该留在标签行',
      );
    }

    // 标签行右侧不再有任何按钮。
    expect(
      find.descendant(of: tabBar, matching: find.byType(IconButton)),
      findsNothing,
    );
    expect(
      find.descendant(
        of: tabBar,
        matching: find.byType(PopupMenuButton<String>),
      ),
      findsNothing,
    );

    // 旧的 3 个图标已由 4 组菜单取代。
    expect(find.byTooltip('刷新'), findsNothing);
    expect(find.byTooltip('后台计算机使用会话'), findsNothing);
    expect(find.byTooltip('打开工作区目录'), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('会话菜单不再提供「打开侧对话标签页」', (tester) async {
    final controller = SandboxController();
    await tester.pumpWidget(embeddedHarness(controller));
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('preview-menu-session')));
    await tester.pumpAndSettle();
    expect(find.text('打开「侧对话」标签页'), findsNothing);
    expect(find.text('新建「计算机 / 浏览器会话」标签页'), findsOneWidget);
    expect(find.text('关闭活跃计算机会话'), findsOneWidget);

    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('侧对话内嵌标签去掉只读 / 同步 / 清空 / 关闭顶栏', (tester) async {
    final side = SideChatController(client: AgentSlotClient('side'));
    addTearDown(side.dispose);
    final controller = SandboxController();
    await tester.pumpWidget(
      embeddedHarness(
        controller,
        sideChat: SideChatDrawer(controller: side, onClose: () {}),
      ),
    );
    await tester.pump();

    controller.openSideChat();
    await tester.pump();

    expect(find.text('只读'), findsNothing);
    expect(find.byKey(const ValueKey('side-chat-sync')), findsNothing);
    expect(find.byKey(const ValueKey('side-chat-clear')), findsNothing);
    expect(find.byKey(const ValueKey('side-chat-close')), findsNothing);
    expect(find.byKey(const ValueKey('side-chat-send')), findsOneWidget);
    expect(find.textContaining('不写文件'), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('更换工作区永远二次确认；AI 忙时提示回合结束后生效', (tester) async {
    final applied = <String?>[];
    final controller = SandboxController();
    await tester.pumpWidget(
      embeddedHarness(
        controller,
        aiBusy: true,
        pickWorkspace: () async => r'D:\new-ws',
        applyWorkspace: (path) async {
          applied.add(path);
          return null;
        },
      ),
    );
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('preview-workspace-switch')));
    await tester.pumpAndSettle();
    expect(find.text('更换工作区'), findsOneWidget);
    expect(
      find.textContaining('当前回合结束后生效'),
      findsOneWidget,
      reason: 'AI 忙时必须提示延后生效',
    );
    expect(applied, isEmpty, reason: '确认前不能落设置');

    await tester.tap(find.text('切换'));
    await tester.pumpAndSettle();
    expect(applied, [r'D:\new-ws']);
    expect(find.textContaining('已通知运行中的 AI'), findsOneWidget);
  });

  testWidgets('侧对话内嵌为预览标签，不额外开浮层 / 分栏', (tester) async {    final controller = SandboxController();
    await tester.pumpWidget(
      embeddedHarness(
        controller,
        sideChat: const Text('FAKE-SIDE-CHAT'),
      ),
    );
    await tester.pump();

    controller.openSideChat();
    await tester.pump();

    expect(find.text('FAKE-SIDE-CHAT'), findsOneWidget);
    expect(find.text('侧对话'), findsWidgets);
    expect(find.byKey(const ValueKey('chat-side-overlay')), findsNothing);
  });

  testWidgets('二进制文件预览显示元信息 + 默认应用 / 资源管理器按钮', (tester) async {
    final controller = SandboxController();
    await tester.pumpWidget(
      embeddedHarness(
        controller,
        loadFile: (path) => SandboxFile(
          ok: true,
          kind: 'binary',
          path: path,
          name: 'blob.bin',
          size: 4096,
        ),
      ),
    );
    await tester.pump();

    controller.openFile('notes/blob.bin');
    await tester.pump();

    expect(find.text('用默认应用打开'), findsOneWidget);
    expect(find.text('在资源管理器中显示'), findsOneWidget);
    expect(
      find.byKey(const ValueKey('preview-default-app-btn')),
      findsOneWidget,
    );
    expect(find.byKey(const ValueKey('preview-reveal-btn')), findsOneWidget);
  });

  testWidgets('全部文件轮询不会因清单截断把已打开 / 已修改的文件踢回工作区', (
    tester,
  ) async {
    var include = true;
    final controller = SandboxController();
    await tester.pumpWidget(
      embeddedHarness(
        controller,
        readOnly: true,
        loadListing: () => SandboxListing(
          path: r'C:\ws',
          readOnly: true,
          entries: include
              ? const [
                  SandboxEntry(
                    path: 'notes/a.dart',
                    name: 'a.dart',
                    isDir: false,
                    size: 12,
                    modifiedMs: 0,
                  ),
                ]
              : const [],
        ),
      ),
    );
    await tester.pump();
    controller.openFile('notes/a.dart');
    await tester.pump();
    expect(find.byType(LunacCodeEditor), findsOneWidget);

    await tester.enterText(find.byType(TextField).last, 'hello world');
    await tester.pump();

    include = false;
    await tester.pump(const Duration(seconds: 2, milliseconds: 100));

    expect(find.byType(LunacCodeEditor), findsOneWidget);
    expect(find.text('选一个文件查看内容'), findsNothing);
    expect(find.text('hello world'), findsOneWidget, reason: '未保存修改不能被轮询覆盖');
    expect(find.byKey(const ValueKey('preview-discard-btn')), findsOneWidget);
  });

  // ── CMD-073：编辑器 Ctrl+F / Ctrl+H + 替换 ────────────────────────

  testWidgets('Ctrl+F 打开查找浮条，Ctrl+H 打开替换；可全部替换', (tester) async {
    final controller = CodeSyntaxController(
      text: 'alpha beta alpha',
      filePath: 'a.dart',
    );
    final key = GlobalKey<LunacCodeEditorState>();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 640,
            height: 360,
            child: LunacCodeEditor(key: key, controller: controller),
          ),
        ),
      ),
    );
    await tester.pump();

    await tester.tap(find.byType(TextField));
    await tester.pump();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyF);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('editor-find-bar')), findsOneWidget);
    await tester.enterText(
      find.byKey(const ValueKey('editor-find-field')),
      'alpha',
    );
    await tester.pump();
    expect(find.text('1 / 2'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('editor-find-next')));
    await tester.pump();
    expect(find.text('2 / 2'), findsOneWidget);

    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyH);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('editor-replace-field')), findsOneWidget);

    await tester.enterText(
      find.byKey(const ValueKey('editor-replace-field')),
      'X',
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('editor-replace-all')));
    await tester.pump();

    expect(controller.text, 'X beta X');
  });

  testWidgets('终端编号复用最小正整数；Shell 选择器可新建 CMD 终端', (tester) async {
    final started = <String>[];
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 260,
            child: TerminalView(
              startSessionWithShell: (id, cwd, shell) {
                started.add('$id:$shell');
                return TerminalSessionStart(
                  ok: true,
                  id: id,
                  mode: 'pipes',
                  shell: shell,
                );
              },
              readSession: (id) => TerminalSessionChunk(
                ok: true,
                id: id,
                alive: true,
                mode: 'pipes',
              ),
              writeSession: (id, data) => true,
              stopSession: (id) => true,
              pollInterval: const Duration(days: 1),
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(started, ['default:powershell']);
    expect(find.text('终端 1'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('terminal-new-tab')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('terminal-new-tab')));
    await tester.pump();
    expect(find.text('终端 2'), findsOneWidget);
    expect(find.text('终端 3'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('terminal-close-t2')));
    await tester.pump();
    expect(find.text('终端 2'), findsNothing);

    await tester.tap(find.byKey(const ValueKey('terminal-new-tab')));
    await tester.pump();
    expect(find.text('终端 2'), findsOneWidget, reason: '删除 2 后新标签复用 2');

    await tester.tap(find.byKey(const ValueKey('terminal-shell-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('新建 CMD 终端'));
    await tester.pumpAndSettle();

    expect(started.last, endsWith(':cmd'));
    expect(find.text('终端 4'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-102：顶栏左上角动作按钮 / 空画布快速动作 / 去重标题 ─────────

  testWidgets('4 个工作区动作按钮挪到顶栏左上角', (tester) async {
    final controller = SandboxController();
    await tester.pumpWidget(embeddedHarness(controller));
    await tester.pump();

    final bar = find.byKey(const ValueKey('preview-action-bar'));
    expect(bar, findsOneWidget);
    final barLeft = tester.getTopLeft(bar).dx;
    final fileX = tester
        .getCenter(find.byKey(const ValueKey('preview-menu-file')))
        .dx;
    final sidebarX = tester
        .getCenter(find.byKey(const ValueKey('preview-sidebar-toggle')))
        .dx;
    expect(fileX, lessThan(sidebarX), reason: '文件 / 终端 / 会话 / 侧栏 从左往右');
    expect(fileX - barLeft, lessThan(80), reason: '第一颗按钮必须贴在左上角');

    for (final key in const [
      'preview-menu-file',
      'preview-menu-terminal',
      'preview-menu-session',
      'preview-sidebar-toggle',
    ]) {
      expect(
        find.descendant(of: bar, matching: find.byKey(ValueKey(key))),
        findsOneWidget,
        reason: '$key 仍在顶栏',
      );
    }
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-109：下拉菜单锁展开 + 左侧 / 下方严格对齐 ──────────────────

  testWidgets('CMD-109 打开下拉菜单时按钮锁展开，菜单左贴按钮左边 / 顶贴按钮下方', (
    tester,
  ) async {
    final controller = SandboxController();
    await tester.pumpWidget(embeddedHarness(controller));
    await tester.pump();

    final fileBtn = find.byKey(const ValueKey('preview-menu-file'));
    expect(fileBtn, findsOneWidget);
    final quietRect = tester.getRect(fileBtn);

    await tester.tap(fileBtn);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 200));

    // 锁定态：按钮已让出标签宽度（比静默态宽），且没有指针悬停。
    final openRect = tester.getRect(fileBtn);
    expect(openRect.width, greaterThan(quietRect.width));
    expect(find.text('保存当前文件（Ctrl+S）'), findsOneWidget);

    // 菜单左上角严格贴合按钮的左边缘 / 下方 4px。
    final menuRect = tester.getRect(
      find.ancestor(
        of: find.text('保存当前文件（Ctrl+S）'),
        matching: find.byType(Material),
      ).first,
    );
    expect(menuRect.left, closeTo(openRect.left, 1.0));
    expect(menuRect.top, closeTo(openRect.bottom + 4, 1.0));

    // 关掉菜单 ⇒ 锁定态解除，按钮回到静默态。
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(tester.getRect(fileBtn).width, closeTo(quietRect.width, 1.0));
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('预览空画布给「打开文件 / 打开终端」两个快速动作', (tester) async {
    final controller = SandboxController();
    await tester.pumpWidget(embeddedHarness(controller));
    await tester.pump();

    expect(find.byKey(const ValueKey('preview-empty-open-file')), findsOneWidget);
    expect(
      find.byKey(const ValueKey('preview-empty-open-terminal')),
      findsOneWidget,
    );
    expect(find.text('打开文件'), findsOneWidget);
    expect(find.text('打开终端'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('preview-empty-open-terminal')));
    await tester.pump();
    expect(find.byType(TerminalView), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('会话树嵌入分段条后不再重复「会话 + 新对话」标题', (tester) async {
    final controller = SandboxController();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 560,
            child: SandboxPanel(
              embedded: true,
              controller: controller,
              onClose: () {},
              sessions: [
                ChatHistoryMeta(
                  id: 'a1',
                  title: '并行会话 A',
                  createdAt: DateTime(2026, 12, 3, 9),
                  updatedAt: DateTime(2026, 12, 3, 10),
                  messageCount: 2,
                  workspace: r'C:\work\shop',
                  status: 'running',
                ),
              ],
              activeSessionId: 'a1',
              onSelectSession: (_) {},
              onNewSession: () {},
              loadStatus: () =>
                  const SandboxStatus(path: r'C:\work\shop', readOnly: true),
              loadListing: () => const SandboxListing(
                path: r'C:\work\shop',
                entries: [],
              ),
              loadDir: (rel) => SandboxDirListing(
                ok: true,
                path: r'C:\work\shop',
                rel: rel,
                readOnly: true,
                entries: const [],
              ),
              pullTabs: () => const [],
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    // 分段条上的「会话」只出现一次；树内层的「+ 新对话」标题已被移除。
    expect(find.text('会话'), findsOneWidget);
    expect(find.text('+ 新对话'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('ConPTY：无底部发送栏，画面直接收键盘 / IME，Enter 立即执行', (tester) async {
    final written = <String>[];
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 260,
            child: TerminalView(
              startSession: (id, cwd) => TerminalSessionStart(
                ok: true,
                id: id,
                mode: 'conpty',
              ),
              readSession: (id) => TerminalSessionChunk(
                ok: true,
                id: id,
                alive: true,
                mode: 'conpty',
              ),
              writeSession: (id, data) {
                written.add('$id:$data');
                return true;
              },
              stopSession: (id) => true,
              pollInterval: const Duration(days: 1),
            ),
          ),
        ),
      ),
    );
    // 首帧后自动聚焦终端画面；再等一帧接上文本输入。
    await tester.pump();
    await tester.pump();

    expect(find.byKey(const ValueKey('terminal-composer-field')), findsNothing);
    expect(find.text('发送'), findsNothing);
    expect(find.text('ConPTY'), findsNothing);
    expect(find.text('终端 1'), findsOneWidget);

    // 点击画面即聚焦，输入法上屏的字符直接写进 PTY。
    await tester.tap(find.byType(TerminalView));
    await tester.pump();
    tester.testTextInput.enterText('dir');
    await tester.pump();
    expect(written, contains('default:dir'));

    // 回车立即执行（不经任何可见输入行）。
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(written.last, 'default:\r');

    // 退格 / 方向键 / Tab 也按终端语义直写。
    await tester.sendKeyEvent(LogicalKeyboardKey.backspace);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(written, contains('default:\x7f'));
    expect(written, contains('default:\x1b[A'));
    expect(written, contains('default:\t'));

    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-102：可打印 ASCII 不被输入连接挡掉，且不双回声 ──────────────

  testWidgets('ConPTY 可打印 ASCII 直接落 PTY，文本输入同字符只抵消一次', (tester) async {
    final written = <String>[];
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 260,
            child: TerminalView(
              startSession: (id, cwd) => TerminalSessionStart(
                ok: true,
                id: id,
                mode: 'conpty',
              ),
              readSession: (id) => TerminalSessionChunk(
                ok: true,
                id: id,
                alive: true,
                mode: 'conpty',
              ),
              writeSession: (id, data) {
                written.add('$id:$data');
                return true;
              },
              stopSession: (id) => true,
              pollInterval: const Duration(days: 1),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump();

    await tester.tap(find.byType(TerminalView));
    await tester.pump();

    // 连接已经接上时，硬件键字符也必须可靠写回。
    await tester.sendKeyEvent(LogicalKeyboardKey.keyD, character: 'd');
    await tester.pump();
    expect(written, contains('default:d'));

    // 平台文本输入再送同一个字符：同一时间窗内抵消，不出现第二次。
    tester.testTextInput.enterText('d');
    await tester.pump();
    expect(
      written.where((entry) => entry == 'default:d').length,
      1,
      reason: '硬件键 + 文本输入不能双回声',
    );

    // 中文（非 ASCII）仍走文本输入通道整段写入。
    tester.testTextInput.enterText('你好');
    await tester.pump();
    expect(written, contains('default:你好'));

    await tester.pumpWidget(const SizedBox.shrink());
  });
}
