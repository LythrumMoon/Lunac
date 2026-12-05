// 微工单气泡回归（CMD-127A，用户 2026-12-05 口径）：
//   · 气泡**只显示最后发给模型的清单**，那段内部提示词不上屏；
//   · 悬浮才出「原始消息」浮窗，里面是用户原话；
//   · 原始消息里的图片附件不出现在浮窗里（非图片附件照旧保留）；
//   · 清单与原始输入都随会话落盘，重开会话不能退回成整段提示词。
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/attachment_tokens.dart';
import 'package:lunac/search/chat_model.dart';
import 'package:lunac/search/chat_panel.dart';
import 'package:lunac/search/intent_orchestrator.dart';

const String _rawInput = '1. 打开预览工作区对话会跳到最上方\n2. 新建对话卡很久';

const List<String> _order = <String>[
  '打开预览工作区对话会跳到最上方',
  '新建对话卡很久',
];

String _promptFor(List<String> order) {
  final plan = ConvergedPlan(
    rawMessages: const <String>[_rawInput],
    attachments: const <String>[],
    subtasks: <ConvergedSubtask>[
      for (var i = 0; i < order.length; i++)
        ConvergedSubtask(id: 'sub-${i + 1}', title: order[i], detail: order[i]),
    ],
  );
  return formatConvergedPrompt(plan);
}

