import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/chat_model.dart';
import 'package:lunac/search/chat_panel.dart';

void noop() {}

Future<void> pumpPanel(WidgetTester tester) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 720,
          height: 900,
          child: ChatPanel(onClose: noop, autoStart: false),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

void main() {
  testWidgets('clicking the same task tab again collapses the drawer', (
    tester,
  ) async {
    chatSession.restore(
      id: 'test-tab-toggle',
      messages: const [ChatMessage('user', '随便问一句')],
      steps: const [
        {'kind': 'user', 'text': '随便问一句'},
      ],
    );
    // 任务条只在有内容时出现：给一条 TodoWrite，待办页才有可切换的面板。
    chatSession.apply({
      'type': 'assistant',
      'message': {
        'role': 'assistant',
        'content': [
          {
            'type': 'tool_use',
            'id': 'todo-test',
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
    await pumpPanel(tester);

    expect(find.text('测试待办'), findsNothing);
    await tester.tap(find.text('待办 0/1'));
    await tester.pump();
    expect(find.text('测试待办'), findsOneWidget);

    // 2026-11-21 用户口径：再点同一个页签应当收起，而不是保持展开。
    await tester.tap(find.text('待办 0/1'));
    await tester.pump();
    expect(find.text('测试待办'), findsNothing);
  });

  testWidgets('restored turns keep one task drawer per question', (
    tester,
  ) async {
    chatSession.restore(
      id: 'test-turn-drawers',
      messages: const [
        ChatMessage('user', '任务一'),
        ChatMessage('assistant', '中间输出'),
        ChatMessage('user', '任务二'),
        ChatMessage('assistant', '最终答案'),
      ],
      steps: const [
        {'kind': 'user', 'text': '任务一'},
        {'kind': 'assistant', 'text': '中间输出'},
        {'kind': 'user', 'text': '任务二'},
        {'kind': 'assistant', 'text': '最终答案'},
      ],
    );
    await pumpPanel(tester);

    // 2026-12-05 口径：恢复出来的已完成回合同样收成「执行过程 · N 项」一行 ——
    // 重启后不再把每个回合的过程块平铺出来（两个提问 → 两行折叠条）。
    expect(find.textContaining('执行过程 · '), findsNWidgets(2));
    expect(find.byIcon(Icons.checklist_rtl), findsNothing);
    // 最终正文始终平铺。
    expect(find.text('最终答案'), findsOneWidget);

    // 展开第一个回合的执行过程，里面才是任务抽屉与小总结。
    await tester.tap(find.textContaining('执行过程 · ').first);
    await tester.pump();
    expect(find.byIcon(Icons.checklist_rtl), findsOneWidget);
    expect(find.text('中间输出'), findsOneWidget);
    final summaryY = tester.getTopLeft(find.text('中间输出')).dy;
    final finalY = tester.getTopLeft(find.text('最终答案')).dy;
    expect(summaryY, lessThan(finalY), reason: '小总结应在大总结之前');
  });

  testWidgets('a turn whose process was trimmed still keeps its drawer', (
    tester,
  ) async {
    // 历史体积上限只保留用户提问、丢掉早期过程 ⇒ 仍然要有任务抽屉，不能只剩 1 个。
    chatSession.restore(
      id: 'test-trimmed-turns',
      messages: const [
        ChatMessage('user', '第一个任务'),
        ChatMessage('user', '第二个任务'),
        ChatMessage('assistant', '最终答案'),
      ],
      steps: const [
        {'kind': 'user', 'text': '第一个任务'},
        {'kind': 'user', 'text': '第二个任务'},
        {'kind': 'assistant', 'text': '最终答案'},
      ],
    );
    await pumpPanel(tester);

    // 两个回合各收成一行；过程被裁掉的那一轮展开后仍要有抽屉（不能只剩 1 个）。
    expect(find.textContaining('执行过程 · '), findsNWidgets(2));
    await tester.tap(find.textContaining('执行过程 · ').first);
    await tester.pump();
    expect(find.byIcon(Icons.checklist_rtl), findsOneWidget);
    await tester.tap(find.byIcon(Icons.checklist_rtl));
    await tester.pump();
    expect(find.text('这一轮的过程记录已压缩，没有可展开的条目'), findsOneWidget);
  });

  testWidgets('restored history collapses every completed turn into one row', (
    tester,
  ) async {
    // 用户 2026-12-05 口径：重启 Lunac 后已完成回合同样要折进「执行过程」一行，
    // 不再走 `_model.restored` 的平铺捷径（那条捷径绕开了合并逻辑）。
    chatSession.restore(
      id: 'test-restored-collapse',
      messages: const [
        ChatMessage('user', '第一件事'),
        ChatMessage('assistant', '第一件完成。'),
        ChatMessage('user', '第二件事'),
        ChatMessage('assistant', '第二件完成。'),
      ],
      steps: const [
        {'kind': 'user', 'text': '第一件事'},
        {'kind': 'assistant', 'text': '中间一句一'},
        {'kind': 'toolUse', 'name': 'Read', 'id': 'g1', 'detail': '{}'},
        {'kind': 'assistant', 'text': '第一件完成。'},
        {'kind': 'user', 'text': '第二件事'},
        {'kind': 'assistant', 'text': '中间一句二'},
        {'kind': 'assistant', 'text': '第二件完成。'},
      ],
    );
    await pumpPanel(tester);

    expect(
      chatSession.restored,
      isTrue,
      reason: '这条用例的前提就是「刚重启、模型处于 restored 态」',
    );
    // 两个回合 → 两行折叠条；过程块一条都不平铺。
    expect(find.textContaining('执行过程 · '), findsNWidgets(2));
    expect(find.text('中间一句一'), findsNothing);
    expect(find.text('中间一句二'), findsNothing);
    // 折叠态只剩一行，不再受窗口化上限影响（历史全部可见）。
    expect(find.textContaining('加载更早对话'), findsNothing);

    // 展开第一回合：执行过程条 → 任务抽屉（两层都是默认折叠），过程条目回到原位。
    await tester.tap(find.textContaining('执行过程 · ').first);
    await tester.pump();
    expect(find.byIcon(Icons.checklist_rtl), findsOneWidget);
    await tester.tap(find.byIcon(Icons.checklist_rtl));
    await tester.pump();
    expect(find.text('中间一句一'), findsOneWidget);
    expect(find.text('中间一句二'), findsNothing);
  });

  testWidgets('preamble before the first TaskPhase merges into that bar', (
    tester,
  ) async {
    chatSession.restore(
      id: 'test-task-phase-preamble',
      messages: const [
        ChatMessage('user', '做一件事'),
        ChatMessage('assistant', '先说明一下。'),
        ChatMessage('assistant', '全部完成。'),
      ],
      steps: const [
        {'kind': 'user', 'text': '做一件事'},
        {'kind': 'assistant', 'text': '先说明一下。'},
        {'kind': 'taskPhaseStart', 'text': '第一步'},
        {'kind': 'taskPhaseDone', 'text': '第一步完成'},
        {'kind': 'assistant', 'text': '全部完成。'},
      ],
    );
    await pumpPanel(tester);

    expect(find.textContaining('执行过程 · '), findsOneWidget);
    expect(find.text('第一步'), findsNothing);
    await tester.tap(find.textContaining('执行过程 · '));
    await tester.pump();
    expect(find.byIcon(Icons.checklist_rtl), findsOneWidget);
    expect(find.text('第一步'), findsOneWidget);
    expect(find.text('第一步完成'), findsOneWidget);
    expect(find.text('全部完成。'), findsOneWidget);
    // 前言属于第一个任务的过程块，不单独成条（抽屉折叠时不可见）。
    expect(find.text('先说明一下。'), findsNothing);

    await tester.tap(find.byIcon(Icons.checklist_rtl));
    await tester.pump();
    expect(find.text('先说明一下。'), findsOneWidget);
  });

  testWidgets('TaskPhase done without start still shows its summary', (
    tester,
  ) async {
    chatSession.restore(
      id: 'test-task-phase-orphan-done',
      messages: const [
        ChatMessage('user', '做一件事'),
        ChatMessage('assistant', '大总结。'),
      ],
      steps: const [
        {'kind': 'user', 'text': '做一件事'},
        {'kind': 'taskPhaseDone', 'text': '孤儿小总结'},
        {'kind': 'assistant', 'text': '大总结。'},
      ],
    );
    await pumpPanel(tester);

    await tester.tap(find.textContaining('执行过程 · '));
    await tester.pump();
    // 漏了 start 也要给结论一个任务条（标题回落到用户提问），不能把总结丢掉。
    expect(find.byIcon(Icons.checklist_rtl), findsOneWidget);
    expect(find.text('孤儿小总结'), findsOneWidget);
    final summary = tester.getTopLeft(find.text('孤儿小总结')).dy;
    final big = tester.getTopLeft(find.text('大总结。')).dy;
    expect(summary, lessThan(big));
  });

  testWidgets('TaskPhase renders bar -> commands -> small summary in order', (
    tester,
  ) async {
    chatSession.restore(
      id: 'test-task-phase-order',
      messages: const [
        ChatMessage('user', '做两个步骤'),
        ChatMessage('assistant', '两个步骤都完成了。'),
      ],
      steps: const [
        {'kind': 'user', 'text': '做两个步骤'},
        {'kind': 'taskPhaseStart', 'text': '第一步'},
        {'kind': 'thinking', 'text': '先看文件'},
        {'kind': 'toolUse', 'name': 'Read', 'id': 'r1', 'detail': '{}'},
        {'kind': 'taskPhaseDone', 'text': '第一步完成'},
        {'kind': 'taskPhaseStart', 'text': '第二步'},
        {'kind': 'taskPhaseDone', 'text': '第二步完成'},
        {'kind': 'assistant', 'text': '两个步骤都完成了。'},
      ],
    );
    await pumpPanel(tester);

    await tester.tap(find.textContaining('执行过程 · '));
    await tester.pump();
    final first = tester.getTopLeft(find.text('第一步')).dy;
    final summary1 = tester.getTopLeft(find.text('第一步完成')).dy;
    final second = tester.getTopLeft(find.text('第二步')).dy;
    final summary2 = tester.getTopLeft(find.text('第二步完成')).dy;
    final big = tester.getTopLeft(find.text('两个步骤都完成了。')).dy;
    expect(first, lessThan(summary1));
    expect(summary1, lessThan(second));
    expect(second, lessThan(summary2));
    expect(summary2, lessThan(big));
  });
}
