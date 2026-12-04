// 设置面板（`lib/search/settings_panel.dart`）的导航与空态回归。
//
// 这一页是「按分类只画一栏」，最贵的错误不是样式，而是**分类错位**：点「插件」
// 却渲染出「搜索」、切走之后插件轮询定时器还在跑。所以断言全部落在
// 「当前渲染的是哪一栏」和「没有桥接时那一栏是否如实说明」。
//
// CMD-059：原来这一栏的「AI」整栏（模型 / 技能 / MCP / 用量与成本）搬进了
// `AiSettingsPanel`，对应的断言随之搬到 `ai_settings_panel_test.dart`。
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/settings_panel.dart';

/// 面板按 640 档高度设计，这里给足空间免得出现 overflow 噪声。
Future<void> pumpSettings(
  WidgetTester tester, {
  Future<void> Function()? onDrag,
  ValueChanged<String>? onOpenPlugin,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 900,
          height: 700,
          child: SettingsPanel(
            onClose: () {},
            onDrag: onDrag,
            onOpenPlugin: onOpenPlugin,
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

/// 卸掉面板：它还挂着一个索引轮询定时器（2s），必须换走。
Future<void> unpump(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
}

Future<void> openCategory(WidgetTester tester, String label) async {
  await tester.tap(find.text(label));
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

void main() {
  testWidgets('默认落在「常规」，四个分类都在侧栏（AI 栏已搬去 AI 设置面板）', (
    tester,
  ) async {
    await pumpSettings(tester);

    expect(find.text('设置'), findsOneWidget);
    for (final label in ['常规', '风格', '搜索', '插件']) {
      expect(find.text(label), findsWidgets, reason: '$label 必须是侧栏一项');
    }
    // CMD-059：「AI」整栏搬进 AiSettingsPanel（对话面板「AI 设置」），设置里不再有。
    expect(find.text('AI'), findsNothing);
    // CMD-039：定时任务整块下线，常规页不再有这一组。
    expect(find.text('定时任务（实验）'), findsNothing);
    expect(find.text('定时任务'), findsNothing);
    await unpump(tester);
  });

  testWidgets('切到搜索：文件索引与网页搜索分组就位，无桥接时如实报不可用', (tester) async {
    await pumpSettings(tester);
    await openCategory(tester, '搜索');

    expect(find.text('网页搜索'), findsWidgets);
    expect(find.text('文件索引'), findsOneWidget);
    expect(find.text('文件索引不可用（rust 桥接未加载）'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('切到风格：背景 / 主题颜色 / 主题包三段', (tester) async {
    await pumpSettings(tester);
    await openCategory(tester, '风格');

    expect(find.text('背景'), findsOneWidget);
    expect(find.text('主题颜色'), findsOneWidget);
    expect(find.text('主题包'), findsOneWidget);
    expect(find.text('文件索引'), findsNothing);
    await unpump(tester);
  });

  testWidgets('切到插件：插件市场单独一栏，离开后不再渲染市场内容', (tester) async {
    await pumpSettings(tester);
    await openCategory(tester, '插件');

    expect(find.text('插件市场'), findsWidgets);
    expect(find.text('文件索引'), findsNothing);
    expect(find.text('定时任务（实验）'), findsNothing);
    // CMD-039 ④：插件目录也是具体路径。
    expect(find.textContaining('<exe 根>'), findsNothing);
    expect(find.text(r'plugins\<id>'), findsOneWidget);
    // CMD-120B：能力包段已搬去 AI 设置「能力与技能」，插件页不再有它。
    expect(find.textContaining('能力包'), findsNothing);

    await openCategory(tester, '常规');
    expect(find.text('定时任务（实验）'), findsNothing);
    expect(find.textContaining('更新'), findsWidgets);
    await unpump(tester);
  });

  // CMD-125A1：对比度守卫是纯函数，直接测口径（不依赖桥接）。
  test('wcagContrastRatio：黑白 = 21:1，同色 = 1:1，且对调参数不变', () {
    expect(
      wcagContrastRatio(const Color(0xFF000000), const Color(0xFFFFFFFF)),
      closeTo(21.0, 0.01),
    );
    expect(
      wcagContrastRatio(const Color(0xFFFFFFFF), const Color(0xFF000000)),
      closeTo(21.0, 0.01),
    );
    expect(
      wcagContrastRatio(const Color(0xFF16181B), const Color(0xFF16181B)),
      closeTo(1.0, 0.001),
    );
    // 深灰底 + 深字一定是低对比（守卫该介入的那一档）。
    expect(
      wcagContrastRatio(const Color(0xFF16181B), const Color(0xFF2A2C31)),
      lessThan(4.5),
    );
  });

  test('ensureReadableTextColor：达标原样返回，不达标换成该底色上读得清的那档', () {
    const dark = Color(0xFF141418);
    const bright = Color(0xFFF2F4F8);

    // 深底 + 亮字：已经达标，用户选的色不能被换掉。
    expect(ensureReadableTextColor(const Color(0xFF16181B), bright), bright);
    // 亮底 + 亮字：读不清 ⇒ 换成深色，且结果真的 ≥ 4.5:1。
    final onLight = ensureReadableTextColor(const Color(0xFFF4F5F7), bright);
    expect(onLight, dark);
    expect(
      wcagContrastRatio(const Color(0xFFF4F5F7), onLight),
      greaterThanOrEqualTo(4.5),
    );
    // 深底 + 深字：反向同理，换成亮色。
    final onDark = ensureReadableTextColor(const Color(0xFF16181B), dark);
    expect(onDark, bright);
    expect(
      wcagContrastRatio(const Color(0xFF16181B), onDark),
      greaterThanOrEqualTo(4.5),
    );
  });

  testWidgets('Esc 关闭面板；返回按钮也关闭', (tester) async {
    var closed = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 900,
            height: 700,
            child: SettingsPanel(onClose: () => closed++),
          ),
        ),
      ),
    );
    await tester.pump();

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(closed, 1);

    await tester.tap(find.byTooltip('返回（Esc）'));
    await tester.pump();
    expect(closed, 2);
    await unpump(tester);
  });

  testWidgets('标题栏拖动交给注入的 onDrag（面板独占整窗时唯一的拖拽通道）', (tester) async {
    var drags = 0;
    await pumpSettings(tester, onDrag: () async => drags++);

    // 标题栏在面板顶部；从「设置」文字往下拖过手势阈值。
    await tester.drag(find.text('设置'), const Offset(0, 40));
    await tester.pump();
    expect(drags, 1);
    await unpump(tester);
  });


  /// CMD-052A：插件市场里内置插件是「本地就有的那批」，只有「打开」。
  ///
  /// 它们随程序分发、没有安装目录 ⇒ 没有 卸载 / 停用 / 补依赖 / 存储 / 工具链；
  /// 「打开」只把 id 交回主界面（面板不管怎么开）。
  testWidgets('插件市场：内置插件只有「打开」，点了把 id 交回主界面', (tester) async {
    final opened = <String>[];
    await pumpSettings(tester, onOpenPlugin: opened.add);
    await openCategory(tester, '插件');

    // 8 个内置插件（id / 名字逐字取 spec）。
    expect(find.text('AI 对话'), findsOneWidget);
    expect(find.text('便签笔记'), findsOneWidget);
    expect(find.text('AI 工具管理'), findsOneWidget);
    expect(find.byKey(const ValueKey('market-open-ai')), findsOneWidget);
    for (final label in ['卸载', '停用', '启用', '补依赖', '存储', '工具链']) {
      expect(find.text(label), findsNothing, reason: '市场行上不该再有「$label」');
    }

    await tester.tap(find.byKey(const ValueKey('market-open-ai')));
    await tester.pump();
    expect(opened, ['ai'], reason: '「打开」把 id 交给主界面，不自己开窗');

    final music = find.byKey(const ValueKey('market-open-music'));
    await tester.ensureVisible(music);
    await tester.pump();
    await tester.tap(music);
    await tester.pump();
    expect(opened, ['ai', 'music']);
    expect(find.text('卸载'), findsNothing);
    await unpump(tester);
  });
}