void main() {
  group('微工单气泡', () {
    testWidgets('只显示清单，下发给模型的提示词不上屏', (WidgetTester tester) async {
      final prompt = _promptFor(_order);
      // 前提：提示词里确实带着那句内部话术（否则本用例证明不了什么）。
      expect(prompt, contains('请按微工单逐项执行'));

      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: SingleChildScrollView(
              child: debugUserBubble(
                text: prompt,
                microOrder: _order,
                microOriginal: _rawInput,
              ),
            ),
          ),
        ),
      );

      final Finder list = find.byKey(const ValueKey('user-bubble-micro-order'));
      expect(list, findsOneWidget, reason: '微工单气泡必须走清单形态');
      expect(find.text('微工单 · 2 项'), findsOneWidget);
      expect(find.text(_order[0]), findsOneWidget);
      expect(find.text(_order[1]), findsOneWidget);
      // 内部提示词一个字都不许上屏。
      expect(find.textContaining('请按微工单逐项执行'), findsNothing);
      expect(find.textContaining('每完成一项先自检'), findsNothing);
      // 悬浮之前浮窗不存在。
      expect(
        find.byKey(const ValueKey('user-bubble-original-popup')),
        findsNothing,
      );
    });

    testWidgets('悬浮才弹出「原始消息」浮窗，离开即收起', (WidgetTester tester) async {
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: SingleChildScrollView(
              child: debugUserBubble(
                text: _promptFor(_order),
                microOrder: _order,
                microOriginal: _rawInput,
              ),
            ),
          ),
        ),
      );

      final Finder bubble = find.byKey(
        const ValueKey('user-bubble-micro-order'),
      );
      await tester.pump();
      final TestGesture gesture = await tester.createGesture(
        kind: PointerDeviceKind.mouse,
      );
      await gesture.addPointer(location: Offset.zero);
      addTearDown(gesture.removePointer);
      await gesture.moveTo(tester.getCenter(bubble));
      await tester.pumpAndSettle();

      final Finder popup = find.byKey(
        const ValueKey('user-bubble-original-popup'),
      );
      expect(popup, findsOneWidget, reason: '悬浮必须给出原始消息浮窗');
      expect(find.text('原始消息'), findsOneWidget);
      expect(
        find.descendant(of: popup, matching: find.textContaining('打开预览工作区')),
        findsOneWidget,
      );

      await gesture.moveTo(const Offset(400, 560));
      await tester.pumpAndSettle();
      expect(popup, findsNothing, reason: '鼠标离开浮窗必须收起');
    });

    testWidgets('普通提问仍然是原文气泡（微工单形态不外溢）', (
      WidgetTester tester,
    ) async {
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(body: SingleChildScrollView(child: _PlainBubbleHost())),
        ),
      );
      expect(find.byKey(const ValueKey('user-bubble-micro-order')), findsNothing);
      expect(find.text('帮我看下这个报错'), findsOneWidget);
    });
  });

  group('微工单落盘与还原', () {
    test('stepsJson → stepEntryOf 一字不差地还原清单与原始消息', () {
      final model = ChatModel();
      model.addUser(
        _promptFor(_order),
        microOrder: _order,
        microOriginal: _rawInput,
      );

      final steps = model.stepsJson();
      final userChip = steps.firstWhere(
        (Map<String, Object?> chip) => chip['kind'] == 'user',
      );
      expect(userChip['microOrder'], _order);
      expect(userChip['microOriginal'], _rawInput);

      final restored = stepEntryOf(userChip);
      expect(restored, isNotNull);
      expect(restored!.microOrder, _order);
      expect(restored.microOriginal, _rawInput);
      // 落盘的仍然是完整提示词 —— agent 那一侧的口径不能因此改变。
      expect(restored.text, contains('请按微工单逐项执行'));
    });

    test('普通提问落盘不带微工单字段（老记录读回是空清单）', () {
      final model = ChatModel()..addUser('帮我看下这个报错');
      final userChip = model
          .stepsJson()
          .firstWhere((Map<String, Object?> chip) => chip['kind'] == 'user');
      expect(userChip.containsKey('microOrder'), isFalse);
      expect(userChip.containsKey('microOriginal'), isFalse);

      final restored = stepEntryOf(<String, Object?>{'kind': 'user', 'text': 'q'});
      expect(restored!.microOrder, isEmpty);
      expect(restored.microOriginal, '');
    });
  });

  group('stripImageAttachments', () {
    test('剔掉图片附件，非图片附件原样保留', () {
      final raw =
          '看看这两张 ${attachSegment(r'D:\shot\a.bmp')}\n'
          '还有报告 ${attachSegment(r'D:\doc\b.pdf')}';
      final out = stripImageAttachments(raw);
      expect(out.contains('a.bmp'), isFalse, reason: '图片附件不进原始消息');
      expect(out.contains('b.pdf'), isTrue, reason: '非图片附件要保留');
      expect(out.contains('看看这两张'), isTrue);
    });

    test('全是图片时不留下空胶囊和多余空行', () {
      final out = stripImageAttachments(
        '${attachSegment(r'D:\a.png')}\n\n\n${attachSegment(r'D:\b.jpg')}',
      );
      expect(out.contains('[Attached file]'), isFalse);
      expect(out, isEmpty);
    });

    test('没有附件时原样返回（不吞用户的话）', () {
      expect(stripImageAttachments('一句话都没有附件'), '一句话都没有附件');
    });
  });

  group('编排派发的口径', () {
    test('executeNow 标成编排派发，sendRawNow 不是', () {
      final controller = ConvergedPlanController();
      String? sent;
      controller.stage(
        _rawInput,
        const <String>[],
        onDispatch: (String prompt, List<String> _) => sent = prompt,
      );
      controller.executeNow();
      expect(controller.lastDispatchWasOrchestrated, isTrue);
      expect(controller.lastDispatchedOriginal, contains('打开预览工作区'));
      expect(sent, contains('请按微工单逐项执行'));

      final raw = ConvergedPlanController();
      raw.stage(
        '1. 甲\n2. 乙',
        const <String>[],
        onDispatch: (String prompt, List<String> _) => sent = prompt,
      );
      raw.sendRawNow();
      expect(raw.lastDispatchWasOrchestrated, isFalse);
      expect(raw.lastDispatchedOriginal, isEmpty);
      expect(sent, '1. 甲\n2. 乙');
    });
  });
}

/// 走普通（非微工单）路径的气泡宿主席。
class _PlainBubbleHost extends StatelessWidget {
  const _PlainBubbleHost();

  @override
  Widget build(BuildContext context) =>
      debugUserBubble(text: '帮我看下这个报错');
}
