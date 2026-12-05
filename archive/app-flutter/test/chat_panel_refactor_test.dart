// 2026-11-22 前端重构回归：
//   · `chat_panel.dart` 拆 part 之后 `_TaskDrawer` 的长标题不再撑破窄窗；
//   · 历史抽屉的即时搜索（`filterHistoryMeta` + 搜索条）行为；
//   · 公开入口仍可从 `package:lunac/search/chat_panel.dart` 取到（拆库不破坏调用方）。
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/agent.dart';
import 'package:lunac/platform/chat_history.dart';
import 'package:lunac/search/chat_markdown.dart';
import 'package:lunac/search/chat_model.dart';
import 'package:lunac/search/chat_panel.dart';
import 'package:lunac/search/sandbox_panel.dart';
import 'package:lunac/search/side_chat.dart';
import 'package:lunac/theme.dart';
import 'package:lunac/widgets/hover_reveal_button.dart';

/// 侧对话的假传输（不碰 FFI：测试机不一定有动态库）。
class _FakeSideTransport implements SideChatTransport {
  final StreamController<Map<String, dynamic>> _events =
      StreamController<Map<String, dynamic>>.broadcast();
  final List<String> sent = <String>[];
  bool _running = false;

  @override
  Stream<Map<String, dynamic>> get events => _events.stream;

  @override
  bool get running => _running;

  @override
  String? start() {
    _running = true;
    return null;
  }

  @override
  bool sendLine(String line) {
    if (!_running) {
      return false;
    }
    sent.add(line);
    return true;
  }

  @override
  void startPolling() {}

  @override
  void stopPolling() {}

  @override
  void dispose() => unawaited(_events.close());

  void emit(Map<String, dynamic> event) => _events.add(event);
}

ChatHistoryMeta meta(String title, {String id = 'x'}) => ChatHistoryMeta(
  id: id,
  title: title,
  createdAt: DateTime(2026, 11, 22),
  updatedAt: DateTime(2026, 11, 22),
  messageCount: 4,
);

