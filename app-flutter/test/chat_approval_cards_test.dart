// 审批卡回归（`lib/search/chat/chat_approval_cards.dart`）。
//
// 这些卡是 `chat_panel.dart` 的 part（私有类），所以从唯一的公共入口 `ChatPanel`
// 驱动：往会话单例里灌 `control_request`，再看画出来的东西。
//
// 测试进程没有 `lunac_core.dll` ⇒ `sendAgentLine` 必返回 false。这不是缺陷，而是
// **必须如实反映的边界**：点了「允许」不能假装送达，卡不能标成已处理（否则用户
// 看到按钮消失却什么都没发生）。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/auto_approval.dart';
import 'package:lunac/search/chat_model.dart';
import 'package:lunac/search/chat_panel.dart';
import 'package:lunac/widgets/lunac_controls.dart';

void noop() {}

/// 灌一条会话再挂上面板。`autoStart: false`：测试里不拉起 agent。
Future<void> pumpPanel(WidgetTester tester) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 760,
          height: 1000,
          child: ChatPanel(onClose: noop, autoStart: false),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

/// 卸掉面板：ChatPanel 起了 4 个周期定时器，换掉才是干净的收尾。
Future<void> unpump(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
}

void seedSession(String id) {
  chatSession.restore(
    id: id,
    messages: const [
      ChatMessage('user', '删掉那个目录'),
      ChatMessage('assistant', '需要你确认一下。'),
    ],
    steps: const [
      {'kind': 'user', 'text': '删掉那个目录'},
      {'kind': 'assistant', 'text': '需要你确认一下。'},
    ],
  );
}

void pushApproval({
  required String requestId,
  String subtype = 'can_use_tool',
  Map<String, dynamic> request = const {},
}) {
  chatSession.apply({
    'type': 'control_request',
    'request_id': requestId,
    'request': {'subtype': subtype, ...request},
  });
}

/// 面板底部还有一个输入框，所以卡片里的输入框必须按提示语定位。
Finder findInputByHint(String hint) => find.byWidgetPredicate(
  (widget) =>
      widget is TextField &&
      widget.decoration?.hintText != null &&
      widget.decoration!.hintText!.contains(hint),
);

Finder findNoteField() => findInputByHint('一行备注');

