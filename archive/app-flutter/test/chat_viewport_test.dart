// CMD-131：对话视口的两条硬约定。
//
//   · 打开 / 收起预览工作区**不许**改变对话的滚动位置（以前会强制滚到最上方）；
//   · 恢复长会话只画一个窗口，不再一次性搭完全部回合（切会话卡顿的根因）。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/chat_model.dart';
import 'package:lunac/search/chat_panel.dart';
import 'package:lunac/widgets/lunac_controls.dart';

void noop() {}

Future<void> pumpPanel(WidgetTester tester, {double width = 720}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: width,
          height: 900,
          child: ChatPanel(onClose: noop, autoStart: false),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

/// 「加载更早对话（还有 N 轮）」里那个 N。
int olderTurnsLeft(WidgetTester tester) {
  final label = tester
      .widget<LunacButton>(find.byKey(const ValueKey('load-older-turns')))
      .label;
  final match = RegExp(r'还有 (\d+) 轮').firstMatch(label);
  return int.parse(match!.group(1)!);
}

/// 对话流那条 ListView 的控制器（其它滚动区没有 controller）。
///
/// 预览打开后左侧预览区自己也有 `ScrollController`，所以必须按「首帧抓到的那一个
/// 实例」比对，不能每次重新 `firstWhere`（那样会拿到预览区的滚动条）。
ScrollController panelScroll(WidgetTester tester) {
  final lists = tester.widgetList<ListView>(find.byType(ListView));
  return lists.firstWhere((list) => list.controller != null).controller!;
}

Finder panelListOf(ScrollController controller) => find.byWidgetPredicate(
  (widget) => widget is ListView && widget.controller == controller,
);

/// 造一条 [turns] 轮的历史会话，每轮正文远远超过一屏。
void seedRestoredSession({required int turns}) {
  final messages = <ChatMessage>[];
  final steps = <Map<String, dynamic>>[];
  for (var i = 1; i <= turns; i++) {
    final question = '第 $i 个问题';
    final answer = '第 $i 个答案：${'这一段正文用来把对话流撑出滚动空间。' * 60}';
    messages.add(ChatMessage('user', question));
    messages.add(ChatMessage('assistant', answer));
    steps.add({'kind': 'user', 'text': question});
    steps.add({'kind': 'assistant', 'text': answer});
  }
  chatSession.restore(
    id: 'test-viewport',
    messages: messages,
    steps: steps,
  );
}

void main() {
  testWidgets('打开预览工作区不改变对话的滚动位置', (tester) async {
    chatSession.clear();
    seedRestoredSession(turns: 6);
    // 1280 宽：预览收起时是「1400px 阅读宽居中」，展开后变成 100% 宽 ——
    // 正好命中用户报的那条路径（以前这会让正文子树整棵重挂、偏移归零）。
    await pumpPanel(tester, width: 1280);

    final scroll = panelScroll(tester);
    expect(scroll.hasClients, isTrue);
    expect(
      scroll.position.maxScrollExtent,
      greaterThan(200),
      reason: '要有真实可滚动空间，这条用例才有意义',
    );

    // 直接把偏移量放到非零位置，模拟用户正在读历史（不依赖手势与布局细节）。
    final mid = scroll.position.maxScrollExtent / 2;
    scroll.position.jumpTo(mid);
    await tester.pump();
    final readingOffset = scroll.position.pixels;
    expect(readingOffset, greaterThan(0));

    await tester.tap(find.byKey(const ValueKey('chat-preview-toggle')));
    await tester.pumpAndSettle();

    expect(panelListOf(scroll), findsOneWidget, reason: '预览打开后对话流仍在');
    expect(
      scroll.position.pixels,
      readingOffset,
      reason: '预览开合只该改宽度：滚动偏移必须原地不动（以前被重置成 0）',
    );

    // 再收起一次：同样不许回顶。
    await tester.tap(find.byKey(const ValueKey('chat-preview-toggle')));
    await tester.pumpAndSettle();
    expect(scroll.position.pixels, readingOffset);
  });

  testWidgets('恢复长会话只画一个窗口，逐轮向上补', (tester) async {
    chatSession.clear();
    seedRestoredSession(turns: 10);
    await pumpPanel(tester);

    expect(chatSession.restored, isTrue, reason: '这条用例的前提是恢复态');

    // 窗口外的回合不挂载。ListView 懒建，只能断言「最末 3 轮之内」的事实：
    // 最新的第 10 轮一定在，第 1 轮连 Widget 都不该存在。
    expect(find.textContaining('第 10 个问题'), findsOneWidget);
    expect(
      find.textContaining('第 1 个问题'),
      findsNothing,
      reason: '10 轮全画才是以前的 O(全部回合)；窗口化后第 1 轮不该挂载',
    );

    // 滚到顶把「加载更早对话」按钮带进视口，再点它补 1 轮。
    final scroll = panelScroll(tester);
    scroll.position.jumpTo(0);
    await tester.pump();
    final button = find.byKey(const ValueKey('load-older-turns'));
    expect(button, findsOneWidget);
    expect(find.textContaining('还有 7 轮'), findsOneWidget);
    final before = olderTurnsLeft(tester);

    await tester.tap(button);
    await tester.pump();
    await tester.pump();
    // 补进来的一轮在视口上方，会把按钮推出构建范围 —— 回到顶部再读计数。
    // （滚到顶还会触发一次自动补历史，所以这里只断言「确实变少了」，不钉死具体值。）
    scroll.position.jumpTo(0);
    await tester.pump();
    expect(olderTurnsLeft(tester), lessThan(before), reason: '点一次至少补 1 轮');
  });
}
