import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/folder_picker.dart';
import 'package:lunac/theme.dart';

/// 建一个临时目录，内含一个子文件夹和若干文件。
Directory _tempTree(String tag) {
  final dir = Directory.systemTemp.createTempSync('lunac-$tag-');
  addTearDown(() {
    if (dir.existsSync()) {
      dir.deleteSync(recursive: true);
    }
  });
  return dir;
}

String _p(String root, String name) => '$root${Platform.pathSeparator}$name';

Future<void> _settle(WidgetTester tester) async {
  // 选择器的初始化 / 列表 / 预览都走真实异步 I/O，而单击又要等双击超时判定：
  // 所以既要把假时钟往前推（pump 带时长），又要 runAsync 让真实 I/O 走完，
  // 两者交替几轮才能把界面推到位。
  for (var i = 0; i < 10; i++) {
    await tester.pump(const Duration(milliseconds: 60));
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 5)),
    );
  }
  await tester.pumpAndSettle();
}

/// 挂一个「打开」按钮，点开选择器；返回收集结果的闭包。
Future<void> _openPicker(
  WidgetTester tester, {
  required Future<void> Function(BuildContext context) open,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Builder(
        builder: (context) => ElevatedButton(
          onPressed: () => open(context),
          child: const Text('打开'),
        ),
      ),
    ),
  );
  await tester.tap(find.text('打开'));
  await _settle(tester);
}

