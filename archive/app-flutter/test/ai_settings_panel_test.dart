// AI 设置面板（`lib/search/ai_settings_panel.dart`）的导航、路径行、技能卡与
// CMD-080 五分类 / 多模型列表回归。
//
// CMD-080：分类收敛成 模型 / 工具 / 技能 / 人格 / 用量与成本；模型栏从「一张
// 四行表单」改成多模型列表（+ 新增 / 当前徽标 / 行内编辑删除 / 独立编辑模态）。
//
// 测试进程没有 `lunac_core.dll`：技能清单 / 价表 / MCP / ai.json 一律走空态分支，
// 多模型数据由 `debugAiConfig` 注入。
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/agent.dart';
import 'package:lunac/platform/capability_pack.dart';
import 'package:lunac/platform/skills_admin.dart';
import 'package:lunac/search/ai_settings_panel.dart';
import 'package:lunac/search/chat_panel.dart';

/// 面板按 640 档设计；给足空间免得出现 overflow 噪声。
Future<void> pumpPanel(
  WidgetTester tester, {
  String initialTab = 'model',
  SkillsSnapshot? debugSkills,
  Map<String, dynamic>? debugAiConfig,
  PersonaStore? debugPersonas,
  CapabilityPackClient? capabilityPackClient,
  VoidCallback? onClose,
  VoidCallback? onSettingsChanged,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 900,
          height: 700,
          child: AiSettingsPanel(
            onClose: onClose ?? () {},
            initialTab: initialTab,
            debugSkills: debugSkills,
            debugAiConfig: debugAiConfig,
            debugPersonas: debugPersonas,
            capabilityPackClient: capabilityPackClient,
            onSettingsChanged: onSettingsChanged,
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

/// 能力包的假客户端（CMD-120B）：widget test 进程里没有原生桥。
class FakeCapabilityPackClient implements CapabilityPackClient {
  FakeCapabilityPackClient({this.packs = const []});

  final List<CapabilityPackEntry> packs;
  int listCalls = 0;

  @override
  Future<List<CapabilityPackEntry>> listPacks() async {
    listCalls++;
    return List<CapabilityPackEntry>.of(packs);
  }

  @override
  Future<PackInstallReceipt> installLocalPack(String dirPath) async =>
      const PackInstallReceipt.failed('用例不安装');

  @override
  Future<PackUninstallReceipt> uninstallPack(String packId) async =>
      const PackUninstallReceipt.failed('用例不卸载');

  @override
  Future<List<MirrorProbeResult>> raceMirrors(List<String> urls) async =>
      const [];
}

/// 面板挂着一个索引/价表轮询定时器，必须换掉再结束用例。
Future<void> unpump(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
}

/// 把整个对话面板挂进 800 x 600 的宿主里（CMD-063 的 75% 断言要用它）。
///
/// 用 `pumpWidget` 而不是 `pumpAndSettle`：面板里有常驻轮询 / 动画，settle 会超时。
Future<void> pumpChatPanel(WidgetTester tester) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 800,
          height: 600,
          child: ChatPanel(onClose: () {}, autoStart: false),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

Future<void> openCategory(WidgetTester tester, String id) async {
  await tester.tap(find.byKey(ValueKey('ai-settings-category-$id')));
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

/// 三条注入人格：AI / 桌宠 / 通用各一条，覆盖作用域徽标与「当前」标记。
PersonaStore personaStore() => const PersonaStore(
  activeAiId: 'calm',
  activePetId: 'pet-one',
  personas: [
    PersonaPreset(
      id: 'calm',
      name: '冷静顾问',
      scope: 'ai',
      role: '先确认事实再给结论',
      prompt: '只说你验证过的内容。',
      thinkingEffort: 'medium',
    ),
    PersonaPreset(
      id: 'pet-one',
      name: '桌宠小满',
      scope: 'pet',
      role: '陪用户聊天',
      prompt: '回答短一点。',
    ),
    PersonaPreset(
      id: 'dual',
      name: '双语助手',
      scope: 'both',
      role: '中英双语解释',
      prompt: '中英各说一遍。',
    ),
  ],
);

/// 两条注入模型：一条当前（deepseek）、一条备用（openai）。
Map<String, dynamic> multiModelConfig() => {
  'activeModelId': 'one',
  'savedModels': [
    {
      'id': 'one',
      'name': 'DeepSeek 主力',
      'provider': 'deepseek',
      'url': 'https://a.test/v1',
      'key': 'sk-a',
      'model': 'deepseek-chat',
      'thinkingEffort': 'medium',
      'vision': true,
    },
    {
      'id': 'two',
      'name': 'OpenAI 备用',
      'provider': 'openai',
      'url': 'https://b.test/v1',
      'key': 'sk-b',
      'model': 'gpt-4.1',
      'thinkingEffort': 'high',
      'vision': false,
    },
  ],
};

void main() {
  testWidgets('分类仍是这五项：模型 / 工具 / 能力与技能 / 人格 / 用量与成本', (tester) async {
    await pumpPanel(tester);

    expect(find.text('AI 设置'), findsOneWidget);
    for (final label in ['模型', '工具', '能力与技能', '人格', '用量与成本']) {
      expect(find.text(label), findsWidgets, reason: '$label 必须是侧栏一项');
    }
    // CMD-080：权限 / 工作区下线（审批方式在输入卡里，工作区跟预览区走）。
    expect(find.byKey(const ValueKey('ai-settings-category-profile')), findsNothing);
    expect(
      find.byKey(const ValueKey('ai-settings-category-workspace')),
      findsNothing,
    );
    // 默认栏是「模型」：列表 + 左上角新增按钮。
    expect(find.byKey(const ValueKey('ai-model-add')), findsOneWidget);
    expect(find.text('提供商'), findsNothing);
    await unpump(tester);
  });

  testWidgets('initialTab 指定首屏落在哪一栏，越界值回落到「模型」', (tester) async {
    await pumpPanel(tester, initialTab: 'persona');
    expect(find.text('人格'), findsWidgets);
    expect(find.byKey(const ValueKey('ai-model-add')), findsNothing);
    await unpump(tester);

    await pumpPanel(tester, initialTab: 'not-a-category');
    expect(find.byKey(const ValueKey('ai-model-add')), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('多模型列表：当前徽标、名称 / 供应商 / 思考力度、编辑与删除', (tester) async {
    await pumpPanel(tester, debugAiConfig: multiModelConfig());

    final one = find.byKey(const ValueKey('ai-model-row-one'));
    final two = find.byKey(const ValueKey('ai-model-row-two'));
    expect(one, findsOneWidget);
    expect(two, findsOneWidget);
    expect(find.text('DeepSeek 主力'), findsOneWidget);
    expect(find.text('OpenAI 备用'), findsOneWidget);
    expect(find.byKey(const ValueKey('ai-model-active-one')), findsOneWidget);
    expect(find.byKey(const ValueKey('ai-model-active-two')), findsNothing);
    // 行里能看到供应商与思考力度（中文档位名）。
    expect(
      find.descendant(of: one, matching: find.textContaining('思考 中')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: two, matching: find.textContaining('思考 高')),
      findsOneWidget,
    );
    // 每行都有编辑 / 删除。
    expect(find.byKey(const ValueKey('ai-model-edit-one')), findsOneWidget);
    expect(find.byKey(const ValueKey('ai-model-edit-two')), findsOneWidget);
    expect(find.byKey(const ValueKey('ai-model-delete-one')), findsOneWidget);
    expect(find.byKey(const ValueKey('ai-model-delete-two')), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('编辑模型：独立模态含完整表单与四档思考力度', (tester) async {
    await pumpPanel(tester, debugAiConfig: multiModelConfig());

    await tester.tap(find.byKey(const ValueKey('ai-model-edit-two')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('model-editor-dialog')), findsOneWidget);
    expect(find.text('编辑模型'), findsOneWidget);
    expect(find.byKey(const ValueKey('model-editor-model')), findsOneWidget);
    expect(find.byKey(const ValueKey('model-editor-url')), findsOneWidget);
    expect(find.byKey(const ValueKey('model-editor-key')), findsOneWidget);
    expect(find.byKey(const ValueKey('model-editor-provider')), findsOneWidget);
    for (final effort in ['off', 'low', 'medium', 'high']) {
      expect(find.byKey(ValueKey('model-editor-effort-$effort')), findsOneWidget);
    }
    // 密钥输入不回显明文。
    final obscured = tester
        .widgetList<TextField>(find.byType(TextField))
        .where((field) => field.obscureText)
        .toList();
    expect(obscured, isNotEmpty, reason: 'API Key 必须是密码框');

    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('model-editor-dialog')), findsNothing);
    await unpump(tester);
  });

  testWidgets('新增模型：空表单保存给出可读错误，不关闭模态', (tester) async {
    await pumpPanel(tester, debugAiConfig: multiModelConfig());

    await tester.tap(find.byKey(const ValueKey('ai-model-add')));
    await tester.pumpAndSettle();
    expect(find.text('新增模型'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('model-editor-save')));
    await tester.pump();
    expect(
      find.text('接口地址 / 模型 / API 密钥都不能为空'),
      findsOneWidget,
    );
    expect(find.byKey(const ValueKey('model-editor-dialog')), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    await unpump(tester);
  });

  testWidgets('删除最后一个模型被拦下并给出提示', (tester) async {
    await pumpPanel(tester);
    await tester.tap(find.byKey(const ValueKey('ai-model-delete-default')));
    await tester.pump();
    expect(find.text('至少要保留一个模型'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('技能卡：默认展开，标题行整行切换，展开后三个纯图标按钮', (tester) async {
    await pumpPanel(tester, initialTab: 'skills');

    final header = find.byKey(const ValueKey('skills-header'));
    expect(header, findsOneWidget);
    // 进了「技能」这一栏就是为了看技能 ⇒ 默认展开。
    expect(find.byTooltip('刷新技能'), findsOneWidget);
    expect(find.byTooltip('新建技能'), findsOneWidget);
    expect(find.byTooltip('收起'), findsOneWidget);
    // 三个都是纯图标：没有文字标签按钮顶上来。
    expect(find.widgetWithText(TextButton, '刷新'), findsNothing);

    await tester.tap(find.byTooltip('收起'));
    await tester.pump();
    expect(find.byIcon(Icons.keyboard_arrow_down), findsOneWidget);
    expect(find.byTooltip('刷新技能'), findsNothing);

    // 点标题文字也能展开（标题行整行可点）：技能的卡片标题仍是「技能」，
    // 侧栏那一项已改名「能力与技能」（CMD-120B），这里点卡片里的那个。
    await tester.tap(
      find.descendant(
        of: find.byKey(const ValueKey('skills-header')),
        matching: find.text('技能'),
      ),
    );
    await tester.pump();
    expect(find.byTooltip('刷新技能'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('「能力与技能」栏：能力包段在技能卡上面（CMD-120B）', (tester) async {
    final client = FakeCapabilityPackClient(
      packs: const [
        CapabilityPackEntry(
          id: 'com.lunac.demo',
          name: '演示能力包',
          version: '0.9.1',
          abi: 3,
          source: 'market',
          scope: 'ai',
          bucket: 'market',
          targetDir: r'D:\data\plugins\com.lunac.demo',
        ),
      ],
    );
    await pumpPanel(
      tester,
      initialTab: 'skills',
      capabilityPackClient: client,
    );

    // 侧栏那一项已改名，栏 id 仍是 skills。
    expect(
      find.byKey(const ValueKey('ai-settings-category-skills')),
      findsOneWidget,
    );
    expect(find.text('能力与技能'), findsOneWidget);

    // 能力包段真的挂进来了，且读过了数据源。
    final packSection = find.byKey(const ValueKey('ai-settings-capability-pack'));
    expect(packSection, findsOneWidget);
    expect(find.text('能力包 (CapabilityPack abi: 3)'), findsOneWidget);
    expect(find.text('演示能力包'), findsOneWidget);
    expect(client.listCalls, greaterThan(0));

    // 位置：能力包段在技能卡之上（同一栏里「装来的能力」在前）。
    final packTop = tester.getTopLeft(packSection).dy;
    final skillsTop =
        tester.getTopLeft(find.byKey(const ValueKey('skills-header'))).dy;
    expect(packTop, lessThan(skillsTop));
    await unpump(tester);
  });

  testWidgets('技能卡：没有「重启 AI」，路径是具体值不是占位符', (tester) async {
    await pumpPanel(tester, initialTab: 'skills');

    expect(find.text('重启 AI'), findsNothing);
    // 无原生桥时 `dataDirectory()` 返回 null ⇒ 退回相对路径（CMD-047B：
    // 技能与自定义工具统一在 `plugin-data\ai\extensions`）。
    expect(find.text(r'plugin-data\ai\extensions'), findsOneWidget);
    expect(find.textContaining('<exe 根>'), findsNothing);
    // 空态如实说明，不是一片空白。
    expect(find.text('还没有技能。'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('技能行：标题与描述各一行省略，按钮按来源分三档', (tester) async {
    const longText =
        '这是一段很长很长的描述，用来验证描述只占一行并且以省略号收尾：'
        '用户写的 description 通常是一整句「什么时候该用我」，挤进一行必然截断，'
        '全文挂在 Tooltip 上。';
    await pumpPanel(
      tester,
      initialTab: 'skills',
      debugSkills: const SkillsSnapshot(
        hiddenBuiltinCount: 2,
        entries: [
          SkillEntry(
            key: 'code-review',
            name: '超长名字的内置技能用来验证标题只出省略号而且不会把整行顶出去',
            description: longText,
            builtin: true,
            status: 'builtin',
          ),
          SkillEntry(
            key: 'my-own',
            name: '我的技能',
            description: '自己写的',
            status: 'installed',
          ),
          SkillEntry(
            key: 'plugin:demo:lint',
            name: '插件技能',
            description: '随插件分发',
            status: 'plugin',
          ),
        ],
      ),
    );

    final title = tester.widget<Text>(
      find.byKey(const ValueKey('skill-title-code-review')),
    );
    expect(title.maxLines, 1, reason: '标题必须单行');
    expect(title.overflow, TextOverflow.ellipsis);

    final desc = tester.widget<Text>(
      find.byKey(const ValueKey('skill-desc-code-review')),
    );
    expect(desc.maxLines, 1, reason: '描述只占一行');
    expect(desc.overflow, TextOverflow.ellipsis);
    final tip = tester.widget<Tooltip>(
      find.ancestor(
        of: find.byKey(const ValueKey('skill-desc-code-review')),
        matching: find.byType(Tooltip),
      ),
    );
    expect(tip.message, longText);

    // 内置：查看 + 删除，不给编辑。
    final builtinRow = find.byKey(const ValueKey('skill-row-code-review'));
    expect(
      find.descendant(of: builtinRow, matching: find.text('查看')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: builtinRow, matching: find.text('编辑')),
      findsNothing,
      reason: '内置正文编在二进制里，改不了 ⇒ 不摆死按钮',
    );
    expect(
      find.byKey(const ValueKey('skill-delete-code-review')),
      findsOneWidget,
    );

    // 用户技能：编辑 + 删除。
    final ownRow = find.byKey(const ValueKey('skill-row-my-own'));
    expect(
      find.descendant(of: ownRow, matching: find.text('编辑')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: ownRow, matching: find.text('删除')),
      findsOneWidget,
    );

    // 插件技能：只读，连删除都不给。
    final pluginRow = find.byKey(const ValueKey('skill-row-plugin:demo:lint'));
    expect(pluginRow, findsOneWidget);
    expect(
      find.descendant(of: pluginRow, matching: find.text('删除')),
      findsNothing,
    );
    expect(
      find.descendant(of: pluginRow, matching: find.text('插件')),
      findsOneWidget,
    );

    // 有隐藏项 ⇒ 卡片底部给「恢复默认技能 (n)」。
    expect(find.byKey(const ValueKey('skills-restore')), findsOneWidget);
    expect(find.text('恢复默认技能 (2)'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('「工具」与「用量与成本」的路径行具体化，不含占位符', (tester) async {
    await pumpPanel(tester, initialTab: 'tools');

    expect(find.textContaining('<exe 根>'), findsNothing);
    expect(find.text(r'config\mcp.json'), findsOneWidget);
    // 「工具」栏三块卡片（CMD-125B2）：内置工具与权限 / 工具黑名单 / MCP 服务器。
    expect(find.text('内置工具与权限'), findsOneWidget);
    expect(find.textContaining('工具黑名单'), findsOneWidget);
    expect(find.text('MCP 服务器'), findsOneWidget);

    await openCategory(tester, 'cost');
    expect(find.text(r'config\pricing.json'), findsOneWidget);
    expect(find.text('打开 pricing.json'), findsOneWidget);
    expect(find.text('更新价格（让 agent 抓官方定价页）'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('Esc 关闭面板；返回按钮也关闭', (tester) async {
    var closed = 0;
    await pumpPanel(tester, onClose: () => closed++);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(closed, 1);

    await tester.tap(find.byTooltip('返回对话（Esc）'));
    await tester.pump();
    expect(closed, 2);
    await unpump(tester);
  });

  // ── CMD-063：头部只留「返回」+ 圆角浮起 ─────────────────────────────

  testWidgets('头部只剩左上角「返回」，右上角 × 已下线（CMD-063）', (tester) async {
    await pumpPanel(tester);

    expect(find.byKey(const ValueKey('ai-settings-close')), findsNothing);
    expect(find.byTooltip('返回对话（Esc）'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('面板外框是四角 12px + 一层投影（浮起的一块卡片）', (tester) async {
    await pumpPanel(tester);

    final frame = find.ancestor(
      of: find.byTooltip('返回对话（Esc）'),
      matching: find.byWidgetPredicate(
        (widget) =>
            widget is Container &&
            widget.decoration is BoxDecoration &&
            ((widget.decoration! as BoxDecoration).boxShadow?.isNotEmpty ??
                false),
      ),
    );
    expect(frame, findsOneWidget);
    final decoration =
        tester.widget<Container>(frame).decoration! as BoxDecoration;
    expect(decoration.borderRadius, BorderRadius.circular(12));
    expect(decoration.boxShadow, isNotEmpty, reason: '悬浮卡片要有投影');
    final shadow = decoration.boxShadow!.single;
    expect(shadow.blurRadius, 24);
    expect(shadow.offset, const Offset(0, 8));
    await unpump(tester);
  });

  testWidgets('AI 下拉：7+1 固定版式，多候选也不越界', (tester) async {
    await pumpPanel(tester, debugAiConfig: multiModelConfig());

    await tester.tap(find.byKey(const ValueKey('ai-model-add')));
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(
        of: find.byKey(const ValueKey('model-editor-provider')),
        matching: find.byIcon(Icons.expand_more),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('自定义'), findsOneWidget);
    final scrollArea = find.byKey(const ValueKey('ai-dropdown-scroll'));
    expect(scrollArea, findsOneWidget);
    expect(
      tester.getSize(scrollArea).height,
      lessThanOrEqualTo(224.0),
      reason: '滚动区最多 7 行 x 32px',
    );
    final surface = find
        .ancestor(of: scrollArea, matching: find.byType(Material))
        .first;
    expect(tester.getSize(surface).height, lessThanOrEqualTo(257.0));
    final heights = tester
        .widgetList<SizedBox>(
          find.descendant(of: scrollArea, matching: find.byType(SizedBox)),
        )
        .map((box) => box.height)
        .whereType<double>()
        .toSet();
    expect(heights, contains(32.0), reason: '每条候选固定 32px');
    expect(tester.takeException(), isNull);
    await unpump(tester);
  });

  // ── CMD-063：对话面板里的居中 75% × 75% 模态 ───────────────────────

  testWidgets('ChatPanel 把 AI 设置挂成居中卡片，点遮罩即关', (tester) async {
    // 800 x 600 的宿主：75% ⇒ 600 x 450，正好落在 520x400 的下界之上，
    // 两条「按比例」的断言都能真实成立（太小的宿主会被安全夹取吃掉）。
    await pumpChatPanel(tester);

    await tester.tap(find.bySemanticsLabel('AI 设置'));
    await tester.pumpAndSettle();

    final panel = find.byKey(const ValueKey('chat-ai-settings'));
    expect(panel, findsOneWidget);
    expect(
      find.byKey(const ValueKey('chat-ai-settings-barrier')),
      findsOneWidget,
    );
    // 右上角 × 已经下线，只剩左上角「返回」。
    expect(find.byKey(const ValueKey('ai-settings-close')), findsNothing);
    expect(find.byTooltip('返回对话（Esc）'), findsOneWidget);

    // 尺寸 = 浮层**可用盒**的 75% × 75%。ChatPanel 外框自己有一圈 1px 描边，
    // 所以浮层拿到的是 798 x 598 而不是宿主的 800 x 600（0.75 ⇒ 598.5 x 448.5）。
    final host = tester.getRect(find.byType(ChatPanel));
    final panelSize = tester.getSize(panel);
    expect(
      panelSize.width,
      moreOrLessEquals((host.width - 2) * 0.75, epsilon: 1),
    );
    expect(
      panelSize.height,
      moreOrLessEquals((host.height - 2) * 0.75, epsilon: 1),
    );
    expect(panelSize.width, moreOrLessEquals(600, epsilon: 2));
    expect(panelSize.height, moreOrLessEquals(450, epsilon: 2));

    // 居中：卡片到面板左右 / 上下两条留白相等。
    final rect = tester.getRect(panel);
    expect(
      rect.left - host.left,
      moreOrLessEquals(host.right - rect.right, epsilon: 0.5),
    );
    expect(
      rect.top - host.top,
      moreOrLessEquals(host.bottom - rect.bottom, epsilon: 0.5),
    );

    // 遮罩可点关闭：点左上角那块压暗区（离卡片边框 15px）。
    await tester.tapAt(const Offset(15, 15));
    await tester.pumpAndSettle();
    expect(panel, findsNothing);
    expect(tester.takeException(), isNull);

    await unpump(tester);
  });

  // ── CMD-081：列表式「人格」栏 ─────────────────────────────────────

  testWidgets('人格栏：新增按钮 / 作用域徽标 / 当前标记 / 编辑删除', (tester) async {
    await pumpPanel(
      tester,
      initialTab: 'persona',
      debugPersonas: personaStore(),
    );

    expect(find.byKey(const ValueKey('ai-persona-add-btn')), findsOneWidget);
    for (final id in ['calm', 'pet-one', 'dual']) {
      expect(find.byKey(ValueKey('ai-persona-row-$id')), findsOneWidget);
      expect(find.byKey(ValueKey('ai-persona-edit-$id')), findsOneWidget);
      expect(find.byKey(ValueKey('ai-persona-delete-$id')), findsOneWidget);
    }
    final calm = find.byKey(const ValueKey('ai-persona-row-calm'));
    expect(
      find.descendant(of: calm, matching: find.text('AI')),
      findsOneWidget,
    );
    expect(
      find.byKey(const ValueKey('ai-persona-active-ai-calm')),
      findsOneWidget,
    );
    final pet = find.byKey(const ValueKey('ai-persona-row-pet-one'));
    expect(
      find.descendant(of: pet, matching: find.text('桌宠')),
      findsOneWidget,
    );
    expect(
      find.byKey(const ValueKey('ai-persona-active-pet-pet-one')),
      findsOneWidget,
    );
    final dual = find.byKey(const ValueKey('ai-persona-row-dual'));
    expect(
      find.descendant(of: dual, matching: find.text('通用')),
      findsOneWidget,
    );
    expect(
      find.byKey(const ValueKey('ai-persona-active-ai-dual')),
      findsNothing,
    );
    // 行里有一句角色 / 提示词预览。
    expect(
      find.byKey(const ValueKey('ai-persona-preview-calm')),
      findsOneWidget,
    );
    await unpump(tester);
  });

  testWidgets('新增人格：8000 字计数实时更新，保存后回到列表', (tester) async {
    await pumpPanel(
      tester,
      initialTab: 'persona',
      debugPersonas: personaStore(),
    );

    await tester.tap(find.byKey(const ValueKey('ai-persona-add-btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('persona-editor-dialog')), findsOneWidget);
    expect(find.text('新增人格'), findsOneWidget);
    expect(find.text('0 / 8000'), findsOneWidget);

    await tester.enterText(
      find.byKey(const ValueKey('persona-editor-name')),
      '严谨工程师',
    );
    await tester.enterText(
      find.byKey(const ValueKey('persona-editor-role')),
      '代码审查',
    );
    await tester.enterText(
      find.byKey(const ValueKey('persona-editor-prompt')),
      '先看测试，再看实现。',
    );
    await tester.pump();
    expect(find.text('10 / 8000'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('persona-editor-save')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('persona-editor-dialog')), findsNothing);
    expect(find.text('严谨工程师'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('编辑人格：表单预填，保存后名称更新', (tester) async {
    await pumpPanel(
      tester,
      initialTab: 'persona',
      debugPersonas: personaStore(),
    );

    await tester.tap(find.byKey(const ValueKey('ai-persona-edit-dual')));
    await tester.pumpAndSettle();
    expect(find.text('编辑人格'), findsOneWidget);
    final name = tester.widget<TextField>(
      find.byKey(const ValueKey('persona-editor-name')),
    );
    expect(name.controller!.text, '双语助手');
    expect(
      find.byKey(const ValueKey('persona-editor-scope-both')),
      findsOneWidget,
    );
    expect(
      find.byKey(const ValueKey('persona-editor-effort-follow')),
      findsOneWidget,
    );

    await tester.enterText(
      find.byKey(const ValueKey('persona-editor-name')),
      '双语助手 v2',
    );
    await tester.tap(find.byKey(const ValueKey('persona-editor-save')));
    await tester.pumpAndSettle();
    expect(find.text('双语助手 v2'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('删除人格：行消失；最后一个人格被拦下', (tester) async {
    await pumpPanel(
      tester,
      initialTab: 'persona',
      debugPersonas: personaStore(),
    );

    await tester.tap(find.byKey(const ValueKey('ai-persona-delete-dual')));
    await tester.pump();
    expect(find.byKey(const ValueKey('ai-persona-row-dual')), findsNothing);
    await unpump(tester);

    await pumpPanel(
      tester,
      initialTab: 'persona',
      debugPersonas: const PersonaStore(
        personas: [
          PersonaPreset(id: 'only', name: '唯一人格', scope: 'ai'),
        ],
      ),
    );
    await tester.tap(find.byKey(const ValueKey('ai-persona-delete-only')));
    await tester.pump();
    expect(find.text('至少要保留一个人格'), findsOneWidget);
    expect(find.byKey(const ValueKey('ai-persona-row-only')), findsOneWidget);
    await unpump(tester);
  });
}
