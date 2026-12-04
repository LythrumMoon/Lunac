// 意图编排回归（`lib/search/intent_orchestrator.dart`，CMD-127A）。
//
// 只盯五件事：直发 / 编排的判定口径、拆解与格式化、burst 合并（倒计时重置）、
// 四个手动动作（暂停 / 立即执行 / 原样直发 / 取消）、卡片渲染。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/intent_orchestrator.dart';

void main() {
  group('classifyPromptIntent', () {
    test('直发：slash 命令、短单意图', () {
      expect(classifyPromptIntent('/compact'), IntentTrack.direct);
      expect(classifyPromptIntent(' /new  '), IntentTrack.direct);
      expect(classifyPromptIntent('帮我看看这个报错的堆栈'), IntentTrack.direct);
      expect(
        classifyPromptIntent('看一下这张图', attachmentCount: 1),
        IntentTrack.direct,
      );
    });

    test('编排：编号多事项 / 长文本多连接词 / 多附件', () {
      expect(
        classifyPromptIntent('1. 改登录页\n2. 改注册页'),
        IntentTrack.orchestrated,
      );
      expect(
        classifyPromptIntent('1、改标题 2、加测试'),
        IntentTrack.orchestrated,
      );
      expect(
        classifyPromptIntent('① 改标题 ② 加测试'),
        IntentTrack.orchestrated,
      );
      expect(
        classifyPromptIntent(
          '我们需要把搜索面板的输入框重做一遍，需要处理多行输入的高度自适应，并且要保证光标的可见性，'
          '还有要在底部加一个提示条，同时不能破坏原有的快捷键绑定，顺便确认一下主题色不变，'
          '另外补充单元测试，最后跑一遍全量分析确认零问题。',
        ),
        IntentTrack.orchestrated,
      );
      expect(
        classifyPromptIntent('看看这几张图', attachmentCount: 2),
        IntentTrack.orchestrated,
      );
    });
  });

  group('split / format', () {
    test('按编号拆解，格式化出逐项微工单', () {
      final subtasks = splitIntoSubtasks('1. 改标题\n2. 加测试\n3. 跑分析');
      expect(subtasks.length, 3);
      expect(subtasks[0].detail, '改标题');
      expect(subtasks[0].enabled, isTrue);
      expect(subtasks.map((ConvergedSubtask s) => s.id).toList(), <String>[
        'sub-1',
        'sub-2',
        'sub-3',
      ]);

      final plan = ConvergedPlan(
        rawMessages: <String>['1. 改标题\n2. 加测试'],
        attachments: const <String>[],
        subtasks: subtasks,
      );
      final prompt = formatConvergedPrompt(plan);
      expect(prompt, contains('1. 改标题'));
      expect(prompt, contains('3. 跑分析'));
      expect(prompt, contains('验证'));
    });

    test('多意图连接词与条数上限', () {
      final subtasks = splitIntoSubtasks('改标题并且加测试顺便更新文档');
      expect(subtasks.length, 3);
      expect(splitIntoSubtasks('   '), isEmpty);

      final many = List<String>.generate(12, (int i) => '${i + 1}. 事项$i').join('\n');
      expect(splitIntoSubtasks(many).length, kMaxSubtasks);
    });
  });

  group('ConvergedPlanController', () {
    testWidgets('absorbFollowUp 合并文本 / 去重附件 / 重置倒计时', (
      WidgetTester tester,
    ) async {
      await tester.pumpWidget(const SizedBox());
      final sent = <String>[];
      final sentAttachments = <List<String>>[];
      final controller = ConvergedPlanController();
      addTearDown(controller.dispose);
      controller.stage(
        '1. 改标题\n2. 加测试',
        <String>['a.png'],
        onDispatch: (String prompt, List<String> attachments) {
          sent.add(prompt);
          sentAttachments.add(attachments);
        },
      );
      expect(controller.activePlan!.subtasks.length, 2);

      await tester.pump(const Duration(seconds: 1));
      await tester.pump(const Duration(seconds: 1));
      expect(controller.secondsRemaining, 3);

      controller.absorbFollowUp('另外加一个导出按钮', <String>['a.png', 'b.png']);
      expect(controller.secondsRemaining, 5);
      expect(controller.activePlan!.rawMessages.length, 2);
      expect(controller.activePlan!.attachments, <String>['a.png', 'b.png']);
      expect(controller.activePlan!.subtasks.length, 3);
      expect(sent, isEmpty);

      // 重置后的 5 秒走完 ⇒ 自动按微工单下发。
      for (var i = 0; i < kConvergeCountdownSeconds; i++) {
        await tester.pump(const Duration(seconds: 1));
      }
      expect(sent.length, 1);
      expect(sent.single, contains('1. 改标题'));
      expect(sent.single, contains('导出按钮'));
      expect(sentAttachments.single, <String>['a.png', 'b.png']);
      expect(controller.activePlan, isNull);
    });

    testWidgets('暂停 / 继续 / 立即执行 / 原样直发 / 取消', (
      WidgetTester tester,
    ) async {
      await tester.pumpWidget(const SizedBox());
      var dispatched = 0;
      String lastPrompt = '';
      final controller = ConvergedPlanController();
      addTearDown(controller.dispose);
      void dispatch(String prompt, List<String> _) {
        dispatched++;
        lastPrompt = prompt;
      }

      controller.stage('1. 改标题\n2. 加测试', const <String>[], onDispatch: dispatch);

      // 暂停后倒计时不动。
      for (var i = 0; i < 3; i++) {
        await tester.pump(const Duration(seconds: 1));
      }
      controller.pauseCountdown();
      expect(controller.paused, isTrue);
      for (var i = 0; i < 10; i++) {
        await tester.pump(const Duration(seconds: 1));
      }
      expect(controller.secondsRemaining, 2);
      expect(dispatched, 0);

      // 继续：走完剩下 2 秒自动下发。
      controller.resumeCountdown();
      await tester.pump(const Duration(seconds: 2));
      expect(dispatched, 1);
      expect(lastPrompt, contains('逐项'));

      // 立即执行：不等倒计时，且只发启用的项。
      controller.stage('1. 改标题\n2. 加测试', const <String>[], onDispatch: dispatch);
      controller.toggleSubtask('sub-2');
      expect(controller.activePlan!.subtasks[1].enabled, isFalse);
      controller.updateSubtaskDetail('sub-1', '改搜索框标题');
      expect(controller.activePlan!.subtasks[0].detail, '改搜索框标题');
      controller.toggleEditing();
      expect(controller.editing, isTrue);
      controller.executeNow();
      expect(dispatched, 2);
      expect(lastPrompt, contains('改搜索框标题'));
      expect(lastPrompt, isNot(contains('加测试')));
      expect(controller.activePlan, isNull);
      expect(controller.editing, isFalse);

      // 原样直发：发原始文本。
      controller.stage('1. 改标题\n2. 加测试', <String>['x.png'], onDispatch: dispatch);
      controller.sendRawNow();
      expect(dispatched, 3);
      expect(lastPrompt, '1. 改标题\n2. 加测试');

      // 取消：不发任何东西，且定时器停掉。
      controller.stage('1. 改标题', const <String>[], onDispatch: dispatch);
      controller.cancel();
      expect(controller.activePlan, isNull);
      for (var i = 0; i < 8; i++) {
        await tester.pump(const Duration(seconds: 1));
      }
      expect(dispatched, 3);
    });
  });

  group('ConvergedTaskCard', () {
    testWidgets('渲染标题 / 倒计时 / 微工单 / 四个按钮', (WidgetTester tester) async {
      final controller = ConvergedPlanController();
      addTearDown(controller.dispose);

      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Align(
              alignment: Alignment.topLeft,
              child: ConvergedTaskCard(controller: controller),
            ),
          ),
        ),
      );
      // 没有计划时不画卡片。
      expect(find.byKey(const ValueKey('converged-header-title')), findsNothing);

      controller.stage(
        '1. 改标题\n2. 加测试',
        const <String>[],
        onDispatch: (String prompt, List<String> _) {},
      );
      await tester.pump();

      expect(find.text('已自动整理为 2 项微工单'), findsOneWidget);
      expect(find.text('5s 后自动执行'), findsOneWidget);
      expect(find.text('改标题'), findsOneWidget);
      expect(find.text('加测试'), findsOneWidget);
      expect(find.text('立即执行'), findsOneWidget);
      expect(find.text('编辑微调'), findsOneWidget);
      expect(find.text('原样直发'), findsOneWidget);
      expect(find.text('取消'), findsOneWidget);
      expect(find.byType(MouseRegion), findsWidgets);

      // 暂停 ⇒ 徽标改成暂停文案。
      controller.pauseCountdown();
      await tester.pump();
      expect(find.text('已暂停 · 可继续补充发送'), findsOneWidget);

      // 编辑微调 ⇒ 每项变成输入框。
      await tester.tap(find.byKey(const ValueKey('converged-toggle-editing')));
      await tester.pump();
      expect(find.byType(TextFormField), findsNWidgets(2));
      expect(find.text('完成编辑'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('converged-toggle-editing')));
      await tester.pump();
      expect(find.byType(TextFormField), findsNothing);

      // 取消 ⇒ 卡片收起。
      await tester.tap(find.byKey(const ValueKey('converged-cancel')));
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(milliseconds: 50));
      expect(controller.activePlan, isNull);
    });
  });
}