void main() {
  testWidgets('回合收口后迟到的审批不再把回合算成进行中', (tester) async {
    // 用户 2026-12-05 口径：大总结已经渲染完，却因为后台复盘 fork 迟到的
    // `Remember` 审批把 `busy` 又顶回 true，暂停键按下去停不下来
    // （实测 05:10:17 result → 05:10:31 迟到审批 → 05:11:48 按暂停无效）。
    seedSession('approval-late-after-result');
    await pumpPanel(tester);

    chatSession.apply({
      'type': 'result',
      'subtype': 'success',
      'duration_ms': 1200,
      'total_cost_usd': 0.0,
      'usage': const <String, dynamic>{},
    });
    expect(chatSession.busy, isFalse);

    pushApproval(
      requestId: 'req-late-1',
      request: {
        'tool_name': 'Remember',
        'tool_use_id': 'toolu-late-1',
        'input': const <String, dynamic>{},
      },
    );
    await tester.pump();

    expect(
      chatSession.busy,
      isFalse,
      reason: '已结束的回合不该被迟到的审批重新算成进行中',
    );
    await unpump(tester);
  });

  testWidgets('审批前预筛的危险度渲染成中文徽标（CMD-042）', (tester) async {
    seedSession('approval-risk-high');
    pushApproval(
      requestId: 'req-risk-1',
      request: {
        'tool_name': 'PowerShell',
        'tool_use_id': 'toolu-risk-1',
        'input': {'command': 'Remove-Item -Recurse -Force D:\\tmp'},
        'risk_hint': 'high',
      },
    );
    await pumpPanel(tester);

    expect(find.text('高风险'), findsOneWidget);
    expect(find.text('高危'), findsNothing);
    await unpump(tester);
  });

  testWidgets('中风险与低风险各用自己的文案，没有 risk_hint 就不画徽标', (tester) async {
    seedSession('approval-risk-mixed');
    pushApproval(
      requestId: 'req-risk-2',
      request: {
        'tool_name': 'Write',
        'tool_use_id': 'toolu-risk-2',
        'input': {'file_path': 'a.txt'},
        'risk_hint': 'medium',
      },
    );
    await pumpPanel(tester);
    expect(find.text('中风险'), findsOneWidget);
    expect(find.text('低风险'), findsNothing);
    await unpump(tester);

    // 同一会话再来一张**没有** risk_hint 的卡：徽标必须彻底不出现。
    pushApproval(
      requestId: 'req-risk-3',
      request: {
        'tool_name': 'Read',
        'tool_use_id': 'toolu-risk-3',
        'input': {'file_path': 'b.txt'},
      },
    );
    await pumpPanel(tester);
    expect(find.text('高风险'), findsNothing);
    expect(find.text('中风险'), findsNothing);
    expect(find.text('低风险'), findsNothing);
    await unpump(tester);
  });

  testWidgets('危险命令审批卡写明「为什么问我」并给允许 / 拒绝', (tester) async {
    seedSession('approval-danger');
    pushApproval(
      requestId: 'req-1',
      request: {
        'tool_name': 'Cmd',
        'tool_use_id': 'toolu-1',
        'input': {'command': 'rm -rf /d/tmp/x'},
        'analysis': {
          'dangerous': ['递归强制删除'],
        },
      },
    );
    await pumpPanel(tester);

    expect(find.text('执行命令 · Cmd'), findsOneWidget);
    // 白箱账本：卡上直接回答「为什么问我」，不让用户去翻日志。
    expect(find.text('为什么问我：命中危险规则：递归强制删除'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '允许'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '拒绝'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('桥接缺失时点「允许」不假装送达：留卡 + 如实提示', (tester) async {
    seedSession('approval-no-bridge');
    pushApproval(
      requestId: 'req-2',
      request: {
        'tool_name': 'Cmd',
        'input': {'command': 'echo hi'},
      },
    );
    await pumpPanel(tester);

    await tester.tap(find.widgetWithText(LunacButton, '允许'));
    await tester.pump();

    // 卡还在（`handled` 没被设上），并且多了一条「没送达」的提示。
    expect(find.text('执行命令 · Cmd'), findsOneWidget);
    expect(find.text('审批没有送达 agent（进程未启动或已退出），请点右上角「重试」后再试。'), findsOneWidget);
    expect(chatSession.pendingApprovals.length, 1);
    await unpump(tester);
  });

  testWidgets('多条命令合成一张大卡，作废后整块消失', (tester) async {
    seedSession('approval-group');
    pushApproval(
      requestId: 'req-a',
      request: {
        'tool_name': 'Cmd',
        'input': {'command': 'npm run build'},
      },
    );
    pushApproval(
      requestId: 'req-b',
      request: {
        'tool_name': 'Write',
        'input': {'file_path': 'a.txt'},
      },
    );
    await pumpPanel(tester);

    expect(find.text('2 个命令需要你的确认'), findsOneWidget);
    // CMD-077：批量行也用语义化的中文动作名，而不是裸工具名。
    expect(find.text('执行命令'), findsOneWidget);
    expect(find.text('修改文件'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '全部允许'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '全部取消'), findsOneWidget);
    // 每行都有允许 / 取消（图标按钮）。
    expect(find.byIcon(Icons.check), findsNWidgets(2));
    expect(find.byIcon(Icons.close), findsNWidgets(2));

    // agent 重启 / 回合结束时这些 request_id 已失效：必须整块消失，不留死按钮。
    expect(chatSession.invalidateApprovals('agent 已重启，这张卡已失效'), 2);
    // 逐条把卡重建成「已处理」的形态（卡上的按钮不该再出现）。
    await unpump(tester);
    await pumpPanel(tester);
    expect(find.text('2 个命令需要你的确认'), findsNothing);
    expect(find.byType(LunacButton), findsNothing);
    await unpump(tester);
  });

  testWidgets('计划审批卡：逐条开关、关掉的步数与批准键的禁用边界', (tester) async {
    seedSession('approval-plan');
    pushApproval(
      requestId: 'req-plan',
      request: {
        'tool_name': 'ExitPlanMode',
        'input': {'plan': '- 读取配置\n- 修改入口\n- 跑测试'},
      },
    );
    await pumpPanel(tester);

    expect(find.text('计划待批准'), findsOneWidget);
    expect(find.text('3 步 · 保留 3 步'), findsOneWidget);

    await tester.tap(find.text('读取配置'));
    await tester.pump();
    expect(find.text('3 步 · 保留 2 步'), findsOneWidget);
    expect(find.text('已关掉 1 步'), findsOneWidget);

    // 全部关掉且没有备注 ⇒ 批准键不可点（交一份空计划出去等于让 agent 随便发挥）。
    await tester.tap(find.text('修改入口'));
    await tester.pump();
    await tester.tap(find.text('跑测试'));
    await tester.pump();
    expect(find.text('3 步 · 保留 0 步'), findsOneWidget);
    final approve = tester.widget<LunacButton>(
      find.widgetWithText(LunacButton, '批准并执行'),
    );
    expect(approve.onPressed, isNull);

    // 补一行备注就重新可点：空计划 + 明确指示仍然是一次有效批准。
    await tester.enterText(findNoteField(), '先只跑测试');
    await tester.pump();
    final enabled = tester.widget<LunacButton>(
      find.widgetWithText(LunacButton, '批准并执行'),
    );
    expect(enabled.onPressed, isNotNull);
    await unpump(tester);
  });

  testWidgets('elicitation 卡按 schema 画控件，提交后如实提示未送达', (tester) async {
    seedSession('approval-elicitation');
    pushApproval(
      requestId: 'req-elicit',
      subtype: 'elicitation',
      request: {
        'message': '请补充目标分支',
        'requestedSchema': {
          'type': 'object',
          'properties': {
            'branch': {'type': 'string', 'title': '分支', 'description': '目标分支名'},
            'force': {'type': 'boolean', 'title': '强制推送'},
            'mode': {
              'type': 'string',
              'title': '模式',
              'enum': ['fast', 'safe'],
            },
          },
          'required': ['branch'],
        },
      },
    );
    await pumpPanel(tester);

    expect(find.text('请补充目标分支'), findsOneWidget);
    expect(find.text('分支 *'), findsOneWidget);
    expect(find.text('强制推送'), findsOneWidget);
    expect(find.text('模式'), findsOneWidget);
    expect(find.byType(Checkbox), findsOneWidget);
    expect(find.byType(DropdownButton<String>), findsOneWidget);

    await tester.enterText(findInputByHint('目标分支名'), 'main');
    await tester.tap(find.widgetWithText(LunacButton, '提交'));
    await tester.pump();
    expect(find.text('审批没有送达 agent（进程未启动或已退出），请点右上角「重试」后再试。'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('MCP 信任卡列出服务器，处理过只留一行结论', (tester) async {
    seedSession('approval-trust');
    pushApproval(
      requestId: 'req-trust',
      subtype: 'mcp_trust',
      request: {
        'project': 'D:\\cc\\lunac-master',
        'servers': [
          {'name': 'files', 'transport': 'stdio', 'target': 'npx fs-server'},
        ],
      },
    );
    await pumpPanel(tester);

    expect(find.text('项目要启动这些 MCP 服务器'), findsOneWidget);
    expect(find.text('D:\\cc\\lunac-master'), findsOneWidget);
    expect(find.text('files'), findsOneWidget);
    expect(find.text('npx fs-server'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '始终信任'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '仅本次'), findsOneWidget);

    // 作废（= 已处理）之后不再是可点的卡，只剩标题一行。
    chatSession.invalidateApprovals('回合结束');
    await unpump(tester);
    await pumpPanel(tester);
    expect(find.widgetWithText(LunacButton, '始终信任'), findsNothing);
    expect(find.text('项目 MCP 服务器'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('采样卡写清借用本机模型的服务器与规模', (tester) async {
    seedSession('approval-sampling');
    pushApproval(
      requestId: 'req-sampling',
      subtype: 'mcp_sampling',
      request: {
        'server': 'remote-llm',
        'messageCount': 3,
        'maxTokens': 512,
        'viaHttp': true,
      },
    );
    await pumpPanel(tester);

    expect(find.text('remote-llm'), findsOneWidget);
    expect(find.text('消息 3 条 · 最多 512 tokens'), findsOneWidget);
    // viaHttp=true：请求由服务器经 HTTP 主动推来，必须标出这条风险。
    expect(find.text('这条请求由服务器经 HTTP 主动推来，请确认来源。'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '允许（本会话）'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('未知审批子类型如实提示，不画假按钮', (tester) async {
    seedSession('approval-unknown');
    pushApproval(requestId: 'req-unknown', subtype: 'something_new');
    await pumpPanel(tester);

    expect(find.text('agent 请求确认：something_new（该类型审批尚未接入）'), findsOneWidget);
    expect(find.byType(LunacButton), findsNothing);
    expect(chatSession.pendingApprovals, isEmpty);
    await unpump(tester);
  });

  // ── CMD-064：SetWorkspace 的审批、批量标题与命令可读性 ──────────────

  test('SetWorkspace / CronCreate / TaskEnqueue 在任何档位都不自动放行', () {
    for (final tool in ['SetWorkspace', 'CronCreate', 'TaskEnqueue']) {
      for (final mode in ['auto', 'allowlist', 'manual']) {
        expect(
          shouldAutoApprove(toolName: tool, analysis: null, runMode: mode),
          isFalse,
          reason: '$tool 在 $mode 档也必须人工确认',
        );
      }
    }
  });

  testWidgets('只切工作区时用专属标题；混着别的命令时给出准确条数', (tester) async {
    seedSession('approval-workspace-title');
    pushApproval(
      requestId: 'req-ws-single',
      request: {
        'tool_name': 'SetWorkspace',
        'input': {'path': r'D:\cc\lunac-master'},
      },
    );
    await pumpPanel(tester);
    expect(find.text(r'切换工作区 · D:\cc\lunac-master'), findsOneWidget);
    await unpump(tester);

    seedSession('approval-workspace-mixed');
    pushApproval(
      requestId: 'req-ws-mixed',
      request: {
        'tool_name': 'SetWorkspace',
        'input': {'path': r'D:\cc\lunac-master'},
      },
    );
    pushApproval(
      requestId: 'req-cmd-mixed',
      request: {
        'tool_name': 'Cmd',
        'input': {'command': 'npm run build'},
      },
    );
    await pumpPanel(tester);
    // 批量标题不得把另一条命令藏起来：条数写在这里，下一行列出每条命令。
    expect(find.text('2 项需要你的确认（含切换工作区）'), findsOneWidget);
    expect(find.text('模型请求切换工作区'), findsNothing);
    expect(find.textContaining('npm run build'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('审批卡命令原文可选中且不截断（forbidden #21 / #26）', (tester) async {
    seedSession('approval-selectable-command');
    final command = List.generate(
      12,
      (index) => 'echo line-$index-of-a-very-long-command',
    ).join('\n');
    pushApproval(
      requestId: 'req-long-cmd',
      request: {
        'tool_name': 'Cmd',
        'input': {'command': command},
      },
    );
    await pumpPanel(tester);

    final selectable = tester.widgetList<SelectableText>(
      find.byType(SelectableText),
    );
    expect(
      selectable.any(
        (widget) =>
            (widget.data ?? '').contains('line-11-of-a-very-long-command') &&
            (widget.data ?? '').contains('line-0-of-a-very-long-command'),
      ),
      isTrue,
      reason: '命令详情必须是完整、可拖选的 SelectableText（12 行全在），而不是 6 行截断的 Text',
    );
    await unpump(tester);
  });

  // ── CMD-077：交互式 AskUserQuestion 卡 ─────────────────────────

  test('AskUserQuestion 题目解析 + 结构化 answers 与 core-agent 口径一致', () {
    final questions = askUserQuestionsOf({
      'questions': [
        {
          'header': '技术栈',
          'question': '选哪个技术栈？',
          'options': [
            {'label': 'Dart', 'description': 'Flutter 默认'},
            {'label': 'TypeScript', 'description': 'Node 生态'},
          ],
        },
        {
          'header': '范围',
          'question': '要覆盖哪些测试？',
          'multiSelect': true,
          'options': [
            {'label': '单元测试'},
            {'label': '集成测试'},
            {'label': '回归测试'},
          ],
        },
      ],
    });
    expect(questions, hasLength(2));
    expect(questions.first.header, '技术栈');
    expect(questions.first.multiSelect, isFalse);
    expect(questions.last.options.map((o) => o.label), [
      '单元测试',
      '集成测试',
      '回归测试',
    ]);

    final answers = buildAskAnswers(
      questions,
      [
        {'Dart'},
        {'单元测试', '回归测试'},
      ],
      ['', '补充说明'],
    );
    // 键必须是题目原文；单选是字符串，多选是字符串数组（core-agent 的 answer_text）。
    expect(answers['选哪个技术栈？'], 'Dart');
    expect(answers['要覆盖哪些测试？'], ['单元测试', '回归测试', '补充说明']);
    expect(answers.keys, containsAll(['选哪个技术栈？', '要覆盖哪些测试？']));
  });

  test('单选叠加自定义补充时合并在同一个答案里', () {
    final questions = askUserQuestionsOf({
      'questions': [
        {
          'question': '选哪个？',
          'options': [
            {'label': 'A'},
            {'label': 'B'},
          ],
        },
      ],
    });
    final answers = buildAskAnswers(
      questions,
      [
        {'A'},
      ],
      ['再补一句'],
    );
    expect(answers['选哪个？'], 'A（再补一句）');
  });

  testWidgets('AskUserQuestion 单选卡：header / 描述 / 选择后提交，绝不显示原始 JSON', (
    tester,
  ) async {
    seedSession('ask-single');
    pushApproval(
      requestId: 'req-ask-single',
      request: {
        'tool_name': 'AskUserQuestion',
        'tool_use_id': 'toolu-ask-single',
        'input': {
          'questions': [
            {
              'header': '技术栈',
              'question': '选哪个技术栈？',
              'options': [
                {'label': 'Dart', 'description': 'Flutter 默认'},
                {'label': 'TypeScript', 'description': 'Node 生态'},
              ],
            },
          ],
        },
      },
    );
    await pumpPanel(tester);

    expect(find.text('技术栈'), findsOneWidget);
    expect(find.text('选哪个技术栈？'), findsOneWidget);
    expect(find.text('Dart'), findsOneWidget);
    expect(find.text('Flutter 默认'), findsOneWidget);
    expect(find.textContaining('"questions"'), findsNothing);
    expect(find.textContaining('"options"'), findsNothing);
    expect(find.textContaining('{"'), findsNothing);

    final before = tester.widget<LunacButton>(
      find.widgetWithText(LunacButton, '提交回答'),
    );
    expect(before.onPressed, isNull, reason: '没选任何选项时不能提交空答案');

    await tester.tap(find.text('Dart'));
    await tester.pump();
    expect(find.byIcon(Icons.radio_button_checked), findsOneWidget);
    final after = tester.widget<LunacButton>(
      find.widgetWithText(LunacButton, '提交回答'),
    );
    expect(after.onPressed, isNotNull);
    after.onPressed!();
    await tester.pump();
    final notices = chatSession.entries
        .where((item) => item.kind == ChatEntryKind.notice)
        .map((item) => item.text)
        .toList();
    expect(notices, contains('审批没有送达 agent（进程未启动或已退出），请点右上角「重试」后再试。'));
    expect(chatSession.entries.last.handled, isFalse);
    // 测试进程没有桥接：回执不能假装送达（模型里必须有一条如实提示）。
    // 提示行可能在长卡片下方，ListView 未构建；断言模型即可。
    expect(find.text('选哪个技术栈？'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('AskUserQuestion 多题分页：一页一题 + 页码 + 上一页 / 下一页', (tester) async {
    seedSession('ask-paged');
    pushApproval(
      requestId: 'req-ask-paged',
      request: {
        'tool_name': 'AskUserQuestion',
        'tool_use_id': 'toolu-ask-paged',
        'input': {
          'questions': [
            for (var i = 1; i <= 3; i++)
              {
                'header': '第 $i 题',
                'question': '问题 $i 是什么？',
                'options': [
                  {'label': '选项 $i-A'},
                  {'label': '选项 $i-B'},
                ],
              },
          ],
        },
      },
    );
    await pumpPanel(tester);

    // CMD-079：多题只显示当前页，页码清楚，第一页没有「上一页」。
    expect(find.text('1 / 3'), findsOneWidget);
    expect(find.text('问题 1 是什么？'), findsOneWidget);
    expect(find.text('问题 2 是什么？'), findsNothing);
    expect(find.widgetWithText(LunacButton, '上一页'), findsNothing);
    expect(find.widgetWithText(LunacButton, '下一页'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '提交回答'), findsNothing);

    await tester.tap(find.widgetWithText(LunacButton, '下一页'));
    await tester.pump();
    expect(find.text('2 / 3'), findsOneWidget);
    expect(find.text('问题 2 是什么？'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '上一页'), findsOneWidget);

    await tester.tap(find.widgetWithText(LunacButton, '下一页'));
    await tester.pump();
    expect(find.text('3 / 3'), findsOneWidget);
    expect(find.text('问题 3 是什么？'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '提交回答'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '下一页'), findsNothing);

    await tester.tap(find.widgetWithText(LunacButton, '上一页'));
    await tester.pump();
    expect(find.text('2 / 3'), findsOneWidget);
    expect(find.textContaining('"questions"'), findsNothing);
    await unpump(tester);
  });

  testWidgets('已回答是可折叠分页下拉卡，嵌在回合执行过程里', (tester) async {
    // CMD-079：按真实顺序构造一回合 —— 提问 → 问答审批 → 最终回答。
    chatSession.clear();
    chatSession.addUser('要覆盖哪些测试？');
    pushApproval(
      requestId: 'req-ask-multi',
      request: {
        'tool_name': 'AskUserQuestion',
        'tool_use_id': 'toolu-ask-multi',
        'input': {
          'questions': [
            {
              'header': '范围',
              'question': '要覆盖哪些测试？',
              'multiSelect': true,
              'options': [
                {'label': '单元测试', 'description': '快'},
                {'label': '集成测试', 'description': '慢'},
              ],
            },
            {
              'header': '节奏',
              'question': '多久跑一次？',
              'options': [
                {'label': '每次提交'},
                {'label': '每天'},
              ],
            },
          ],
        },
      },
    );
    await pumpPanel(tester);

    await tester.tap(find.text('单元测试'));
    await tester.pump();
    await tester.tap(find.text('集成测试'));
    await tester.pump();
    expect(find.byIcon(Icons.check_box_outlined), findsNWidgets(2));

    final entry = chatSession.entries.firstWhere(
      (item) => item.kind == ChatEntryKind.approval,
    );
    entry.handled = true;
    entry.detail = '';
    entry.askAnswers = const {
      '要覆盖哪些测试？': ['单元测试', '集成测试'],
      '多久跑一次？': '每天',
    };
    chatSession.apply({
      'type': 'assistant',
      'message': {
        'role': 'assistant',
        'content': [
          {'type': 'text', 'text': '好的，按你的选择来。'},
        ],
      },
    });
    chatSession.apply({
      'type': 'result',
      'subtype': 'success',
      'is_error': false,
    });
    await unpump(tester);
    await pumpPanel(tester);

    // 回合收口后过程收成一行；`已回答` 卡在这一行的执行过程里，不是在答案下面。
    final processRow = find.textContaining('执行过程 ·');
    expect(processRow, findsOneWidget);
    expect(find.text('已回答 · 2 个问题'), findsNothing, reason: '折叠态零渲染');
    await tester.tap(processRow);
    await tester.pump();
    // 展开「执行过程」后还要展开这一轮的任务抽屉（两层折叠，与压缩卡同构）。
    await tester.tap(find.byIcon(Icons.checklist_rtl));
    await tester.pump();
    expect(find.text('已回答 · 2 个问题'), findsOneWidget);

    // 下拉卡默认收起；展开后按页显示原题 + 答案。
    expect(find.text('1 / 2'), findsNothing);
    expect(find.text('单元测试、集成测试'), findsNothing);
    await tester.tap(find.text('已回答 · 2 个问题'));
    await tester.pump();
    expect(find.text('单元测试、集成测试'), findsOneWidget);
    expect(find.text('1 / 2'), findsOneWidget);
    expect(find.text('问题'), findsOneWidget);
    expect(find.text('回答'), findsOneWidget);

    await tester.tap(find.widgetWithText(LunacButton, '下一页'));
    await tester.pump();
    expect(find.text('多久跑一次？'), findsOneWidget);
    expect(find.text('每天'), findsOneWidget);
    expect(find.text('2 / 2'), findsOneWidget);
    expect(find.textContaining('"questions"'), findsNothing);
    expect(find.textContaining('{'), findsNothing);
    await unpump(tester);
  });

  // ── CMD-077：审批卡 v1 版式 ────────────────────────────────────

  testWidgets('写类工具用语义标题 + 文件 chip + 结构化摘要', (tester) async {
    seedSession('approval-write-layout');
    pushApproval(
      requestId: 'req-write-layout',
      request: {
        'tool_name': 'Write',
        'input': {
          'file_path': r'D:\cc\lunac-master\app-flutter\lib\search\chat\pet.rs',
          'content': 'a\nb',
        },
      },
    );
    await pumpPanel(tester);

    expect(find.text('修改文件 · pet.rs'), findsOneWidget);
    expect(find.text('写入 2 行 · 3 字符'), findsOneWidget);
    expect(find.textContaining('"file_path"'), findsNothing);
    expect(find.widgetWithText(LunacButton, '允许'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '始终允许'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '拒绝'), findsOneWidget);
    await unpump(tester);
  });

  testWidgets('执行命令用 PowerShell 语义标题；工作区 / 定时 / 队列不出现始终允许', (tester) async {
    seedSession('approval-command-layout');
    pushApproval(
      requestId: 'req-ps-layout',
      request: {
        'tool_name': 'PowerShell',
        'input': {'command': 'Get-ChildItem -Force'},
      },
    );
    await pumpPanel(tester);
    expect(find.text('执行命令 · PowerShell'), findsOneWidget);
    expect(find.text('命令'), findsOneWidget);
    expect(find.widgetWithText(LunacButton, '始终允许'), findsOneWidget);
    await unpump(tester);

    for (final tool in ['SetWorkspace', 'CronCreate', 'TaskEnqueue']) {
      seedSession('approval-$tool-layout');
      pushApproval(
        requestId: 'req-$tool-layout',
        request: {
          'tool_name': tool,
          'input': tool == 'SetWorkspace'
              ? {'path': r'D:\cc\lunac-master', 'reason': '需要改这个仓库'}
              : tool == 'CronCreate'
              ? {
                  'schedule': {'kind': 'every', 'everyMinutes': 30},
                  'prompt': '检查构建',
                }
              : {'prompt': '跑一次长任务'},
        },
      );
      await pumpPanel(tester);
      expect(
        find.widgetWithText(LunacButton, '始终允许'),
        findsNothing,
        reason: '$tool 必须每次都人工裁决，不能给「始终允许」',
      );
      expect(find.widgetWithText(LunacButton, '允许'), findsOneWidget);
      await unpump(tester);
    }
  });

  test('canAlwaysAllowTool：永不自动放行的工具一律拒绝', () {
    for (final tool in [
      'AskUserQuestion',
      'ExitPlanMode',
      'Screenshot',
      'RunScript',
      'SetWorkspace',
      'CronCreate',
      'TaskEnqueue',
    ]) {
      expect(canAlwaysAllowTool(tool), isFalse, reason: tool);
    }
    expect(canAlwaysAllowTool('Write'), isTrue);
    expect(canAlwaysAllowTool('PowerShell'), isTrue);
  });
}