Future<void> _press(WidgetTester tester, LogicalKeyboardKey key,
    {bool alt = false, bool control = false}) async {
  if (alt) {
    await tester.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
  }
  if (control) {
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  }
  await tester.sendKeyEvent(key);
  if (control) {
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  }
  if (alt) {
    await tester.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
  }
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

/// 在对话框中部按一下鼠标**侧键**（`kBackMouseButton` / `kForwardMouseButton`）。
///
/// 侧键走的是 `Listener.onPointerDown` 上的 `event.buttons` 判断，所以必须自己造
/// `PointerDeviceKind.mouse` 的 down 事件：`tester.tap` 只会发主键（`kPrimaryButton`）。
Future<void> _clickSideButton(
  WidgetTester tester,
  int buttons, {
  Offset? at,
}) async {
  final location = at ?? tester.getCenter(find.byType(Dialog));
  final gesture = await tester.startGesture(
    location,
    kind: PointerDeviceKind.mouse,
    buttons: buttons,
  );
  await gesture.up();
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

void main() {
  testWidgets('file picker filters by type and returns the selected path', (
    tester,
  ) async {
    final dir = _tempTree('picker-test');
    final image = File(_p(dir.path, 'a.png'))..writeAsStringSync('x');
    File(_p(dir.path, 'b.txt')).writeAsStringSync('x');
    Directory(_p(dir.path, 'sub')).createSync();

    List<String>? picked;
    await _openPicker(
      tester,
      open: (context) async {
        picked = await pickFilesDialog(
          context,
          title: '选择图片',
          initialPath: dir.path,
          filters: const [imageFileFilter],
        );
      },
    );

    expect(find.text('a.png'), findsOneWidget);
    expect(find.text('sub'), findsOneWidget);
    expect(find.text('b.txt'), findsNothing, reason: 'txt 不在图片筛选里');

    await tester.tap(find.text('a.png'));
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.textContaining('选择 1 个文件'), findsOneWidget);
    await tester.tap(find.textContaining('选择 1 个文件'));
    await tester.pumpAndSettle();

    expect(picked, [image.path]);
  });

  testWidgets('folder picker returns the current directory', (tester) async {
    final dir = _tempTree('folder-test');
    Directory(_p(dir.path, 'sub')).createSync();

    String? picked;
    await _openPicker(
      tester,
      open: (context) async {
        picked = await pickFolderDialog(
          context,
          title: '选择目录',
          initialPath: dir.path,
        );
      },
    );
    expect(find.text('sub'), findsOneWidget);
    await tester.tap(find.text('选择此文件夹'));
    await tester.pumpAndSettle();
    expect(picked, dir.path);
  });

  testWidgets('single click selects a folder without entering it', (
    tester,
  ) async {
    final dir = _tempTree('single-click');
    final sub = Directory(_p(dir.path, 'sub'))..createSync();
    Directory(_p(sub.path, 'inner')).createSync();

    String? picked;
    await _openPicker(
      tester,
      open: (context) async {
        picked = await pickFolderDialog(
          context,
          title: '选择目录',
          initialPath: dir.path,
        );
      },
    );

    await tester.tap(find.text('sub'));
    await tester.pump(const Duration(milliseconds: 400));
    // 没有进入 sub：inner 不该出现，当前目录仍是父目录。
    expect(find.text('inner'), findsNothing);

    // 确认按钮返回被高亮的子文件夹。
    await tester.tap(find.text('选择此文件夹'));
    await tester.pumpAndSettle();
    expect(picked, sub.path);
  });

  testWidgets('double click enters a folder', (tester) async {
    final dir = _tempTree('double-click');
    // 目录模式只列文件夹，所以用嵌套文件夹当「已进入」的信号。
    final sub = Directory(_p(dir.path, 'sub'))..createSync();
    Directory(_p(sub.path, 'inner')).createSync();

    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(
        context,
        title: '选择目录',
        initialPath: dir.path,
      ),
    );
    expect(find.text('inner'), findsNothing);

    await tester.tap(find.text('sub'));
    await tester.pump(const Duration(milliseconds: 40));
    await tester.tap(find.text('sub'));
    await _settle(tester);

    expect(find.text('inner'), findsOneWidget);
  });

  testWidgets('double click on a file confirms it immediately', (tester) async {
    final dir = _tempTree('double-click-file');
    final file = File(_p(dir.path, 'target.txt'))..writeAsStringSync('x');

    String? picked;
    await _openPicker(
      tester,
      open: (context) async {
        picked = await pickFileDialog(
          context,
          title: '选择文件',
          initialPath: dir.path,
        );
      },
    );

    await tester.tap(find.text('target.txt'));
    await tester.pump(const Duration(milliseconds: 40));
    await tester.tap(find.text('target.txt'));
    await tester.pumpAndSettle();

    expect(picked, file.path);
    expect(find.text('选择文件'), findsNothing, reason: '对话框应已关闭');
  });

  testWidgets('multi-file: double click keeps the other checked files', (
    tester,
  ) async {
    final dir = _tempTree('double-click-multi');
    final a = File(_p(dir.path, 'a.txt'))..writeAsStringSync('a');
    final b = File(_p(dir.path, 'b.txt'))..writeAsStringSync('b');

    List<String>? picked;
    await _openPicker(
      tester,
      open: (context) async {
        picked = await pickFilesDialog(
          context,
          title: '选择文件',
          initialPath: dir.path,
        );
      },
    );

    // 先勾上两个文件。
    await tester.tap(find.text('a.txt').first);
    await tester.pump(const Duration(milliseconds: 400));
    await tester.tap(find.text('b.txt').first);
    await tester.pump(const Duration(milliseconds: 400));

    // 双击「已经勾选的」b：必须保留勾选并确认，而不是把它反选掉。
    // 右侧预览面板里也有一份同名标题，取列表里的那一份。
    await tester.tap(find.text('b.txt').first);
    await tester.pump(const Duration(milliseconds: 40));
    await tester.tap(find.text('b.txt').first);
    await tester.pumpAndSettle();

    expect(picked, isNotNull);
    expect(picked!.toSet(), {a.path, b.path});
  });

  testWidgets('keyboard Enter, Backspace and Alt+Left/Right follow history', (
    tester,
  ) async {
    final dir = _tempTree('keyboard');
    final sub = Directory(_p(dir.path, 'sub'))..createSync();

    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(
        context,
        title: '选择目录',
        initialPath: dir.path,
      ),
    );

    // ArrowDown 高亮第一条（sub），Enter 进入。
    await _press(tester, LogicalKeyboardKey.arrowDown);
    await _press(tester, LogicalKeyboardKey.enter);
    await _settle(tester);
    // 进入 sub 后为空目录提示。
    expect(find.text('这个目录里没有子文件夹'), findsOneWidget);

    // Backspace 退回父目录（CMD-063：Backspace 直接上跳一级，不再先退历史）。
    await _press(tester, LogicalKeyboardKey.backspace);
    await _settle(tester);
    expect(find.text('sub'), findsOneWidget);

    // 再进一次 sub：这一步把前进栈清空（新跳转 = 截断前进栈）。
    await _press(tester, LogicalKeyboardKey.arrowDown);
    await _press(tester, LogicalKeyboardKey.enter);
    await _settle(tester);
    expect(find.text('这个目录里没有子文件夹'), findsOneWidget);

    // 前进栈空了 ⇒ Alt+Right 不动，仍停在 sub。
    await _press(tester, LogicalKeyboardKey.arrowRight, alt: true);
    await _settle(tester);
    expect(find.text('这个目录里没有子文件夹'), findsOneWidget);

    // Alt+Left 走浏览历史，退回父目录。
    await _press(tester, LogicalKeyboardKey.arrowLeft, alt: true);
    await _settle(tester);
    expect(find.text('sub'), findsOneWidget);

    // Alt+Up 再上一层（CMD-063 之后 Backspace 与 Alt+Up 是同一出口）。
    await _press(tester, LogicalKeyboardKey.arrowUp, alt: true);
    await _settle(tester);
    expect(find.text('sub'), findsNothing);
    expect(sub.existsSync(), isTrue);
  });

  // ── CMD-063：工具栏精简 + 鼠标侧键 ────────────────────────────────

  testWidgets('「上一级」按钮已下线，Backspace 直接上跳一级（CMD-063）', (
    tester,
  ) async {
    final dir = _tempTree('no-up-button');
    final sub = Directory(_p(dir.path, 'sub'))..createSync();
    Directory(_p(sub.path, 'inner')).createSync();

    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(
        context,
        title: '选择目录',
        initialPath: sub.path,
      ),
    );

    // 刷新还在（图标按钮），「上一级」已经没有了。
    expect(find.byTooltip('刷新'), findsOneWidget);
    expect(find.byTooltip('上一级'), findsNothing);
    expect(find.byIcon(Icons.arrow_upward), findsNothing);

    // 光标不在输入框里：Backspace 直接上跳一级（父目录的 sub 重新出现）。
    await _press(tester, LogicalKeyboardKey.backspace);
    await _settle(tester);
    expect(find.text('sub'), findsOneWidget);
    expect(find.text('inner'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('鼠标后退 / 前进侧键走浏览历史（CMD-063）', (tester) async {
    final dir = _tempTree('side-button');
    final sub = Directory(_p(dir.path, 'sub'))..createSync();
    Directory(_p(sub.path, 'inner')).createSync();

    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(
        context,
        title: '选择目录',
        initialPath: dir.path,
      ),
    );
    expect(find.text('sub'), findsOneWidget);

    // 双击进入 sub（= 在历史里留下一格后退）。
    await tester.tap(find.text('sub'));
    await tester.pump(const Duration(milliseconds: 40));
    await tester.tap(find.text('sub'));
    await _settle(tester);
    expect(find.text('inner'), findsOneWidget);

    // 后退侧键 = 退浏览历史（与左上角 ← 同一出口）。
    await _clickSideButton(tester, kBackMouseButton);
    await _settle(tester);
    expect(find.text('inner'), findsNothing);
    expect(find.text('sub'), findsOneWidget);

    // 前进侧键 = 走前进栈（与左上角 → 同一出口）。
    await _clickSideButton(tester, kForwardMouseButton);
    await _settle(tester);
    expect(find.text('inner'), findsOneWidget);

    // 后退栈又空了之后，后退侧键不再落回「上一级」：停在当前目录。
    await _clickSideButton(tester, kBackMouseButton);
    await _settle(tester);
    await _clickSideButton(tester, kBackMouseButton);
    await _settle(tester);
    expect(find.text('选择目录'), findsOneWidget, reason: '侧键不该把对话框关掉');
    expect(tester.takeException(), isNull);
  });

  testWidgets('Enter on a highlighted file confirms it', (tester) async {
    final dir = _tempTree('keyboard-file');
    final file = File(_p(dir.path, 'only.txt'))..writeAsStringSync('x');

    String? picked;
    await _openPicker(
      tester,
      open: (context) async {
        picked = await pickFileDialog(
          context,
          title: '选择文件',
          initialPath: dir.path,
        );
      },
    );

    await _press(tester, LogicalKeyboardKey.arrowDown);
    await _press(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();

    expect(picked, file.path);
  });

  testWidgets('ArrowDown wraps out of bounds cleanly', (tester) async {
    final dir = _tempTree('arrows');
    Directory(_p(dir.path, 'a-sub')).createSync();
    Directory(_p(dir.path, 'b-sub')).createSync();

    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(
        context,
        title: '选择目录',
        initialPath: dir.path,
      ),
    );

    for (var i = 0; i < 6; i++) {
      await _press(tester, LogicalKeyboardKey.arrowDown);
    }
    // 夹在最后一项，不抛异常；Enter 仍是有效的进入动作。
    await _press(tester, LogicalKeyboardKey.enter);
    await _settle(tester);
    expect(find.text('这个目录里没有子文件夹'), findsOneWidget);
  });

  // CMD-027 P1-1：单击必须立刻高亮 + 出预览，不许等 300ms 的手势竞技场超时。
  testWidgets('single click highlights and previews immediately (P1-1)', (
    tester,
  ) async {
    final dir = _tempTree('single-click');
    File(_p(dir.path, 'instant.txt')).writeAsStringSync('hello preview');

    await _openPicker(
      tester,
      open: (context) => pickFileDialog(
        context,
        title: '选择文件',
        initialPath: dir.path,
      ),
    );

    expect(find.text('instant.txt'), findsOneWidget);

    // 只点一次，然后**只推一帧**：旧实现（`onDoubleTap` 参与竞技场）这时
    // 还没判出单击，行不会高亮、预览栏也还是空提示。
    await tester.tap(find.text('instant.txt'));
    await tester.pump();

    // 0ms 高亮：这一行的底色已经是 hover 色（选中态的判据在 `_entryRow` 里）。
    final rowBox = tester.widget<Container>(
      find
          .ancestor(of: find.text('instant.txt'), matching: find.byType(Container))
          .first,
    );
    final decoration = rowBox.decoration as BoxDecoration?;
    expect(decoration?.color, LunacColors.surfaceHover);

    // 再让真实的异步读盘走完（不推进 350ms 假时钟，避免被当成双击）。
    for (var i = 0; i < 6; i++) {
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 10)),
      );
      await tester.pump(const Duration(milliseconds: 20));
    }

    // 预览区已经拿到这一行：文件内容片段出现。
    expect(find.textContaining('hello preview'), findsWidgets);
    // 而且没有被当成双击确认掉：对话框还开着。
    expect(find.text('选择文件'), findsWidgets);
  });

  testWidgets('two clicks inside 350ms still open a folder (P1-1)', (
    tester,
  ) async {
    final dir = _tempTree('single-click-open');
    final sub = Directory(_p(dir.path, 'inner'))..createSync();
    File(_p(sub.path, 'marker.txt')).writeAsStringSync('inside');

    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(
        context,
        title: '选择目录',
        initialPath: dir.path,
      ),
    );

    await tester.tap(find.text('inner'));
    await tester.pump(const Duration(milliseconds: 60));
    await tester.tap(find.text('inner'));
    await _settle(tester);

    // 第二击落在 350ms 内 ⇒ 进目录（标题下方那行路径变成新目录）。
    expect(find.text(sub.path), findsWidgets);
  });

  testWidgets('live search filters and Esc clears before closing', (
    tester,
  ) async {
    final dir = _tempTree('search');
    Directory(_p(dir.path, 'photos')).createSync();
    Directory(_p(dir.path, 'docs')).createSync();
    File(_p(dir.path, 'notes.txt')).writeAsStringSync('hello');

    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(
        context,
        title: '选择目录',
        initialPath: dir.path,
      ),
    );

    await _press(tester, LogicalKeyboardKey.keyF, control: true);
    await tester.enterText(find.byType(TextField).last, 'pho');
    await tester.pumpAndSettle();

    expect(find.text('photos'), findsOneWidget);
    expect(find.text('docs'), findsNothing);

    // Esc 先清搜索，对话框还在。
    await _press(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.text('docs'), findsOneWidget);
    expect(find.text('选择目录'), findsOneWidget);

    // 再按 Esc 关闭。
    await _press(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.text('选择目录'), findsNothing);
  });

  testWidgets('text file preview renders its head', (tester) async {
    final dir = _tempTree('text-preview');
    File(
      _p(dir.path, 'readme.md'),
    ).writeAsStringSync('# 标题\n预览内容在这里');

    await _openPicker(
      tester,
      open: (context) => pickFileDialog(
        context,
        title: '选择文件',
        initialPath: dir.path,
      ),
    );

    expect(find.text('选择文件或文件夹以预览'), findsOneWidget);

    await tester.tap(find.text('readme.md'));
    await _settle(tester);

    expect(find.textContaining('预览内容在这里'), findsOneWidget);
    expect(find.text('选择文件或文件夹以预览'), findsNothing);
  });

  testWidgets('image selection shows a thumbnail slot, not a text preview', (
    tester,
  ) async {
    final dir = _tempTree('image-preview');
    // 1x1 PNG，能被 Image.file 解码。
    const png = [
      0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
      0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
      0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
      0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
      0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
      0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    File(_p(dir.path, 'dot.png')).writeAsBytesSync(png);

    await _openPicker(
      tester,
      open: (context) => pickFileDialog(
        context,
        title: '选择文件',
        initialPath: dir.path,
      ),
    );

    await tester.tap(find.text('dot.png'));
    await _settle(tester);

    expect(find.byType(Image), findsOneWidget);
    expect(find.text('选择文件或文件夹以预览'), findsNothing);
  });

  testWidgets('opening with an empty initialPath does not throw', (
    tester,
  ) async {
    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(context, title: '选择目录'),
    );

    // 目录为空时落到盘符列表（没有盘符则显示空提示），关键是不抛异常。
    expect(find.text('选择目录'), findsOneWidget);
    expect(find.text('前往'), findsOneWidget);
    expect(tester.takeException(), isNull);

    await _press(tester, LogicalKeyboardKey.escape);
    await _settle(tester);
    expect(find.text('选择目录'), findsNothing);
  });

  testWidgets('small viewport opens without overflow or exception', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(420, 360);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final dir = _tempTree('small-viewport');
    Directory(_p(dir.path, 'sub')).createSync();

    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(
        context,
        title: '选择目录',
        initialPath: dir.path,
      ),
    );

    // 420 宽：预览栏藏起来，列表还在，且没有溢出异常。
    expect(find.text('sub'), findsOneWidget);
    expect(find.text('选择文件或文件夹以预览'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Esc closes the picker without error', (tester) async {
    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(context, title: '选择目录'),
    );

    await _press(tester, LogicalKeyboardKey.escape);
    await _settle(tester);

    expect(find.text('选择目录'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('drive list shows real drive letters on Windows', (tester) async {
    if (!Platform.isWindows) {
      return; // 盘符分支只在 Windows 存在，别的平台没有可断言的驱动器。
    }

    await _openPicker(
      tester,
      open: (context) => pickFolderDialog(context, title: '选择目录'),
    );

    // 回归：曾经把整数码点当盘符（'65:\'），「此电脑」那一段永远是空的。
    expect(find.text('此电脑'), findsOneWidget);

    final labels = tester
        .widgetList<Text>(find.byType(Text))
        .map((widget) => widget.data ?? '')
        .toList();
    final drives =
        labels.where((label) => RegExp(r'^[A-Z]:\\$').hasMatch(label)).toList();
    expect(drives, isNotEmpty, reason: '盘符列表不能为空：$labels');

    await _press(tester, LogicalKeyboardKey.escape);
    await _settle(tester);
  });
}