/// 顶栏人格切换器用的注入人格库：AI / 桌宠 / 通用各一条。
PersonaStore chatPersonaStore() => const PersonaStore(
  activeAiId: 'calm',
  activePetId: 'pet-one',
  personas: [
    PersonaPreset(
      id: 'calm',
      name: '冷静顾问',
      scope: 'ai',
      role: '先确认事实再给结论',
      prompt: '只说你验证过的内容。',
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

/// 把被测控件按给定宽度摆在左上角（宽度就是这些用例要压测的边界）。
Future<void> pumpAtWidth(
  WidgetTester tester,
  Widget child, {
  double width = 340,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: Align(
          alignment: Alignment.topLeft,
          child: SizedBox(width: width, child: child),
        ),
      ),
    ),
  );
  await tester.pump();
  // RenderFlex 溢出会作为「failed assertion」被框架挂在 pending 里，取出来看。
  expect(tester.takeException(), isNull, reason: '$width px 下不允许出现布局溢出');
}

/// 往会话模型里塞一条工具调用（测试 ChatPanel 的流式渲染，不启动 agent）。
void seedToolUse(String id, String name, Map<String, dynamic> input) {
  chatSession.apply({
    'type': 'assistant',
    'message': {
      'content': [
        {'type': 'tool_use', 'id': id, 'name': name, 'input': input},
      ],
    },
  });
}

/// 塞一条工具结果；[error] = true 时按 `⚠` 前缀（与 agent 协议同形）。
void seedToolResult(String id, String text, {bool error = false}) {
  chatSession.apply({
    'type': 'user',
    'message': {
      'content': [
        {
          'type': 'tool_result',
          'tool_use_id': id,
          'content': text,
          'is_error': error,
        },
      ],
    },
  });
}

void main() {
  const longTitle =
      '把 search/chat_panel.dart 里的独立小组件拆成三个 part 文件，并且修掉任务抽屉在窄窗里的横向溢出问题，'
      '顺便给历史抽屉加上即时搜索与清空按钮，最后跑一遍 analyzer 与全部 widget 测试确认零问题、'
      '同时保证外部 import package:lunac/search/chat_panel.dart 的调用方完全不受影响。';

  testWidgets('任务抽屉在 340px 窄窗里长标题不溢出（带摘要）', (tester) async {
    expect(longTitle.length, greaterThan(120));

    await pumpAtWidth(
      tester,
      debugTaskDrawer(
        title: longTitle,
        thinkingChars: 1280,
        busy: true,
        pendingApprovals: 2,
      ),
    );

    // 标题仍然完整存在（视觉上省略一行），全文挂在 Tooltip 上。
    expect(find.text(longTitle), findsOneWidget);
    expect(tester.widget<Tooltip>(find.byType(Tooltip)).message, longTitle);
    final label = tester.widget<Text>(find.text(longTitle));
    expect(label.maxLines, 1);
    expect(label.overflow, TextOverflow.ellipsis);
    // 标题渲染宽度不会超过抽屉宽度（即真的被压缩了）。
    expect(tester.getSize(find.text(longTitle)).width, lessThanOrEqualTo(340));
    // 摘要与忙碌点都在（证明走的是「有摘要」分支）。
    expect(find.text('思考 1280 字 · 2 个待审批'), findsOneWidget);
  });

  testWidgets('任务抽屉在 340px 窄窗里长标题不溢出（无摘要分支）', (tester) async {
    await pumpAtWidth(tester, debugTaskDrawer(title: longTitle));

    expect(find.text(longTitle), findsOneWidget);
    expect(tester.getSize(find.text(longTitle)).width, lessThanOrEqualTo(340));
  });

  testWidgets('任务抽屉在 200px 极窄宽度下依然不溢出', (tester) async {
    await pumpAtWidth(
      tester,
      debugTaskDrawer(
        title: longTitle,
        thinkingChars: 9999,
        busy: true,
        pendingApprovals: 1,
      ),
      width: 200,
    );

    expect(tester.getSize(find.text(longTitle)).width, lessThanOrEqualTo(200));
  });

  testWidgets('压缩卡片折叠只占一行，展开后九段全在（CMD-045）', (tester) async {
    final record = CompactionRecord(
      summary: '## Goal\n补快照',
      sections: const {
        'goal': '补 chat.db 的压缩快照',
        'instructions': '- 不许改命令文档',
        'discoveries': 'trim_session 会把未知字段整段丢了',
        'reasoningDigest': '- 先保留快照再做裁剪',
        'attempts': '- 直接回灌 thinking 会 400',
        'accomplished': '已加保留逻辑',
        'relevantFiles': '- app-flutter/rust/src/chat_history.rs',
        'nextStep': '- 补 Dart 侧回灌',
        'coverage': '- 已读 rust 侧；Dart 侧未读',
      },
      conclusions: const ['trim_session 丢字段'],
      elided: 2,
      dropped: 9,
      pointersCount: 3,
      compactedAtMs: 1700000000000,
      focus: '滚动位置',
    );

    // 折叠态：只有那一行标题（九段正文不能以任何形式出现在树里）。
    await pumpAtWidth(
      tester,
      debugCompactionCard(record: record, expanded: false),
    );
    expect(find.textContaining('省略 2 个工具结果'), findsOneWidget);
    expect(find.textContaining('重点：滚动位置'), findsOneWidget);
    expect(find.text('目标'), findsNothing);
    expect(find.text('相关文件'), findsNothing);
    expect(find.text('展开'), findsOneWidget);

    // 展开态：五个段标题 + 已沉淀结论 + 脚注全都在，且正文可选择复制。
    await pumpAtWidth(
      tester,
      debugCompactionCard(record: record, expanded: true),
    );
    for (final key in CompactionRecord.sectionOrder) {
      expect(
        find.text(CompactionRecord.sectionTitles[key]!),
        findsOneWidget,
        reason: '九段都要渲染：$key',
      );
    }
    expect(find.text('已沉淀结论'), findsOneWidget);
    expect(find.textContaining('trim_session 丢字段'), findsOneWidget);
    expect(find.textContaining('回注 3 条可重跑调用'), findsOneWidget);
    expect(find.textContaining('2023-11-15'), findsOneWidget);
    expect(find.text('收起'), findsOneWidget);
    // 正文可选中：摘要里全是路径与命令，用户一定会来复制。
    expect(find.byType(SelectionArea), findsWidgets);
  });

  testWidgets('压缩卡片在 200px 极窄宽度下不溢出', (tester) async {
    await pumpAtWidth(
      tester,
      debugCompactionCard(
        record: CompactionRecord(
          summary: '## Goal\n${'很长的目标' * 40}',
          sections: {'goal': '很长的目标' * 40},
          elided: 1234,
          dropped: 5678,
          pointersCount: 90,
          compactedAtMs: 1700000000000,
          focus: '非常长的关注点说明' * 10,
        ),
        expanded: true,
      ),
      width: 200,
    );
  });

  testWidgets('专职子代理卡折叠时只占一行，展开后提示词 / 工具 / 步骤 / 报告全在（CMD-051）', (tester) async {
    final run = SubagentRun(
      taskId: 'task-1',
      toolUseId: 'tu-1',
      name: 'SQL 迁移审计',
      role: 'explore',
      description: '审计迁移脚本',
      customPrompt: '只报 blocking 级别' * 20,
      allowedTools: const ['Read', 'Glob', 'Grep'],
      reused: true,
      steps: const ['第 1 步：Glob', '第 2 步：Read'],
      running: false,
      elapsedMs: 4200,
      report: '发现 2 处 blocking 风险',
    );

    // 折叠态：名字 + 复用 + 能力 + 描述 + 用时都在，正文一块都不能出现。
    await pumpAtWidth(tester, debugSubagentTaskCard(run, suggestOpen: false));
    expect(find.text('SQL 迁移审计'), findsOneWidget);
    expect(find.text('复用'), findsOneWidget);
    expect(find.text('只读'), findsOneWidget);
    expect(find.text('审计迁移脚本'), findsOneWidget);
    expect(find.text('4.2s'), findsOneWidget);
    expect(find.text('专职提示词'), findsNothing);
    expect(find.text('汇报结果'), findsNothing);

    // 展开态：四段齐全，正文可选中复制。
    await pumpAtWidth(tester, debugSubagentTaskCard(run, suggestOpen: true));
    expect(find.text('专职提示词'), findsOneWidget);
    expect(find.text('允许工具'), findsOneWidget);
    expect(find.text('Read'), findsOneWidget);
    expect(find.text('执行步骤'), findsOneWidget);
    expect(find.text('第 2 步：Read'), findsOneWidget);
    expect(find.text('汇报结果'), findsOneWidget);
    expect(find.textContaining('发现 2 处 blocking'), findsOneWidget);
    // 提示词超过 140 字 ⇒ 有展开全文，默认只给两行。
    expect(find.text('展开全文'), findsOneWidget);
    expect(find.byType(SelectionArea), findsWidgets);
    // 零 emoji：卡片里不该出现任何 emoji 字符。
    for (final widget in tester.widgetList<Text>(find.byType(Text))) {
      final text = widget.data ?? '';
      expect(
        text.runes.any((r) => r >= 0x1F300 && r <= 0x1FAFF),
        isFalse,
        reason: 'UI 里不允许出现 emoji：$text',
      );
    }

    await tester.tap(find.text('展开全文'));
    await tester.pump();
    expect(find.text('收起'), findsOneWidget);
  });

  testWidgets('专职子代理卡在 200px 极窄宽度下不溢出', (tester) async {
    await pumpAtWidth(
      tester,
      debugSubagentTaskCard(
        SubagentRun(
          name: '一个特别特别长的专职子代理名字',
          role: 'research',
          description: '很长的描述' * 30,
          customPrompt: '很长的提示词' * 60,
          allowedTools: const ['WebSearch', 'WebFetch', 'Read', 'Grep'],
          steps: const ['第 1 步：WebSearch', '第 2 步：WebFetch'],
          running: true,
        ),
      ),
      width: 200,
    );
    expect(find.text('联网'), findsOneWidget);
  });

  testWidgets('展开压缩卡片不会把视口拽到底（滚动位置必须纹丝不动，CMD-045R）', (tester) async {
    // 缺陷：`_toggleCompaction` 展开时调了 `_scrollToEnd(force: true)` ——
    // 用户想在卡片处读，视口却被一路拽到最底部。这里用真实面板量 offset。
    chatSession.clear();
    chatSession.addUser('先压一次上下文');
    chatSession.apply({
      'type': 'system',
      'subtype': 'context_compacted',
      'elided': 2,
      'dropped': 9,
      'summary': '## Goal\n补快照',
      'sections': {
        'goal': '补 chat.db 的压缩快照',
        'instructions': '- 不许改命令文档',
        'discoveries': 'trim_session 会把未知字段整段丢了',
        'accomplished': '已加保留逻辑',
        'relevantFiles': '- app-flutter/rust/src/chat_history.rs',
      },
      'conclusions': ['trim_session 丢字段'],
      'pointersCount': 3,
      'compactedAtMs': 1700000000000,
      'focus': '滚动位置',
    });
    // 卡片下方堆足内容，确保「跳到底」是可观测的（否则 maxScrollExtent 就是 0）。
    for (var index = 0; index < 12; index++) {
      chatSession.addNotice('压缩之后的第 $index 条旁注，用来把列表撑长。');
    }

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 640,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    // CMD-077：压缩卡现在嵌在回合执行过程里。先展开任务抽屉。
    expect(find.byIcon(Icons.compress), findsNothing);
    await tester.tap(find.byIcon(Icons.checklist_rtl));
    await tester.pump();
    expect(find.byIcon(Icons.compress), findsOneWidget);

    final listFinder = find
        .ancestor(
          of: find.byIcon(Icons.compress),
          matching: find.byType(ListView),
        )
        .first;
    final controller = tester.widget<ListView>(listFinder).controller!;
    // 卡片在顶部：此刻 offset 就是 0，展开后必须还是 0。
    expect(controller.offset, 0);
    expect(controller.position.maxScrollExtent, greaterThan(0));

    await tester.tap(find.byIcon(Icons.compress));
    await tester.pump();
    // 让任何 animateTo（以前是 160ms）有机会跑完 —— 真有跳转这里必然暴露。
    await tester.pump(const Duration(milliseconds: 400));

    expect(controller.offset, 0, reason: '展开压缩卡片不得改变滚动位置（旧实现会 force 到底）');
    // 展开确实生效了（否则这条用例什么都没证明）。
    expect(find.text('目标'), findsOneWidget);

    await tester.tap(find.byIcon(Icons.compress));
    await tester.pump(const Duration(milliseconds: 400));
    expect(controller.offset, 0, reason: '收起同样不得滚到底');
    expect(find.text('目标'), findsNothing);

    chatSession.clear();
    await tester.pump();
  });

  test('filterHistoryMeta：空查询原样返回，非空按 textMatches 过滤', () {
    final all = [
      meta('晴天', id: 'a'),
      meta('Refactor chat panel', id: 'b'),
      meta('音乐播放器', id: 'c'),
    ];

    expect(identical(filterHistoryMeta(all, ''), all), isTrue);
    expect(identical(filterHistoryMeta(all, '   '), all), isTrue);

    // 中文包含
    expect(filterHistoryMeta(all, '晴').map((m) => m.id), ['a']);
    expect(filterHistoryMeta(all, '音乐').map((m) => m.id), ['c']);
    // 英文包含 / 子序列（有无 Rust 桥接都必须一致）
    expect(filterHistoryMeta(all, 'chat').map((m) => m.id), ['b']);
    expect(filterHistoryMeta(all, 'rcp').map((m) => m.id), ['b']);
    // 不命中
    expect(filterHistoryMeta(all, 'zzzz'), isEmpty);
    expect(filterHistoryMeta(all, '晴天x'), isEmpty);
  });

  testWidgets('历史搜索条：占位文案 / 清空键 / 回传输入', (tester) async {
    final controller = TextEditingController();
    final query = <String>[];
    var cleared = 0;

    Widget harness(String current) => MaterialApp(
      home: Scaffold(
        body: Column(
          children: [
            debugHistorySearchBar(
              controller: controller,
              query: current,
              onChanged: query.add,
              onClear: () {
                cleared++;
                controller.clear();
                query.add('');
              },
            ),
          ],
        ),
      ),
    );

    await tester.pumpWidget(harness(''));
    expect(find.text('搜索对话记录…'), findsOneWidget);
    expect(find.byIcon(Icons.search), findsOneWidget);
    expect(find.byIcon(Icons.close), findsNothing, reason: '空查询不出清空键');

    await tester.pumpWidget(harness('晴天'));
    await tester.pump();
    expect(find.byIcon(Icons.close), findsOneWidget);

    await tester.enterText(find.byType(TextField), '晴天');
    await tester.pump();
    expect(query, contains('晴天'));

    await tester.tap(find.byIcon(Icons.close));
    await tester.pump();
    expect(cleared, 1);
    expect(controller.text, isEmpty);

    await tester.pumpWidget(harness(''));
    await tester.pump();
    expect(find.byIcon(Icons.close), findsNothing);
    expect(find.text('搜索对话记录…'), findsOneWidget);
  });

  test('拆库后公开入口不变：`chat_panel.dart` 仍导出 ChatPanel', () {
    // 本文件能编译即说明 `package:lunac/search/chat_panel.dart` 的导入面没变
    // （`ChatPanel` 与 `AttachmentTextEditingController` 等公开符号照旧可用）。
    final controller = AttachmentTextEditingController(text: 'hi');
    expect(controller.text, 'hi');
    controller.dispose();
    expect(ChatPanel, isNotNull);
  });

  // ── CMD-038 ① 斜杠命令改名 `/goal` ───────────────────────────────

  test('/goal 被识别成斜杠命令，旧的长任务命令不再存在', () {
    expect(debugSlashCommandName('/goal'), 'goal');
    expect(debugSlashCommandName('/goal 每天早上 9 点汇总昨天的改动'), 'goal');
    expect(debugSlashCommandName('/GOAL 大小写不敏感'), 'goal');

    // 旧命令必须彻底消失：既不再被拦截（会当普通文本发给模型），也不在候选清单里。
    // 名字用插值拼出来，免得本文件自己成为「还有那串字面量」的唯一残骸。
    final retired = '/long${'task'}';
    expect(debugSlashCommandName(retired), isNull);
    expect(debugSlashCommandName('$retired 建一条'), isNull);
    expect(
      debugSlashCompletions.any((item) => item.toLowerCase().contains('task')),
      isFalse,
      reason: '旧命令的名字里带 task，候选清单里不许再有它',
    );
    expect(debugSlashCompletions, contains('/goal'));
  });

  test('斜杠候选清单里只有 /goal，没有退役那条', () {
    final joined = debugSlashCompletions.join(' ').toLowerCase();
    expect(joined.contains('long${'task'}'), isFalse);
    expect(joined.contains('/goal'), isTrue);
  });

  // ── CMD-044 控制台命令扩容 ───────────────────────────────────────

  test('28 条命令全在表里，且顺序按分组（会话 → 开关 → 工作区 → 帮助）', () {
    const expected = [
      '/new',
      '/sessions',
      '/fork',
      '/compact',
      '/undo',
      '/export',
      '/btw',
      '/status',
      '/cost',
      '/mode',
      '/profile',
      '/think',
      '/second-review',
      '/skill-memory',
      '/ptc',
      '/fold',
      '/workspace',
      '/tools',
      '/mcp',
      '/skills',
      '/persona',
      '/memory',
      '/security',
      '/diff',
      '/review',
      '/init',
      '/goal',
      '/help',
    ];
    expect(debugSlashCommandNames, expected);
  });

  test('别名折算到规范名，未知名字一律不拦截', () {
    expect(debugSlashCommandName('/clear'), 'new');
    expect(debugSlashCommandName('/resume'), 'sessions');
    expect(debugSlashCommandName('/rewind'), 'undo');
    expect(debugSlashCommandName('/usage'), 'cost');
    expect(debugSlashCommandName('/permissions full'), 'profile');
    expect(debugSlashCommandName('/review-guard on'), 'second-review');
    // 规范名本身也必须认得（表里漏一条就会在这里红）。
    for (final name in debugSlashCommandNames) {
      expect(debugSlashCommandName(name), name.substring(1));
    }
    expect(debugSlashCanonical('/CLEAR'), 'new');
    expect(debugSlashCommandName('/foobar'), isNull);
    expect(debugSlashCommandName('/nope'), isNull);
    expect(debugSlashCommandName(' /new'), isNull);
  });

  test('每条命令都归了组，斜杠菜单靠它画分组标题', () {
    for (final name in debugSlashCommandNames) {
      expect(
        debugSlashCategory(name.substring(1)),
        isNotEmpty,
        reason: '$name 没有分组标题',
      );
    }
    expect(debugSlashCategory('think'), '运行开关');
    expect(debugSlashCategory('security'), '工作区、工具与工作流');
    expect(debugSlashCategory('help'), '帮助');
    // CMD-046：侧对话归在会话分组，紧跟 /export。
    expect(debugSlashCategory('btw'), '会话与上下文');
    expect(debugSlashCommandName('/btw'), 'btw');
    expect(debugSlashCommandName('/btw 这个函数在干嘛'), 'btw');
  });

  test('「更多设置」浮层与它的四页已整栏搬进 AiSettingsPanel', () {
    // CMD-059：`_buildMoreMenu` / `_buildMoreProfilePage` 等四页自 `chat_panel.dart`
    // 移出，改成 `AiSettingsPanel`（`ai_settings_panel.dart`）的 7 个分类。
    final source = File('lib/search/chat_panel.dart').readAsStringSync();
    for (final gone in [
      '_buildMoreMenu',
      '_buildMoreTabs',
      '_buildMorePage',
      '_buildMoreProfilePage',
      '_buildMoreWorkspacePage',
      '_buildMoreToolsPage',
      '_buildMorePersonaPage',
    ]) {
      expect(
        source.contains(gone),
        isFalse,
        reason: '$gone 应该已经搬去 ai_settings_panel.dart',
      );
    }
    // 入口还在：对话面板挂的是整面 AI 设置面板。
    expect(source.contains('AiSettingsPanel('), isTrue);

    // CMD-044 的老口径：那四个开关只在斜杠命令里。
    final commands = File('lib/search/chat_panel.dart').readAsStringSync();
    for (final label in ['第二模型预审', '技能记忆', '脚本批处理', '细节折叠']) {
      expect(commands.contains(label), isTrue);
    }
  });

  // ── CMD-038 ④ 折叠 / 展开时小输出的位置 ───────────────────────────

  testWidgets('折叠时最新小输出贴在任务条下方，展开时回到它的时间位置', (tester) async {
    // 时间顺序：小输出 1 → 工具 1 → 小输出 2 → 工具 2。
    // 折叠：只该看到「小输出 2」（最新那句）贴在条下；展开：两条都各自在自己的位置，
    // 且不许跳到底部、不许重复。
    final drawer = debugTaskDrawer(
      title: '做一个任务',
      collapsedFooter: const Text('小输出 2'),
      children: const [
        Text('小输出 1'),
        Text('工具 1'),
        Text('小输出 2'),
        Text('工具 2'),
      ],
    );
    await pumpAtWidth(tester, drawer);

    // 折叠态：正文里只有 footer 那句。
    expect(find.text('小输出 2'), findsOneWidget);
    expect(find.text('小输出 1'), findsNothing);
    final headerY = tester.getTopLeft(find.text('做一个任务')).dy;
    final footerY = tester.getTopLeft(find.text('小输出 2')).dy;
    expect(footerY, greaterThan(headerY), reason: '折叠态预览必须在标题条下方');

    // 展开：点标题。
    await tester.tap(find.text('做一个任务'));
    await tester.pump();

    expect(find.text('小输出 1'), findsOneWidget);
    expect(find.text('小输出 2'), findsOneWidget, reason: '不许重复');
    final y1 = tester.getTopLeft(find.text('小输出 1')).dy;
    final t1 = tester.getTopLeft(find.text('工具 1')).dy;
    final y2 = tester.getTopLeft(find.text('小输出 2')).dy;
    final t2 = tester.getTopLeft(find.text('工具 2')).dy;
    expect(y1, lessThan(t1), reason: '小输出 1 必须停在工具 1 之前');
    expect(t1, lessThan(y2), reason: '小输出 2 必须停在工具 1 之后');
    expect(y2, lessThan(t2), reason: '小输出 2 不许被挪到底部（它在工具 2 之前）');
  });

  testWidgets('展开态显式小总结补在末尾，折叠态优先显示它', (tester) async {
    final drawer = debugTaskDrawer(
      title: '两步任务',
      collapsedFooter: const Text('作者结论'),
      explicitSummary: const Text('作者结论'),
      children: const [Text('中间过程')],
    );
    await pumpAtWidth(tester, drawer);

    // 折叠：只看得到结论（预览），过程收起来。
    expect(find.text('作者结论'), findsOneWidget);
    expect(find.text('中间过程'), findsNothing);

    await tester.tap(find.text('两步任务'));
    await tester.pump();
    expect(find.text('中间过程'), findsOneWidget);
    expect(find.text('作者结论'), findsOneWidget, reason: '显式结论只在展开态补一次，不重复');
    expect(
      tester.getTopLeft(find.text('中间过程')).dy,
      lessThan(tester.getTopLeft(find.text('作者结论')).dy),
    );
  });

  testWidgets('有待审批时强制摊开，折叠预览不显示', (tester) async {
    await pumpAtWidth(
      tester,
      debugTaskDrawer(
        title: '等确认',
        pendingApprovals: 1,
        collapsedFooter: const Text('最新一句'),
        children: const [Text('待审批卡片')],
      ),
    );
    expect(find.text('待审批卡片'), findsOneWidget, reason: '待审批必须可视');
    expect(find.text('最新一句'), findsNothing, reason: '展开态不显示折叠预览');
  });

  // ── CMD-053 ③ 小任务执行中的进度点必须贴在**最右端** ────────────────
  //
  // 退化的形态很具体：`Flexible(loose)` + `Spacer` 都只按 intrinsic 宽度分配，
  // 余量没人要 ⇒ 小圈停在中间、右侧空出一大片。两条用例（有摘要 / 无摘要）
  // 都按「圆心超过容器宽度 85%」判定。
  for (final withSummary in [false, true]) {
    final label = withSummary ? '（带摘要）' : '（无摘要）';
    testWidgets('任务条忙碌点在容器最右端 $label', (tester) async {
      await pumpAtWidth(
        tester,
        debugTaskDrawer(
          title: '拆文件',
          busy: true,
          thinkingChars: withSummary ? 1280 : 0,
          pendingApprovals: withSummary ? 2 : 0,
        ),
      );

      // CMD-130C：忙碌点从 60fps 转圈换成变频脉冲（SteppedPulse）。
      final dot = find.byType(SteppedPulse);
      expect(dot, findsOneWidget, reason: 'busy 时必须有一颗进度点');
      final box = tester.getRect(find.byType(InkWell).first);
      final center = tester.getCenter(dot);
      expect(
        center.dx,
        greaterThan(box.left + box.width * 0.85),
        reason:
            '进度点圆心必须落在右侧 15% 以内，实测 ${center.dx} / ${box.width} (left=${box.left})',
      );
      expect(center.dx, lessThanOrEqualTo(box.right), reason: '进度点不许溢出容器右边界');
    });
  }

  // ── CMD-043 ① 任务条标题：从不闪用户原话，done 之后立刻接下一个待办 ──

  test('任务条标题优先级：待办阶段 > 下一个待办 > 忙时中性词 > 用户提问', () {
    // 显式待办阶段在最前：有阶段标题时就用它。
    expect(
      sectionTitleFor(
        phaseTitle: '第一步：读代码',
        nextTodoTitle: '第二步：改模型',
        busy: true,
        taskTitle: '把三件事都做完',
      ),
      '第一步：读代码',
    );
    // `TaskPhase(done)` 之后没有阶段标题 ⇒ 立刻用待办清单里下一个进行中的项。
    expect(
      sectionTitleFor(
        phaseTitle: '  ',
        nextTodoTitle: '第二步：改模型',
        busy: true,
        taskTitle: '把三件事都做完',
      ),
      '第二步：改模型',
    );
    // 连待办清单都没有、但回合还在跑 ⇒ 中性标题，**绝不**是用户原话。
    expect(
      sectionTitleFor(
        phaseTitle: '',
        nextTodoTitle: null,
        busy: true,
        taskTitle: '把三件事都做完',
      ),
      '执行过程',
    );
    // 回合已收口且没有任何待办来源 ⇒ 才退回用户提问的概括。
    expect(
      sectionTitleFor(
        phaseTitle: '',
        nextTodoTitle: '',
        busy: false,
        taskTitle: '把三件事都做完',
      ),
      '把三件事都做完',
    );
    expect(
      sectionTitleFor(
        phaseTitle: '',
        nextTodoTitle: null,
        busy: false,
        taskTitle: '   ',
      ),
      '过程记录',
    );
  });

  test('多待办回合里，标题从 Todo #1 直接跳到 Todo #2（中间不出现用户原话）', () {
    const prompt = '把三件事都做完，顺便把测试补上';
    final model = ChatModel()..addUser(prompt);
    final userTitle = summarizeTaskTitle(prompt);
    model.apply({
      'type': 'assistant',
      'message': {
        'content': [
          {
            'type': 'tool_use',
            'id': 't1',
            'name': 'TodoWrite',
            'input': {
              'todos': [
                {'content': '第一步：读代码', 'status': 'in_progress'},
                {'content': '第二步：改模型', 'status': 'pending'},
              ],
            },
          },
          {
            'type': 'tool_use',
            'id': 'p1',
            'name': 'TaskPhase',
            'input': {'state': 'start', 'title': '第一步：读代码'},
          },
        ],
      },
    });

    // 标题序列：每走一步都按面板的真实取值顺序算一次。
    String titleNow() => sectionTitleFor(
      phaseTitle: '',
      nextTodoTitle: model.nextActiveTodoTitle(),
      busy: model.busy,
      taskTitle: userTitle,
    );

    expect(titleNow(), '第一步：读代码');

    model.apply({
      'type': 'assistant',
      'message': {
        'content': [
          {
            'type': 'tool_use',
            'id': 'p2',
            'name': 'TaskPhase',
            'input': {'state': 'done', 'summary': '第一步完成'},
          },
        ],
      },
    });
    // done 之后待办清单还没推进：这里是旧清单里的「第一步」仍是 in_progress，
    // 所以标题仍是它 —— 关键是**不许**变成用户原话。
    expect(titleNow(), isNot(userTitle));

    model.apply({
      'type': 'assistant',
      'message': {
        'content': [
          {
            'type': 'tool_use',
            'id': 't2',
            'name': 'TodoWrite',
            'input': {
              'todos': [
                {'content': '第一步：读代码', 'status': 'completed'},
                {'content': '第二步：改模型', 'status': 'in_progress'},
              ],
            },
          },
        ],
      },
    });
    expect(titleNow(), '第二步：改模型', reason: 'done 之后立刻接 Todo #2');
    expect(titleNow(), isNot(userTitle));
  });

  // ── CMD-043 ② 待发送队列卡片 ──────────────────────────────────────

  testWidgets('队列卡片列出每条待发送消息，并提供插话 / 编辑 / 取消 / 清空', (tester) async {
    final items = <QueuedChatMessage>[
      const QueuedChatMessage(
        id: 'q1',
        text: '排队的第一条',
        attachments: ['C:/tmp/a.txt'],
        createdAtMs: 1,
      ),
      const QueuedChatMessage(id: 'q2', text: '排队的第二条', createdAtMs: 2),
    ];
    final cancelled = <String>[];
    final steered = <String>[];
    final edited = <String>[];
    var cleared = 0;

    await pumpAtWidth(
      tester,
      debugQueuedCard(
        items: items,
        busy: true,
        onCancel: (item) => cancelled.add(item.id),
        onSteer: (item) => steered.add(item.id),
        onEditBack: (item) => edited.add(item.id),
        onClear: () => cleared++,
      ),
      width: 520,
    );

    expect(find.text('待发送队列 (2)'), findsOneWidget);
    expect(find.text('排队的第一条'), findsOneWidget);
    expect(find.text('排队的第二条'), findsOneWidget);
    expect(find.text('1 个附件'), findsOneWidget, reason: '附件数要看得到');
    expect(find.text('当前回复完成后自动发送'), findsOneWidget);
    expect(find.text('发送下一条'), findsNothing, reason: '忙时没有手动发送键');

    // 第一行的三个动作键（插话 / 编辑 / 取消）。
    final firstRow = find.byKey(const ValueKey('chat-queued-row-q1'));
    expect(firstRow, findsOneWidget);
    await tester.tap(
      find.descendant(of: firstRow, matching: find.byIcon(Icons.bolt)),
    );
    await tester.tap(
      find.descendant(of: firstRow, matching: find.byIcon(Icons.edit_outlined)),
    );
    await tester.tap(
      find.descendant(of: firstRow, matching: find.byIcon(Icons.close)),
    );
    await tester.pump();

    expect(steered, ['q1']);
    expect(edited, ['q1']);
    expect(cancelled, ['q1']);

    await tester.tap(find.text('清空'));
    await tester.pump();
    expect(cleared, 1);
  });

  testWidgets('生成中点发送 ⇒ 只进队列卡片，对话流里不出现用户气泡', (tester) async {
    chatSession.clear();
    chatSession.addUser('第一问（这一轮还在跑）');
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    final entriesBefore = chatSession.entries.length;
    final field = find.byType(TextField);
    await tester.enterText(field, '第二轮想说的');
    await tester.pump();
    // CMD-080：忙时右下角是「停止」，排队发送走 Enter（与输入框键盘契约一致）。
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();

    // 进了队列。
    expect(chatSession.queuedMessages.map((item) => item.text).toList(), [
      '第二轮想说的',
    ]);
    // 对话流一条都没多（关键：不打断在跑的回合）。
    expect(chatSession.entries.length, entriesBefore);
    // 输入框被清空，卡片出现并显示那条消息。
    expect(tester.widget<TextField>(field).controller?.text, isEmpty);
    expect(find.text('待发送队列 (1)'), findsOneWidget);
    expect(find.text('第二轮想说的'), findsOneWidget);
    expect(find.text('当前回复完成后自动发送'), findsOneWidget);

    // 取消：出队、卡片消失，对话流依旧没多。
    await tester.tap(find.byIcon(Icons.close));
    await tester.pump();
    expect(chatSession.queuedMessages, isEmpty);
    expect(find.text('待发送队列 (1)'), findsNothing);
    expect(chatSession.entries.length, entriesBefore);

    chatSession.clear();
    await tester.pump();
  });

  testWidgets('「放回输入框」把队列那条还原成正文并带上附件', (tester) async {
    chatSession.clear();
    chatSession.addUser('第一问（还在跑）');
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    chatSession.enqueueMessage('要改的那条');
    // 队列是模型侧的；面板刷新的时机在 `_send` 里，这里用一次发送把卡片带出来。
    await tester.enterText(find.byType(TextField), '顺手排队的一条');
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(find.text('待发送队列 (2)'), findsOneWidget);

    // 把「要改的那条」放回输入框（它排在第一行）。id 是全局自增的，所以按位置取。
    await tester.tap(find.byIcon(Icons.edit_outlined).first);
    await tester.pump();

    expect(chatSession.queuedMessages.map((item) => item.text).toList(), [
      '顺手排队的一条',
    ]);
    final field = tester.widget<TextField>(find.byType(TextField));
    expect(field.controller?.text, '要改的那条');

    chatSession.clear();
    await tester.pump();
  });

  testWidgets('暂停后队列卡片保留并允许手动发下一条', (tester) async {
    var sent = 0;
    await pumpAtWidth(
      tester,
      debugQueuedCard(
        items: const [
          QueuedChatMessage(id: 'q1', text: '停住的一条', createdAtMs: 1),
        ],
        busy: false,
        onSendNext: () => sent++,
      ),
      width: 520,
    );
    expect(find.text('待发送队列 (1)'), findsOneWidget);
    expect(find.text('已暂停，可手动发送或编辑'), findsOneWidget);
    await tester.tap(find.text('发送下一条'));
    await tester.pump();
    expect(sent, 1);
  });

  test('只有干净收口才自动出队：暂停 / 出错 / 用户停止一律保留队列', () {
    final clean = {'type': 'result', 'subtype': 'success'};
    expect(shouldDequeueAfterTurn(event: clean), isTrue);
    // 暂停（用户按停止后 agent 回的那条）不自动发下一条。
    expect(
      shouldDequeueAfterTurn(event: {'type': 'result', 'subtype': 'paused'}),
      isFalse,
    );
    // 出错收尾也不自动发：先把错误看清楚。
    expect(
      shouldDequeueAfterTurn(event: {'type': 'result', 'is_error': true}),
      isFalse,
    );
    // 本地按过停止键（「正在停止…」还没解除）同样保留。
    expect(shouldDequeueAfterTurn(event: clean, wasStopping: true), isFalse);
    expect(shouldDequeueAfterTurn(event: clean, stopping: true), isFalse);
  });

  test('空闲时收到的压缩回执也要落盘（CMD-045）', () {
    // 判据只认 system/context_compacted：它既不 busy 也没「回合收口」，
    // 不补一次立即落盘，卡片就只活在内存里，切会话 / 重启即丢。
    expect(
      isCompactionEvent({
        'type': 'system',
        'subtype': 'context_compacted',
        'elided': 2,
        'dropped': 9,
      }),
      isTrue,
    );
    expect(
      isCompactionEvent({'type': 'system', 'subtype': 'history_set'}),
      isFalse,
    );
    expect(
      isCompactionEvent({'type': 'result', 'subtype': 'context_compacted'}),
      isFalse,
    );
  });

  test('/compact 的关注点原样拼回去，无参数时空串', () {
    expect(compactionFocus(const []), '');
    expect(compactionFocus(const ['滚动位置']), '滚动位置');
    expect(compactionFocus(const ['滚动', '位置']), '滚动 位置');
    expect(compactionFocus(const ['  ']), '');
  });

  // ── CMD-043 ③ 长输入不再卡：控制器快径 + 输入框高度上限 ────────────

  testWidgets('长纯文本走叶子 TextSpan 快径，附件占位符仍渲染成胶囊', (tester) async {
    final plain = '长' * 6000;
    final controller = debugAttachmentController(plain);
    late TextSpan plainSpan;
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) {
            plainSpan = controller.buildTextSpan(
              context: context,
              style: const TextStyle(fontSize: 13),
              withComposing: false,
            );
            return const SizedBox.shrink();
          },
        ),
      ),
    );
    // 快径：一段叶子 span（无子节点），文本原样。
    expect(plainSpan.children, isNull, reason: '长纯文本不许拆成子 span 数组');
    expect(plainSpan.text, plain);

    final withAttachment = debugAttachmentController(
      '看看 [[file:C:/tmp/a.txt]] 这个文件',
    );
    final attachmentSpan = withAttachment.buildTextSpan(
      context: tester.element(find.byType(SizedBox)),
      style: const TextStyle(fontSize: 13),
      withComposing: false,
    );
    expect(attachmentSpan.children, isNotNull);
    expect(attachmentSpan.toPlainText(), contains('a.txt'));
    controller.dispose();
    withAttachment.dispose();
  });

  testWidgets('输入框宽窗严格 6/6 行、窄窗 2/6 行，高度不再无界长高', (tester) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1248, 1000);
    addTearDown(tester.view.reset);
    chatSession.clear();
    chatSession.addUser('先占住一个回合');

    Future<void> pumpAt(double width) async {
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: SizedBox(
              width: width,
              height: 900,
              child: ChatPanel(onClose: () {}, autoStart: false),
            ),
          ),
        ),
      );
      await tester.pump();
    }

    // CMD-109：宽窗（>= 640 且非矮窗）严格 6 行，超出行数内部滚动。
    await pumpAt(1200);
    final field = find.byType(TextField);
    expect(field, findsOneWidget);
    var box = tester.widget<ConstrainedBox>(
      find.ancestor(of: field, matching: find.byType(ConstrainedBox)).first,
    );
    expect(box.constraints.minHeight, 164);
    expect(box.constraints.maxHeight, 260);
    var textField = tester.widget<TextField>(field);
    expect(textField.minLines, 6);
    expect(textField.maxLines, 6, reason: 'CMD-109：可见区域严格 6 行');
    expect(textField.expands, isFalse, reason: '高度交给外框约束，不再按行数估算');

    // 窄窗（预览展开后的 ~500px 主对话）：退回 2/6 行，聊天可视高度优先。
    await pumpAt(520);
    box = tester.widget<ConstrainedBox>(
      find.ancestor(of: field, matching: find.byType(ConstrainedBox)).first,
    );
    expect(box.constraints.minHeight, 44);
    expect(box.constraints.maxHeight, 168);
    textField = tester.widget<TextField>(field);
    expect(textField.minLines, 2);
    expect(textField.maxLines, 6);

    chatSession.clear();
    await tester.pump();
  });

  // ── CMD-109：6 行输入 + 锁展开按钮 + 欢迎块光学居中 ────────────────

  testWidgets('CMD-109 悬停按钮锁展开：无指针也停在展开态，解锁后收回', (tester) async {
    Widget harness({required bool locked}) => MaterialApp(
      home: Scaffold(
        body: Center(
          child: HoverRevealActionButton(
            key: const ValueKey('cmd109-lock'),
            icon: Icons.description_outlined,
            label: '文件',
            lockedExpanded: locked,
            onPressed: () {},
          ),
        ),
      ),
    );

    await tester.pumpWidget(harness(locked: true));
    // 锁定态首帧即可见：宽度已经让出标签。
    final lockedWidth = tester
        .getSize(find.byKey(const ValueKey('cmd109-lock')))
        .width;
    expect(lockedWidth, greaterThan(hoverRevealButtonHeight));

    await tester.pumpAndSettle();
    expect(
      tester.getSize(find.byKey(const ValueKey('cmd109-lock'))).width,
      lockedWidth,
      reason: '锁定态不随动画回落',
    );

    // 解锁 + 没有指针悬停 ⇒ 平滑收回 28px 静默态。
    await tester.pumpWidget(harness(locked: false));
    await tester.pumpAndSettle();
    expect(
      tester.getSize(find.byKey(const ValueKey('cmd109-lock'))).width,
      hoverRevealButtonHeight,
    );
  });

  testWidgets('CMD-109 宽窗欢迎块整体下移 84px（矮窗不动）', (tester) async {
    chatSession.clear();
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1248, 1000);
    addTearDown(tester.view.reset);

    // 欢迎块外层是否套了 `EdgeInsets.only(top: 84)`：宽高都够才套。
    Future<bool> hasOpticalOffset(double height) async {
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: SizedBox(
              width: 1200,
              height: height,
              child: ChatPanel(onClose: () {}, autoStart: false),
            ),
          ),
        ),
      );
      await tester.pump();
      final title = find.byKey(const ValueKey('chat-welcome-title'));
      expect(title, findsOneWidget);
      final offsets = tester
          .widgetList<Padding>(
            find.ancestor(of: title, matching: find.byType(Padding)),
          )
          .map((p) => p.padding)
          .whereType<EdgeInsets>()
          .where((e) => e.top == 84)
          .toList();
      await tester.pumpWidget(const SizedBox.shrink());
      return offsets.isNotEmpty;
    }

    expect(await hasOpticalOffset(900), isTrue, reason: '宽 1200 / 高 900 下移');
    expect(await hasOpticalOffset(700), isFalse, reason: '矮窗不下移');
    chatSession.clear();
  });

  // ── CMD-043 ④ 用户气泡可拖选复制 ──────────────────────────────────

  testWidgets('用户气泡正文包在 SelectionArea 里，动作按钮留在选区外', (tester) async {
    await pumpAtWidth(
      tester,
      debugUserBubble(text: '这是我写的一段提问，应该能拖选复制其中任意一段。', onRewind: () {}),
      width: 620,
    );

    final area = find.byType(SelectionArea);
    expect(area, findsOneWidget, reason: '正文必须可被鼠标拖选');
    // 正文在 SelectionArea 内部。
    expect(
      find.descendant(
        of: area,
        matching: find.text('这是我写的一段提问，应该能拖选复制其中任意一段。'),
      ),
      findsOneWidget,
    );
    // 动作按钮（回退）在 SelectionArea 之外。
    expect(
      find.descendant(of: area, matching: find.byIcon(Icons.undo)),
      findsNothing,
      reason: '按钮被包进选区就点不中了',
    );
  });

  // ── CMD-038 ② 停止键的即时反馈 ────────────────────────────────────

  // ── CMD-046R ③ 侧对话：960px 阈值 / 顶栏开关 / 引用到主对话 ──────────

  /// 把测试视口撑到 [width]（默认 800x600 的视口放不下 1280 的面板，点击会落在屏外）。
  Future<void> pumpPanel(
    WidgetTester tester,
    double width, {
    required SideChatController controller,
  }) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = Size(width + 24, 980);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: width,
            height: 900,
            child: ChatPanel(
              onClose: () {},
              autoStart: false,
              sideChatControllerFactory: () => controller,
            ),
          ),
        ),
      ),
    );
    await tester.pump();
  }

  testWidgets('1280 宽：侧对话内嵌为左侧预览标签，不占主对话右侧', (tester) async {
    chatSession.clear();
    final controller = SideChatController(transport: _FakeSideTransport());
    addTearDown(controller.dispose);
    await pumpPanel(tester, 1280, controller: controller);

    await tester.tap(find.byKey(const ValueKey('chat-side-toggle')));
    await tester.pump();

    expect(find.byKey(const ValueKey('chat-embedded-preview')), findsOneWidget);
    expect(find.byKey(const ValueKey('chat-side-preview')), findsOneWidget);
    expect(find.byKey(const ValueKey('chat-side-split')), findsNothing);
    expect(find.text('侧对话'), findsWidgets);
    // CMD-074：内嵌侧对话是极简形态（无只读 / 同步 / 清空 / 关闭顶栏）。
    expect(find.byKey(const ValueKey('side-chat-sync')), findsNothing);
    expect(find.byKey(const ValueKey('side-chat-clear')), findsNothing);
    expect(find.byKey(const ValueKey('side-chat-close')), findsNothing);
    expect(find.byKey(const ValueKey('side-chat-send')), findsOneWidget);
    expect(find.byIcon(Icons.arrow_upward), findsOneWidget);
    expect(tester.takeException(), isNull);
    chatSession.clear();
  });

  testWidgets('720 宽：侧对话同样走左侧预览标签，不覆盖主输入栏', (tester) async {
    chatSession.clear();
    final controller = SideChatController(transport: _FakeSideTransport());
    addTearDown(controller.dispose);
    await pumpPanel(tester, 720, controller: controller);

    await tester.tap(find.byKey(const ValueKey('chat-side-toggle')));
    await tester.pump();

    expect(find.byKey(const ValueKey('chat-embedded-preview')), findsOneWidget);
    expect(find.byKey(const ValueKey('chat-side-preview')), findsOneWidget);
    expect(find.byKey(const ValueKey('chat-side-overlay')), findsNothing);
    expect(find.byKey(const ValueKey('chat-input-field')), findsOneWidget);
    expect(tester.takeException(), isNull, reason: '内嵌预览不许溢出');
    chatSession.clear();
  });

  testWidgets('顶栏图标是开关：再点一次收起预览，且不往主对话刷旁注', (tester) async {
    chatSession.clear();
    final controller = SideChatController(transport: _FakeSideTransport());
    addTearDown(controller.dispose);
    await pumpPanel(tester, 1280, controller: controller);
    final before = chatSession.entries.length;

    await tester.tap(find.byKey(const ValueKey('chat-side-toggle')));
    await tester.pump();
    expect(find.byKey(const ValueKey('chat-embedded-preview')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('chat-side-toggle')));
    await tester.pump();
    expect(find.byKey(const ValueKey('chat-embedded-preview')), findsNothing);
    expect(chatSession.entries.length, before, reason: '开关侧对话不该往主对话写旁注');
    chatSession.clear();
  });

  testWidgets('侧对话忙着但已收起时，顶栏图标上有一颗小点', (tester) async {
    chatSession.clear();
    final transport = _FakeSideTransport();
    final controller = SideChatController(transport: transport);
    addTearDown(controller.dispose);
    await pumpPanel(tester, 1280, controller: controller);
    expect(find.byKey(const ValueKey('chat-side-busy-dot')), findsNothing);

    // 忙起来（收起状态）：小点要出现，而且不需要整面板 setState。
    controller.send('慢慢答');
    await tester.pump();
    expect(controller.busy, isTrue);
    expect(find.byKey(const ValueKey('chat-side-busy-dot')), findsOneWidget);

    // 收口后小点灭掉。
    transport.emit({'type': 'result', 'result': '答完了'});
    await tester.pump();
    expect(find.byKey(const ValueKey('chat-side-busy-dot')), findsNothing);
    chatSession.clear();
  });

  testWidgets('「引用到主对话」：空闲时落到输入框并聚焦', (tester) async {
    chatSession.clear();
    final transport = _FakeSideTransport();
    final controller = SideChatController(transport: transport);
    addTearDown(controller.dispose);
    await pumpPanel(tester, 1280, controller: controller);
    await tester.tap(find.byKey(const ValueKey('chat-side-toggle')));
    await tester.pump();

    controller.send('解释一下');
    transport.emit({'type': 'result', 'result': '侧栏给出的答案'});
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('side-chat-quote')));
    await tester.pump();

    final field = tester.widget<TextField>(
      find.byKey(const ValueKey('chat-input-field')),
    );
    expect(field.controller!.text, contains('侧栏给出的答案'));
    expect(field.controller!.text, contains('侧对话引用'));
    expect(chatSession.queuedMessages, isEmpty, reason: '空闲时不该排队，直接回填输入框');
    chatSession.clear();
  });

  testWidgets('「引用到主对话」：主对话忙时排进待发队列', (tester) async {
    chatSession.clear();
    // `addUser` 把 `busy` 置真 = 主对话正在跑一个回合。
    chatSession.addUser('主线先跑着');
    final transport = _FakeSideTransport();
    final controller = SideChatController(transport: transport);
    addTearDown(controller.dispose);
    await pumpPanel(tester, 1280, controller: controller);
    await tester.tap(find.byKey(const ValueKey('chat-side-toggle')));
    await tester.pump();

    controller.send('解释一下');
    transport.emit({'type': 'result', 'result': '侧栏给出的答案'});
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('side-chat-quote')));
    await tester.pump();

    expect(chatSession.queuedMessages, hasLength(1));
    expect(chatSession.queuedMessages.single.text, contains('侧栏给出的答案'));
    chatSession.clear();
  });

  testWidgets('960 门槛是 ChatPanel 的公开契约', (tester) async {
    expect(ChatPanel.kSideSplitMinWidth, 960);
    expect(ChatPanel.sideSplitsAt(960), isTrue);
    expect(ChatPanel.sideSplitsAt(720), isFalse);
  });

  testWidgets('按下停止立刻换成紧凑转圈 +「正在停止…」，不再显示停止键', (tester) async {
    chatSession.clear();
    // `addUser` 会把 `busy` 置真（= 一个回合正在跑），停止键才会出现。
    chatSession.addUser('跑一个长任务');
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.byIcon(Icons.stop_circle_outlined), findsOneWidget);
    expect(find.text('正在停止…'), findsNothing);

    await tester.tap(find.byIcon(Icons.stop_circle_outlined));
    await tester.pump();

    // 反馈必须是**同一帧**就出现的：后端此刻还没收口（`busy` 仍为真）。
    expect(find.text('正在停止…'), findsOneWidget);
    expect(find.byIcon(Icons.stop_circle_outlined), findsNothing);

    chatSession.clear();
    await tester.pump();
  });

  // ── CMD-064：缝边性能 / 选中高亮 ─────────────────────────────────

  test('往上翻之后自动跟随立刻停；滚回距底 24px 内才恢复', () {
    // 用户在底部（true），离开底部 > 24px 的一次真实滚动 ⇒ 立刻停跟随。
    expect(
      autoScrollAfterUserScroll(
        maxScrollExtent: 1000,
        pixels: 900,
        idle: false,
        current: true,
      ),
      isFalse,
      reason: '离开底部 100px 的滚动必须停跟随，否则流式增量会把视口拽回底部',
    );
    // 滚回距底 10px ⇒ 恢复。
    expect(
      autoScrollAfterUserScroll(
        maxScrollExtent: 1000,
        pixels: 990,
        idle: false,
        current: false,
      ),
      isTrue,
    );
    // 用户停手（idle）时保持当前状态，不自己「重新打开」跟随。
    expect(
      autoScrollAfterUserScroll(
        maxScrollExtent: 1000,
        pixels: 600,
        idle: true,
        current: false,
      ),
      isFalse,
    );
    expect(
      autoScrollAfterUserScroll(
        maxScrollExtent: 1000,
        pixels: 600,
        idle: true,
        current: true,
      ),
      isTrue,
    );
  });

  testWidgets('行内代码底色是半透明 tint，选中高亮不会被盖住', (tester) async {
    await tester.pumpWidget(
      const MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 600,
            child: ChatMarkdownView(text: '调用 `SetWorkspace` 再继续'),
          ),
        ),
      ),
    );
    await tester.pump();

    Color? codeBackground;
    void visit(InlineSpan span) {
      if (span is! TextSpan) {
        return;
      }
      if (span.text == 'SetWorkspace') {
        codeBackground = span.style?.backgroundColor;
      }
      for (final child in span.children ?? const <InlineSpan>[]) {
        visit(child);
      }
    }

    for (final rich in tester.widgetList<RichText>(find.byType(RichText))) {
      visit(rich.text);
    }

    expect(codeBackground, isNotNull, reason: '行内代码必须有自己的底色');
    expect(
      codeBackground!.a,
      lessThan(1.0),
      reason: '不透明底色会把 SelectionArea 的选区高亮整段盖住',
    );
    expect(codeBackground!.a, greaterThan(0.0));
    expect(codeBackground!.a, closeTo(0.28, 0.001));
  });

  // ── CMD-065：任务转圈只属于正在跑的那一节 ───────────────────────

  testWidgets('只有末尾仍在跑的任务条转圈，已完成分节不再跟着转', (tester) async {
    chatSession.clear();
    seedToolUse('p1', 'TaskPhase', {'state': 'start', 'title': '任务一'});
    seedToolUse('c1', 'Cmd', {'command': 'echo a'});
    seedToolResult('c1', 'a');
    seedToolUse('p2', 'TaskPhase', {'state': 'done', 'summary': '任务一完成'});
    seedToolUse('p3', 'TaskPhase', {'state': 'start', 'title': '任务二'});
    seedToolUse('c2', 'Cmd', {'command': 'echo b'});
    chatSession.busy = true;

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    // 修复前：`flushSection` 在 busy 期间不熄灯 ⇒ 历史任务条也转（会找到 ≥ 2 个）。
    // CMD-130C：忙碌点换成变频脉冲（SteppedPulse），判据不变。
    expect(find.byType(SteppedPulse), findsOneWidget);

    chatSession.clear();
    chatSession.busy = false;
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-065：对话流里的文件改动卡 ───────────────────────────────

  test('写类工具只在成功结果后给出文件路径（失败 / 未执行不冒充已修改）', () {
    ChatEntry tool(String name, Map<String, dynamic> input) => ChatEntry(
      kind: ChatEntryKind.toolUse,
      toolName: name,
      toolUseId: 't',
      detail: jsonEncode(input),
    );
    final ok = ChatEntry(
      kind: ChatEntryKind.toolResult,
      toolUseId: 't',
      text: 'ok',
    );
    final failed = ChatEntry(
      kind: ChatEntryKind.toolResult,
      toolUseId: 't',
      text: '⚠ 写入被拒绝',
    );

    expect(
      debugSuccessfulWritePaths(
        tool('Write', {'file_path': r'C:\ws\a.dart'}),
        ok,
      ),
      [r'C:\ws\a.dart'],
    );
    expect(
      debugSuccessfulWritePaths(
        tool('Edit', {'file_path': r'C:\ws\b.dart'}),
        ok,
      ),
      [r'C:\ws\b.dart'],
    );
    expect(
      debugSuccessfulWritePaths(
        tool('NotebookEdit', {'notebook_path': r'C:\ws\c.ipynb'}),
        ok,
      ),
      [r'C:\ws\c.ipynb'],
    );
    expect(
      debugSuccessfulWritePaths(
        tool('ApplyPatch', {
          'patch':
              '*** Begin Patch\n'
              '*** Add File: C:\\ws\\new.dart\n'
              '*** Update File: C:\\ws\\old.dart\n'
              '*** End Patch',
        }),
        ok,
      ),
      [r'C:\ws\new.dart', r'C:\ws\old.dart'],
    );

    // 未执行（无结果）/ 失败 ⇒ 一律空：不能把没写成功的文件标成已修改。
    expect(
      debugSuccessfulWritePaths(
        tool('Write', {'file_path': r'C:\ws\a.dart'}),
        null,
      ),
      isEmpty,
    );
    expect(
      debugSuccessfulWritePaths(
        tool('Write', {'file_path': r'C:\ws\a.dart'}),
        failed,
      ),
      isEmpty,
    );
  });

  testWidgets('成功 Write 在回合抽屉里出现一行；点它打开左侧内嵌预览并高亮按钮', (tester) async {
    chatSession.clear();
    // 一个普通提问 + 一次成功写入。
    chatSession.apply({
      'type': 'assistant',
      'message': {
        'content': [
          {
            'type': 'tool_use',
            'id': 'w1',
            'name': 'Write',
            'input': {
              'file_path': r'C:\ws\a.dart',
              'content': 'void main() {}',
            },
          },
        ],
      },
    });
    seedToolResult('w1', 'ok');

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 900,
            height: 700,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    // CMD-130B：不再逐条铺内联卡，回合级抽屉里正好一行。
    // 表头保留计数文字（用户 2026-12-05 口径更正）：只去掉 `Review` 键。
    expect(find.text('1 files changed'), findsOneWidget);
    expect(find.text('a.dart'), findsOneWidget);
    // 2026-12-05 口径：表头不再有 `Review`，点行即开 diff。
    expect(find.text('Review'), findsNothing);
    expect(find.byType(SandboxPanel), findsNothing);

    await tester.tap(find.text('a.dart'));
    await tester.pump();

    final panel = tester.widget<SandboxPanel>(find.byType(SandboxPanel));
    expect(panel.embedded, isTrue);

    // 头部预览按钮必须明确高亮（CMD-105：悬停展开按钮的 active 态）。
    final toggle = tester.widget<HoverRevealActionButton>(
      find.byKey(const ValueKey('chat-preview-toggle')),
    );
    expect(toggle.label, '预览', reason: '标签文案严格是「预览」');
    expect(toggle.active, isTrue);
    expect(toggle.iconColor, LunacColors.accent);
    expect(toggle.labelColor, LunacColors.accent);

    // 再点一次：预览收起。
    await tester.tap(find.byKey(const ValueKey('chat-preview-toggle')));
    await tester.pump();
    expect(find.byType(SandboxPanel), findsNothing);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-070B：Q&A 窗口化 + 单行过程折叠 + 预览链接 ──────────────────

  void seedCompletedTurn(
    String question,
    String answer, {
    required String toolId,
  }) {
    chatSession.addUser(question);
    seedToolUse(toolId, 'Cmd', {'command': 'echo $toolId'});
    seedToolResult(toolId, 'ok');
    chatSession.apply({
      'type': 'assistant',
      'message': {
        'content': [
          {'type': 'text', 'text': answer},
        ],
      },
    });
    chatSession.busy = false;
  }

  testWidgets('回合收口后执行过程收成一行，折叠态零渲染内部子树', (tester) async {
    chatSession.clear();
    seedCompletedTurn('把文件改名', '已完成：改名成功', toolId: 'collapse-1');

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    // 最终输出仍在；执行过程只剩一行。
    expect(find.text('已完成：改名成功'), findsOneWidget);
    final header = find.textContaining('执行过程 ·');
    expect(header, findsOneWidget);
    expect(
      find.byKey(const ValueKey('task-section-0')),
      findsNothing,
      reason: '折叠态不挂载任务抽屉（零渲染）',
    );

    await tester.tap(header);
    await tester.pump();

    // 展开后才挂上内部任务抽屉。
    expect(find.byKey(const ValueKey('task-section-0')), findsOneWidget);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('默认只画最新 1 轮 Q&A；「加载更早对话」逐轮补且不丢最新', (tester) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(800, 1400);
    addTearDown(tester.view.reset);
    chatSession.clear();
    seedCompletedTurn('第一问', '第一答', toolId: 'qa-1');
    seedCompletedTurn('第二问', '第二答', toolId: 'qa-2');
    seedCompletedTurn('第三问', '第三答', toolId: 'qa-3');

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 1200,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.text('第三答'), findsOneWidget);
    expect(find.text('第二答'), findsNothing, reason: '默认只画最新 1 轮');
    expect(find.text('第一答'), findsNothing);
    expect(find.textContaining('还有 2 轮'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('load-older-turns')));
    await tester.pump();
    // CMD-105：输入卡变高后内容会超出一屏，补进来的回合在下一帧才被懒列表
    // 按新的滚动位置建出来。
    await tester.pump();
    expect(find.text('第二答'), findsOneWidget);
    expect(find.text('第一答'), findsNothing);
    expect(find.textContaining('还有 1 轮'), findsOneWidget);
    expect(find.text('第三答'), findsOneWidget, reason: '补历史不能挤掉最新一轮');

    await tester.tap(find.byKey(const ValueKey('load-older-turns')));
    await tester.pump();
    await tester.pump();
    expect(find.text('第一答'), findsOneWidget);
    expect(find.byKey(const ValueKey('load-older-turns')), findsNothing);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('压缩卡片里的文件路径点了进内嵌预览，不走系统默认程序', (tester) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1200, 760);
    addTearDown(tester.view.reset);
    chatSession.clear();
    chatSession.addUser('先压缩一次');
    chatSession.apply({
      'type': 'system',
      'subtype': 'context_compacted',
      'summary': '## Goal\n补快照',
      'sections': {
        'goal': '补 chat.db 的压缩快照',
        'relevantFiles': r'- C:\ws\a.dart',
      },
      'elided': 1,
      'dropped': 2,
      'compactedAtMs': 1700000000000,
    });

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 1100,
            height: 700,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    // CMD-077：压缩卡嵌在回合执行过程 / 任务抽屉里，展开任务抽屉后才能点到。
    await tester.tap(find.byIcon(Icons.checklist_rtl));
    await tester.pump();
    await tester.tap(find.byIcon(Icons.compress));
    await tester.pump();
    expect(find.text(r'C:\ws\a.dart'), findsOneWidget);
    expect(find.byType(SandboxPanel), findsNothing);

    await tester.tap(find.text(r'C:\ws\a.dart'));
    await tester.pump();

    expect(find.byType(SandboxPanel), findsOneWidget, reason: '路径链接必须开内嵌预览');
    final panel = tester.widget<SandboxPanel>(find.byType(SandboxPanel));
    expect(panel.embedded, isTrue);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('预览区宽度从 ai 布局存储恢复，拖动后立刻回写', (tester) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1600, 900);
    addTearDown(tester.view.reset);
    chatSession.clear();
    final store = <String, String>{'preview-width': '520'};

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 1500,
            height: 800,
            child: ChatPanel(
              onClose: () {},
              autoStart: false,
              loadLayout: (key) => store[key],
              saveLayout: (key, value) => store[key] = value,
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('chat-preview-toggle')));
    await tester.pump();

    expect(find.byType(SandboxPanel), findsOneWidget);
    expect(
      tester.getSize(find.byType(SandboxPanel)).width,
      520,
      reason: '恢复上次拖出的预览宽度',
    );

    await tester.drag(
      find.byKey(const ValueKey('chat-preview-splitter')),
      const Offset(60, 0),
    );
    await tester.pump();

    expect(store['preview-width'], '580');
    expect(tester.getSize(find.byType(SandboxPanel)).width, 580);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-120A2：底部状态条按需出现 + 只画非空页签 ─────────────────

  testWidgets('底部状态条：只画非空页签，改动文件页签已移除', (tester) async {
    chatSession.clear();
    chatSession.addUser('跑一个长任务');
    // 给一条 TodoWrite ⇒ 待办页有内容，「待办」页签才该出现。
    chatSession.apply({
      'type': 'assistant',
      'message': {
        'role': 'assistant',
        'content': [
          {
            'type': 'tool_use',
            'id': 'todo-strip-test',
            'name': 'TodoWrite',
            'input': {
              'todos': [
                {'content': '测试待办', 'status': 'pending'},
              ],
            },
          },
        ],
      },
    });
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.text('待办 0/1'), findsOneWidget);
    // 空计数页签不再画；「改动文件」归预览工作区，页签已移除。
    expect(find.text('后台 0'), findsNothing);
    expect(find.text('改动文件 0'), findsNothing);
    expect(find.text('轨迹'), findsNothing, reason: 'CMD-073 已移除轨迹页签');

    await tester.tap(find.text('待办 0/1'));
    await tester.pump();
    expect(find.text('测试待办'), findsOneWidget);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('底部状态条：空闲且没有未完成事项时隐藏', (tester) async {
    chatSession.clear();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.text('改动文件 0'), findsNothing);
    expect(find.text('后台 0'), findsNothing);
    expect(find.text('待办'), findsNothing, reason: '整条都没有内容时连页签都不该有');

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('压缩事件嵌在对应回合执行过程里，收口后随执行过程折叠', (tester) async {
    chatSession.clear();
    chatSession.addUser('先压缩再继续');
    chatSession.apply({
      'type': 'system',
      'subtype': 'context_compacted',
      'summary': '## Goal\n压缩这个回合',
      'sections': {'goal': '压缩这个回合'},
      'elided': 1,
      'dropped': 2,
      'compactedAtMs': 1700000000000,
    });
    chatSession.apply({
      'type': 'assistant',
      'message': {
        'content': [
          {'type': 'text', 'text': '压缩后继续完成。'},
        ],
      },
    });
    // 回合收口（真实流程里由 result 事件置位；这里直接给等价状态）。
    chatSession.busy = false;

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 800,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    // 回合已收口：压缩卡先在「执行过程」一行里，展开才进入任务抽屉。
    expect(find.text('执行过程 · 1 项'), findsOneWidget);
    expect(find.byIcon(Icons.compress), findsNothing);
    await tester.tap(find.text('执行过程 · 1 项'));
    await tester.pump();
    expect(find.byIcon(Icons.compress), findsNothing);
    await tester.tap(find.byIcon(Icons.checklist_rtl));
    await tester.pump();
    expect(find.byIcon(Icons.compress), findsOneWidget);

    // 再展开压缩卡，五段摘要仍在（证明卡片没有被折叠逻辑吞掉）。
    await tester.tap(find.byIcon(Icons.compress));
    await tester.pump();
    expect(find.text('目标'), findsOneWidget);
    expect(find.text('压缩这个回合'), findsOneWidget);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('恢复会话时历史压缩卡也回到对应回合的执行过程里', (tester) async {
    chatSession.restore(
      id: 'restored-compaction-nested',
      messages: const [
        ChatMessage('user', '恢复后看压缩'),
        ChatMessage('assistant', '恢复完成。'),
      ],
      steps: const [
        {'kind': 'user', 'text': '恢复后看压缩'},
        {
          'kind': 'compaction',
          'summary': '## Goal\n恢复历史压缩',
          'sections': {'goal': '恢复历史压缩'},
          'elided': 1,
          'dropped': 3,
          'compactedAtMs': 1700000000000,
        },
        {'kind': 'assistant', 'text': '恢复完成。'},
      ],
    );

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 800,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    // 恢复视图同样把回合收成「执行过程」一行（2026-12-05 口径），压缩卡仍藏在
    // 任务抽屉里（不是顶部独立块）。
    expect(find.byIcon(Icons.compress), findsNothing);
    await tester.tap(find.textContaining('执行过程 · '));
    await tester.pump();
    await tester.tap(find.byIcon(Icons.checklist_rtl));
    await tester.pump();
    expect(find.byIcon(Icons.compress), findsOneWidget);
    await tester.tap(find.byIcon(Icons.compress));
    await tester.pump();
    expect(find.text('恢复历史压缩'), findsOneWidget);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-080：表格宽度 / 图片缩略图 / 统一输入卡 / 输出指标 ──────────

  testWidgets('Markdown 表格铺满外侧圆角卡，短列不再留右侧深色空带', (tester) async {
    const markdown = '| 名称 | 状态 |\n| --- | --- |\n| 构建 | 通过 |\n| 测试 | 通过 |';
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Align(
            alignment: Alignment.topLeft,
            child: SizedBox(
              width: 360,
              child: ChatMarkdownView(text: markdown),
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    final table = find.byType(Table);
    expect(table, findsOneWidget);
    // 内容短 ⇒ 不给横向滚动，最后一列吸收剩余宽度，表格铺满容器（扣除左右 1px 描边）。
    expect(
      find.descendant(
        of: find.byType(ChatMarkdownView),
        matching: find.byType(SingleChildScrollView),
      ),
      findsNothing,
    );
    expect(tester.getSize(table).width, closeTo(360, 0.5));
    expect(tester.takeException(), isNull);
  });

  test('回合收口把输出 tokens / 耗时写到最终回答，并随快照落盘', () async {
    final model = ChatModel()..addUser('统计这一轮');
    model.apply({
      'type': 'assistant',
      'message': {
        'role': 'assistant',
        'content': [
          {'type': 'text', 'text': '答案'},
        ],
      },
    });
    await Future<void>.delayed(const Duration(milliseconds: 4));
    model.apply({
      'type': 'result',
      'subtype': 'success',
      'is_error': false,
      'usage': {
        'input_tokens': 1000,
        'cache_read_input_tokens': 200,
        'cache_creation_input_tokens': 50,
        'output_tokens': 128,
        'requests': [
          {'n': 1},
        ],
      },
    });

    final answer = model.entries.lastWhere(
      (entry) => entry.kind == ChatEntryKind.assistant,
    );
    expect(answer.outputTokens, 128);
    expect(answer.inputTokens, 1000);
    expect(answer.cacheReadTokens, 200);
    expect(answer.cacheCreateTokens, 50);
    expect(answer.durationMs, greaterThan(0));
    expect(answer.tokensPerSecond, isNotNull);
    expect(answer.tokensPerSecond!, greaterThan(0));

    final stored = model
        .stepsJson()
        .where((step) => step['kind'] == ChatEntryKind.assistant.name)
        .toList();
    expect(stored.single['outputTokens'], 128);
    expect(stored.single['durationMs'], answer.durationMs);
  });

  testWidgets('最终回答动作条左对齐，指标用亮色且带 tokens / tok/s / 耗时', (tester) async {
    final entry = ChatEntry(kind: ChatEntryKind.assistant, text: '最终答案')
      ..outputTokens = 128
      ..inputTokens = 1000
      ..cacheReadTokens = 200
      ..cacheCreateTokens = 50
      ..durationMs = 2000;

    await pumpAtWidth(tester, debugAnswerActions(entry), width: 480);

    expect(find.byIcon(Icons.copy_rounded), findsOneWidget);
    expect(find.byIcon(Icons.call_split), findsOneWidget);
    final metrics = find.byKey(const ValueKey('chat-answer-metrics-0'));
    expect(metrics, findsOneWidget);
    expect(find.textContaining('128 tokens'), findsOneWidget);
    expect(find.textContaining('64.0 tok/s'), findsOneWidget);
    expect(find.textContaining('2.0s'), findsOneWidget);

    // 左对齐：动作条左缘贴着内容左缘，不再挂在右下角。
    final row = tester.getRect(
      find.byKey(const ValueKey('chat-answer-actions-0')),
    );
    expect(row.left, lessThan(8));

    // 明亮：正文色 / 次亮色，不是低对比的 textMuted。
    final text = tester.widget<Text>(metrics);
    expect(text.style!.color, LunacColors.textDim);
    final breakdown = tester.widget<Tooltip>(
      find.ancestor(of: metrics, matching: find.byType(Tooltip)).first,
    );
    expect(breakdown.message, contains('输入 1000'));
    expect(breakdown.message, contains('输出 128'));
    expect(tester.takeException(), isNull);
  });

  testWidgets('用户气泡把图片附件渲染成缩略图，点击回传原图路径', (tester) async {
    // 不创建真实图片：widget 测试的 fake-async 环境下真实文件 I/O 不会推进。
    // 缩略图控件对读取失败有 errorBuilder 占位，这里只验证「图片走缩略图」这条分支。
    const imagePath = r'C:\tmp\lunac-cmd080\shot.png';
    String? opened;
    final text = '[Attached file] "$imagePath"\n看看这张图';

    await pumpAtWidth(
      tester,
      debugUserBubble(text: text, onOpenImage: (path) => opened = path),
      width: 520,
    );

    final thumb = find.byKey(const ValueKey('chat-bubble-image-$imagePath'));
    expect(thumb, findsOneWidget);
    // 图片不再重复成一颗小胶囊（只保留顶部缩略图）。
    expect(
      find.byKey(const ValueKey('chat-attachment-capsule-$imagePath')),
      findsNothing,
    );
    await tester.tap(thumb);
    expect(opened, imagePath);
    expect(tester.takeException(), isNull);
  });

  testWidgets('输入卡：人格 / 附件 / 正文 / 工具条同卡分层，右侧三颗冗余图标已移除', (tester) async {
    chatSession.clear();
    const imagePath = r'C:\tmp\lunac-cmd080\input.png';

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 900,
            child: ChatPanel(
              onClose: () {},
              autoStart: false,
              initialAttachments: [imagePath],
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    final card = find.byKey(const ValueKey('chat-input-card'));
    expect(card, findsOneWidget);
    expect(
      find.descendant(
        of: card,
        matching: find.byKey(const ValueKey('chat-attachment-thumb-$imagePath')),
      ),
      findsOneWidget,
    );
    for (final key in const [
      'chat-input-add-file',
      'chat-input-model-selector',
      'chat-input-run-mode',
      'chat-input-send',
    ]) {
      expect(
        find.descendant(of: card, matching: find.byKey(ValueKey(key))),
        findsOneWidget,
        reason: '$key 必须在同一张输入卡里',
      );
    }
    // CMD-101：人格切换器从顶栏搬进输入卡左上角。
    expect(
      find.descendant(
        of: card,
        matching: find.byKey(
          const ValueKey('chat-header-persona-switcher'),
        ),
      ),
      findsOneWidget,
      reason: '人格切换器应在输入卡顶部一行',
    );
    // CMD-101：正文右侧的「新建对话 / AI 设置 / 聊天历史」三颗冗余图标已移除。
    for (final tooltip in const ['新建对话', 'AI 设置', '聊天历史']) {
      expect(
        find.descendant(of: card, matching: find.byTooltip(tooltip)),
        findsNothing,
        reason: '$tooltip 不应再挂在输入卡正文右侧',
      );
    }
    // 输入卡内部分层用的是 0.5px Container 细线，不是 Material `Divider`。
    expect(
      find.descendant(of: card, matching: find.byType(Divider)),
      findsNothing,
    );

    // 模型选择器：列出 savedModels，每个模型带四档思考力度。
    await tester.tap(find.byKey(const ValueKey('chat-input-model-selector')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('chat-model-picker')), findsOneWidget);
    for (final effort in ['off', 'low', 'medium', 'high']) {
      expect(
        find.byKey(ValueKey('chat-model-effort-default-$effort')),
        findsOneWidget,
      );
    }
    // CMD-101：四档力度与「当前」徽标同一条水平线，力度紧贴在徽标左侧。
    final effortRect = tester.getRect(
      find.byKey(const ValueKey('chat-model-effort-default-off')),
    );
    final activeRect = tester.getRect(
      find.byKey(const ValueKey('chat-model-active-default')),
    );
    expect((effortRect.center.dy - activeRect.center.dy).abs(), lessThan(1.5));
    expect(effortRect.right, lessThanOrEqualTo(activeRect.left));
    await tester.tap(find.widgetWithText(TextButton, '关闭'));
    await tester.pumpAndSettle();

    // 审批选择器：图标 + 名称 + 一行说明。
    await tester.tap(find.byKey(const ValueKey('chat-input-run-mode')));
    await tester.pumpAndSettle();
    expect(find.text('手动'), findsOneWidget);
    expect(find.text('白名单'), findsWidgets);
    expect(find.text('自动'), findsOneWidget);
    expect(find.text('每次工具调用都先询问（含白名单命中）'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('聊天头部不再显示模型徽标与整轮 token 计数', (tester) async {
    chatSession.clear();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 800,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();
    final header = find.byKey(const ValueKey('chat-header'));
    expect(header, findsOneWidget);
    expect(
      find.descendant(of: header, matching: find.textContaining('tokens')),
      findsNothing,
    );
    // CMD-124D2：顶栏不再画 `widget.title` —— 左上角的 AI 助手胶囊已经写着
    // 「AI 助手」，同名标题再画一遍就是同一行字出现两次。
    expect(
      find.descendant(of: header, matching: find.text('AI 对话')),
      findsNothing,
    );
    expect(
      find.descendant(of: header, matching: find.text('AI 助手')),
      findsOneWidget,
    );
    // CMD-101：人格切换器已经搬进输入卡，不再占顶栏。
    expect(
      find.descendant(
        of: header,
        matching: find.byKey(
          const ValueKey('chat-header-persona-switcher'),
        ),
      ),
      findsNothing,
    );
    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('标题栏的操作键与窗口键严格贴在最右端（不再居中）', (tester) async {
    chatSession.clear();
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1040, 900);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 1000,
            height: 820,
            child: ChatPanel(
              onClose: () {},
              autoStart: false,
              windowControls: const SizedBox(
                key: ValueKey('test-window-controls'),
                width: 120,
                height: 30,
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    final header = tester.getRect(
      find.byKey(const ValueKey('chat-header')),
    );
    final controls = tester.getRect(
      find.byKey(const ValueKey('test-window-controls')),
    );
    // 顶栏左右各 6px 内边距：最后一颗窗口键必须贴住右内侧。
    expect(controls.right, closeTo(header.right - 6, 0.5));
    expect(controls.left, greaterThan(header.center.dx));

    // 侧对话 / 预览 / 会话栏三颗操作键都在窗口键左侧，且与窗口键同一行。
    for (final key in const [
      'chat-side-toggle',
      'chat-preview-toggle',
      'chat-session-rail-toggle',
    ]) {
      final rect = tester.getRect(find.byKey(ValueKey(key)));
      expect(
        rect.right,
        lessThanOrEqualTo(controls.left + 0.5),
        reason: '$key 不许越过窗口键',
      );
      expect(
        (rect.center.dy - controls.center.dy).abs(),
        lessThan(2),
        reason: '$key 必须与窗口键在同一行',
      );
    }

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-101：空对话欢迎态 + 快捷提示 ─────────────────────────────

  testWidgets('空对话：居中欢迎标题 + 3 个快捷提示，点一下填入输入框', (tester) async {
    chatSession.clear();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 900,
            height: 820,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.byKey(const ValueKey('chat-welcome-title')), findsOneWidget);
    for (final prompt in const ['分析当前工作区', '排查报错并修复', '总结最近改动']) {
      expect(find.byKey(ValueKey('chat-quick-prompt-$prompt')), findsOneWidget);
    }

    await tester.tap(find.byKey(const ValueKey('chat-quick-prompt-总结最近改动')));
    await tester.pump();
    final field = tester.widget<TextField>(
      find.byKey(const ValueKey('chat-input-field')),
    );
    expect(field.controller!.text, '总结最近改动');
    expect(tester.takeException(), isNull);
    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-081：顶栏左上角人格切换器 ─────────────────────────────────

  Future<void> pumpPersonaPanel(WidgetTester tester) async {
    chatSession.clear();
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1000, 900);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 900,
            height: 820,
            child: ChatPanel(
              onClose: () {},
              autoStart: false,
              debugPersonas: chatPersonaStore(),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
  }

  testWidgets('顶栏人格切换器：显示当前 AI 人格，只列 ai / both 预设与作用域徽标', (
    tester,
  ) async {
    await pumpPersonaPanel(tester);

    final switcher = find.byKey(
      const ValueKey('chat-header-persona-switcher'),
    );
    expect(switcher, findsOneWidget);
    final name = tester.widget<Text>(
      find.byKey(const ValueKey('chat-header-persona-name')),
    );
    expect(name.data, '冷静顾问');

    await tester.tap(switcher);
    await tester.pumpAndSettle();
    final calm = find.byKey(const ValueKey('chat-header-persona-item-calm'));
    final dual = find.byKey(const ValueKey('chat-header-persona-item-dual'));
    expect(calm, findsOneWidget);
    expect(dual, findsOneWidget);
    expect(
      find.byKey(const ValueKey('chat-header-persona-item-pet-one')),
      findsNothing,
      reason: '桌宠专属人格不出现在 AI 顶栏里',
    );
    expect(find.descendant(of: calm, matching: find.text('AI')), findsOneWidget);
    expect(
      find.descendant(of: dual, matching: find.text('通用')),
      findsOneWidget,
    );

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('顶栏人格切换器：选中预设后立即更新当前人格名', (tester) async {
    await pumpPersonaPanel(tester);

    await tester.tap(
      find.byKey(const ValueKey('chat-header-persona-switcher')),
    );
    await tester.pumpAndSettle();
    await tester.tap(
      find.byKey(const ValueKey('chat-header-persona-item-dual')),
    );
    await tester.pumpAndSettle();

    final name = tester.widget<Text>(
      find.byKey(const ValueKey('chat-header-persona-name')),
    );
    expect(name.data, '双语助手');
    expect(tester.takeException(), isNull);
    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('顶栏人格切换器：已有回合时只提示「新对话生效」', (tester) async {
    await pumpPersonaPanel(tester);
    chatSession.addUser('先聊一句');

    await tester.tap(
      find.byKey(const ValueKey('chat-header-persona-switcher')),
    );
    await tester.pumpAndSettle();
    await tester.tap(
      find.byKey(const ValueKey('chat-header-persona-item-dual')),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));

    expect(find.text('已切换人格为「双语助手」，新对话生效'), findsOneWidget);
    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('顶栏人格切换器：「管理人格…」直接打开 AI 设置的人格栏', (tester) async {
    await pumpPersonaPanel(tester);

    await tester.tap(
      find.byKey(const ValueKey('chat-header-persona-switcher')),
    );
    await tester.pumpAndSettle();
    await tester.tap(
      find.byKey(const ValueKey('chat-header-persona-manage')),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('chat-ai-settings')), findsOneWidget);
    expect(find.byKey(const ValueKey('ai-persona-add-btn')), findsOneWidget);
    expect(
      find.byKey(const ValueKey('ai-persona-row-calm')),
      findsOneWidget,
    );
    expect(tester.takeException(), isNull);
    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-105：悬停按钮 / 回到底部 / 1400 宽输入卡 / 极淡分隔线 ───────────

  testWidgets('头部「预览 / 侧对话」是悬停展开按钮，静默态只露图标', (tester) async {
    chatSession.clear();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 900,
            height: 800,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    final previewFinder = find.byKey(const ValueKey('chat-preview-toggle'));
    final sideFinder = find.byKey(const ValueKey('chat-side-toggle'));
    final preview = tester.widget<HoverRevealActionButton>(previewFinder);
    final side = tester.widget<HoverRevealActionButton>(sideFinder);
    expect(preview.label, '预览');
    expect(side.label, '侧对话');
    expect(preview.active, isFalse);
    // 静默态标签不占位（宽度就是 28px 的图标位）。
    final restWidth = tester.getSize(previewFinder).width;
    expect(restWidth, hoverRevealButtonHeight);
    expect(find.text('预览'), findsNothing);

    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    addTearDown(mouse.removePointer);
    await mouse.addPointer(location: Offset.zero);
    await mouse.moveTo(tester.getCenter(previewFinder));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 240));

    expect(
      tester.getSize(previewFinder).width,
      greaterThan(restWidth),
      reason: '悬停后宽度要让出文字标签',
    );
    expect(find.text('预览'), findsOneWidget);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('上翻超过 120px 浮出「回到底部」，点一下平滑落底并收起', (tester) async {
    chatSession.clear();
    chatSession.addUser('长回答测试');
    chatSession.apply({
      'type': 'assistant',
      'message': {
        'content': [
          {
            'type': 'text',
            'text': List.generate(
              60,
              (i) => '第 $i 行：这是一段用来撑高对话视口的测试文本。',
            ).join('\n'),
          },
        ],
      },
    });
    chatSession.busy = false;

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 560,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    // 首帧布局后才知道 maxScrollExtent，按钮在下一帧同步出来。
    await tester.pump();
    await tester.pump();

    final button = find.byKey(const ValueKey('chat-scroll-to-bottom'));
    expect(button, findsOneWidget, reason: '内容远超视口且停在顶部，应浮出回底按钮');

    final scrollable = tester.state<ScrollableState>(
      find.descendant(
        of: find.byType(ListView),
        matching: find.byType(Scrollable),
      ),
    );
    await tester.tap(button);
    // 第一帧启动 ticker，第二段时长把 220ms 动画走完。
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 320));
    expect(
      scrollable.position.pixels,
      closeTo(scrollable.position.maxScrollExtent, 1),
    );
    expect(button, findsNothing, reason: '落底后按钮收起');

    // 再往上拖 300px：按钮应重新浮出。
    await tester.drag(find.byType(ListView), const Offset(0, 300));
    await tester.pump();
    expect(button, findsOneWidget);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('宽屏输入卡放大到 1400 宽并保持约 250px 高', (tester) async {
    chatSession.clear();
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(2048, 1000);
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 2000,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(ChatPanel.kReadingMaxWidth, 1400);
    final bar = tester.getRect(find.byKey(const ValueKey('chat-input-bar')));
    expect(bar.width, ChatPanel.kReadingMaxWidth);
    final card = tester.getRect(find.byKey(const ValueKey('chat-input-card')));
    expect(card.width, greaterThan(1300), reason: '旧的 960 阅读宽度已放大');
    expect(card.height, inInclusiveRange(220, 280));

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('输入区外没有顶部横线，输入卡内部分隔线淡到 0.14', (tester) async {
    chatSession.clear();
    chatSession.addUser('一条占位消息');
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 700,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    final bar = tester.widget<Container>(
      find.byKey(const ValueKey('chat-input-bar')),
    );
    expect(bar.decoration, isNull, reason: '输入区不再画顶部分隔线');

    final dividers = tester
        .widgetList<Container>(
          find.descendant(
            of: find.byKey(const ValueKey('chat-input-card')),
            matching: find.byType(Container),
          ),
        )
        .where((c) => c.constraints?.maxHeight == 0.5)
        .toList();
    expect(dividers, isNotEmpty);
    for (final divider in dividers) {
      expect(
        divider.color,
        LunacColors.divider.withValues(alpha: 0.14),
        reason: '卡内分层线必须极淡，不能重新变成硬分隔',
      );
    }

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-129A：编排派发即预填待办条，真实 TodoWrite 原地接管 ──────────

  testWidgets('编排派发后立刻出现收敛清单，真实 TodoWrite 到达即接管', (tester) async {
    chatSession.clear();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    // 多意图输入 ⇒ 落到微工单卡（CMD-128），倒计时走完才真正派发。
    await tester.enterText(find.byType(TextField), '1. 改标题\n2. 加测试');
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(find.text('已自动整理为 2 项微工单'), findsOneWidget);
    expect(find.text('待办'), findsNothing, reason: '派发前不该有待办条');

    for (var i = 0; i < 6; i++) {
      await tester.pump(const Duration(seconds: 1));
    }
    // 派发瞬间就有清单（不等第一个 TodoWrite SSE）。
    expect(find.text('待办 0/2'), findsOneWidget);
    await tester.tap(find.text('待办 0/2'));
    await tester.pump();
    // CMD-127A：清单文本现在**也会出现在用户气泡里**（气泡只显示清单）。
    // 断言待办条自己那一份时要把范围限定在条内，否则数到的是气泡那一条。
    final Finder strip = find.byKey(const ValueKey('todo-strip'));
    expect(strip, findsOneWidget);
    expect(
      find.descendant(of: strip, matching: find.text('改标题')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: strip, matching: find.text('加测试')),
      findsWidgets,
    );

    // core-agent 真发来清单 ⇒ 原地换成真实清单，不叠加、不重复。
    chatSession.apply({
      'type': 'assistant',
      'message': {
        'role': 'assistant',
        'content': [
          {
            'type': 'tool_use',
            'id': 'todo-takeover',
            'name': 'TodoWrite',
            'input': {
              'todos': [
                {'content': '改标题（真实清单）', 'status': 'in_progress'},
                {'content': '加测试', 'status': 'pending'},
              ],
            },
          },
        ],
      },
    });
    await tester.pump(const Duration(seconds: 2));
    expect(
      find.descendant(of: strip, matching: find.text('改标题（真实清单）')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: strip, matching: find.text('改标题')),
      findsNothing,
      reason: '预填被真实清单替换',
    );

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('普通直发不预填待办条（direct 路径零噪声）', (tester) async {
    chatSession.clear();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    await tester.enterText(find.byType(TextField), '看一下这个报错');
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump(const Duration(seconds: 2));

    expect(chatSession.messages.length, 1);
    expect(find.textContaining('初始清单'), findsNothing);
    expect(find.text('待办'), findsNothing);

    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  // ── CMD-130C 渲染一次 / GPU 负载 ──────────────────────────────────

  test('Markdown 解析结果按正文缓存，正文变了才重解析', () {
    clearChatMarkdownCache();
    expect(chatMarkdownCacheSize, 0);

    final first = parseChatBlocks('## 标题\n\n正文 **加粗**');
    expect(chatMarkdownCacheSize, 1);
    final second = parseChatBlocks('## 标题\n\n正文 **加粗**');
    expect(identical(first, second), isTrue, reason: '同一段正文必须命中缓存（同一份结果）');

    parseChatBlocks('另一段正文');
    expect(chatMarkdownCacheSize, 2);

    // 超长正文不缓存：流式长文每帧都变，缓存它只会不断淘汰别人。
    parseChatBlocks('x' * 20001);
    expect(chatMarkdownCacheSize, 2, reason: '>20000 字符不入缓存');

    clearChatMarkdownCache();
    expect(chatMarkdownCacheSize, 0);
  });

  testWidgets('折叠态的执行过程条不构造子条目（惰性）', (tester) async {
    var builds = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: debugTurnProcessCollapse(
            itemCount: 9,
            childrenBuilder: () {
              builds++;
              return const [Text('不应被构造的条目')];
            },
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.text('执行过程 · 9 项'), findsOneWidget);
    expect(builds, 0, reason: '折叠态一个子条目都不许实例化');
    expect(find.text('不应被构造的条目'), findsNothing);

    await tester.tap(find.text('执行过程 · 9 项'));
    await tester.pump();
    expect(builds, 1);
    expect(find.text('不应被构造的条目'), findsOneWidget);
  });

  testWidgets('窗口隐藏时低频脉冲停掉计时器，回前台再恢复', (tester) async {
    chatWindowVisible.value = true;
    await tester.pumpWidget(
      const MaterialApp(home: Scaffold(body: Center(child: SteppedPulse()))),
    );
    await tester.pump();
    expect(find.byType(RepaintBoundary), findsWidgets);
    // 计时器在跑：推进 3 档会触发 setState（不抛错即说明计时器活着）。
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump(const Duration(milliseconds: 400));

    chatWindowVisible.value = false;
    await tester.pump();
    // 隐藏后再推进时间：没有计时器在跑，pumpAndSettle 能一次收干净。
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    expect(tester.takeException(), isNull);

    chatWindowVisible.value = true;
    await tester.pump();
    await tester.pumpWidget(const SizedBox.shrink());
    chatWindowVisible.value = true;
  });

  testWidgets('同一回合改同一个文件两次：只有一张抽屉、一行', (tester) async {
    await pumpAtWidth(
      tester,
      debugTurnChangedFilesDrawer(
        turnIndex: 3,
        files: mergeTurnChangedFiles(const [
          TurnChangedFile(
            path: r'D:\ws\core-agent\src\harness.rs',
            relativePath: r'core-agent\src\harness.rs',
            added: 4,
            removed: 1,
          ),
          // 同一文件的另一种写法 + 更晚的统计：必须并进上面那一条。
          TurnChangedFile(
            path: r'D:\ws\core-agent\src\harness.rs',
            relativePath: r'core-agent\src\harness.rs',
            added: 9,
            removed: 2,
          ),
          TurnChangedFile(
            path: r'D:\ws\lib\a.dart',
            relativePath: r'lib\a.dart',
            added: 1,
            removed: 0,
            status: 'A',
          ),
        ], workspace: r'D:\ws'),
      ),
      width: 720,
    );

    // 两行（不是三行），文件名不重复。
    expect(find.text('2 files changed'), findsOneWidget);
    expect(find.text('harness.rs'), findsOneWidget);
    expect(find.text('a.dart'), findsOneWidget);
    // 聚合统计取每文件最新一份：+9 -2 与 +1 -> +10 / -2（表头一处；-2 另在 harness 行上出现一次）。
    expect(find.text('+10'), findsOneWidget);
    expect(find.text('-2'), findsNWidgets(2));
    // 状态徽标。
    expect(find.text('M'), findsOneWidget);
    expect(find.text('A'), findsOneWidget);
    // 表头不再有 `Review`（2026-12-05 口径：点行即开 diff）。
    expect(find.text('Review'), findsNothing);
  });

  testWidgets('改动卡的 +N -M 紧跟在路径后面，不再被顶到最右', (tester) async {
    await pumpAtWidth(
      tester,
      debugTurnChangedFilesDrawer(
        turnIndex: 4,
        files: const [
          TurnChangedFile(
            path: r'D:\ws\core-agent\src\harness.rs',
            relativePath: r'core-agent\src\harness.rs',
            added: 7,
            removed: 3,
          ),
        ],
      ),
      width: 900,
    );

    final dir = tester.getTopLeft(find.text(r'core-agent\src'));
    // 表头也有一份聚合的 `+7`（字号 11）—— 这里要的是行上那份（字号 10），取 .last。
    final add = tester.getTopLeft(find.text('+7').last);
    final del = tester.getTopLeft(find.text('-3').last);
    // 顺序：目录 → +N → -M，且彼此紧邻（同一个 Row 里正序排列）。
    expect(add.dx, greaterThan(dir.dx), reason: '+N 必须在路径右边');
    expect(del.dx, greaterThan(add.dx), reason: '-M 必须在 +N 右边');
    expect(add.dx - dir.dx, lessThan(320), reason: '不许被 Spacer 顶到最右侧');
  });

  testWidgets('抽屉在 5 个文件以内默认展开，超过 5 个默认收起', (tester) async {
    List<TurnChangedFile> files(int count) => [
      for (var index = 0; index < count; index++)
        TurnChangedFile(
          path: r'D:\ws\f' '$index.dart',
          relativePath: 'f$index.dart',
          added: 1,
          removed: 0,
        ),
    ];

    await pumpAtWidth(
      tester,
      debugTurnChangedFilesDrawer(turnIndex: 0, files: files(5)),
      width: 720,
    );
    expect(find.text('5 files changed'), findsOneWidget);
    expect(find.text('f4.dart'), findsOneWidget, reason: '5 个以内默认展开');

    await pumpAtWidth(
      tester,
      debugTurnChangedFilesDrawer(turnIndex: 1, files: files(6)),
      width: 720,
    );
    expect(find.text('6 files changed'), findsOneWidget);
    expect(find.text('f0.dart'), findsNothing, reason: '超过 5 个默认收起（零渲染）');
  });

  testWidgets('点击改动行打开对应文件的 diff', (tester) async {
    final reviewed = <String>[];
    await pumpAtWidth(
      tester,
      debugTurnChangedFilesDrawer(
        turnIndex: 2,
        files: const [
          TurnChangedFile(
            path: r'D:\ws\a.rs',
            relativePath: r'a.rs',
            added: 1,
            removed: 0,
          ),
          TurnChangedFile(
            path: r'D:\ws\b.rs',
            relativePath: r'b.rs',
            added: 2,
            removed: 1,
          ),
        ],
        onOpenPath: (path) => reviewed.add(path),
      ),
      width: 720,
    );

    await tester
        .tap(find.byKey(const ValueKey(r'turn-changed-file-2-D:\ws\b.rs')));
    await tester.pump();
    expect(reviewed.last, r'D:\ws\b.rs');
  });
}