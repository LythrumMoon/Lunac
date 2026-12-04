// 侧对话（CMD-046R）：`/btw` 参数解析 + `SideChatController` 的状态归属 +
// 面板渲染 / 只读承诺 / 引用到主对话。
//
// 全部只碰纯函数与显式注入的 `AgentSlotClient`（不 start 就不会走 FFI），
// 所以单测不需要 agent.exe 也不需要配置。
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/agent.dart';
import 'package:lunac/search/chat_panel.dart' show ChatPanel;
import 'package:lunac/search/side_chat.dart';
import 'package:lunac/theme.dart';

/// 记账用的假传输：不碰 FFI，把发出去的行按顺序存下来。
class _FakeTransport implements SideChatTransport {
  final StreamController<Map<String, dynamic>> _events =
      StreamController<Map<String, dynamic>>.broadcast();
  final List<String> sent = <String>[];
  bool _running = false;
  int pollStarts = 0;
  int pollStops = 0;
  bool disposed = false;
  String? startFailure;

  @override
  Stream<Map<String, dynamic>> get events => _events.stream;

  @override
  bool get running => _running;

  @override
  String? start() {
    if (startFailure != null) {
      return startFailure;
    }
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
  void startPolling() => pollStarts++;

  @override
  void stopPolling() => pollStops++;

  @override
  void dispose() {
    disposed = true;
    unawaited(_events.close());
  }

  /// 模拟 agent 吐事件。
  void emit(Map<String, dynamic> event) => _events.add(event);
}

Widget _host(Widget child, {double width = 400}) {
  return MaterialApp(
    theme: buildLunacTheme(),
    home: Scaffold(
      body: Center(
        child: SizedBox(width: width, height: 520, child: child),
      ),
    ),
  );
}

/// 面板 + 它的 controller，省掉每个用例重复三行。
({SideChatController controller, Widget drawer}) _drawer({
  VoidCallback? onClose,
  void Function(String text)? onQuoteToMain,
  ValueNotifier<String?>? pending,
  SideChatTransport? transport,
}) {
  final controller = SideChatController(
    transport: transport ?? _FakeTransport(),
  );
  return (
    controller: controller,
    drawer: SideChatDrawer(
      controller: controller,
      onClose: onClose ?? () {},
      onQuoteToMain: onQuoteToMain,
      pending: pending,
    ),
  );
}

void main() {
  group('/btw 参数', () {
    test('没有参数就是空问题（只开面板，不发请求）', () {
      expect(btwQuestion(const []), '');
      expect(btwQuestion(const ['', '  ']), '');
    });

    test('多词问题按空格拼回去，不丢词', () {
      expect(btwQuestion(const ['这个', '函数', '在干嘛']), '这个 函数 在干嘛');
      expect(btwQuestion(const ['  a  ']), 'a');
    });
  });

  group('sideChatQuote', () {
    test('逐行加引用前缀，空行也留在引用块里', () {
      expect(sideChatQuote('  第一行\n\n第二行  '), '侧对话引用：\n> 第一行\n>\n> 第二行');
      expect(sideChatQuote('   '), '');
    });

    test('超长正文截断，且不在代理对中间下刀', () {
      final long = 'a' * 3999 + '\u{1F600}';
      final quoted = sideChatQuote(long);
      expect(quoted.endsWith('…'), isTrue);
      // 孤立高位代理（U+D800..U+DBFF）出现在结尾就说明切坏了。
      final units = quoted.codeUnits;
      final beforeDots = units[units.length - 2];
      expect(beforeDots >= 0xD800 && beforeDots <= 0xDBFF, isFalse);
    });
  });

  group('SideChatController', () {
    test('默认开同步，关掉会清「已同步」标记', () {
      final controller = SideChatController(client: AgentSlotClient('side'));
      addTearDown(controller.dispose);
      expect(controller.syncMainContext, isTrue);
      expect(controller.contextSynced, isFalse);
      controller.setSyncMainContext(false);
      expect(controller.syncMainContext, isFalse);
      controller.setSyncMainContext(true);
      expect(controller.syncMainContext, isTrue);
    });

    test('清空：消息与错误都收掉，已同步标记重置', () {
      final controller = SideChatController(client: AgentSlotClient('side'));
      addTearDown(controller.dispose);
      controller.send('问一句');
      // 测试环境没有 FFI 库 ⇒ 起不来，错误条带可读原因，消息不进列表。
      expect(controller.messages, isEmpty);
      expect(controller.error, contains('侧对话未启动'));
      expect(controller.busy, isFalse);
      controller.clear();
      expect(controller.error, isNull);
      expect(controller.contextSynced, isFalse);
    });

    test('没有主线快照时不冒充「已同步」', () {
      final controller = SideChatController(client: AgentSlotClient('side'));
      addTearDown(controller.dispose);
      controller.syncContextNow();
      expect(controller.contextSynced, isFalse);
    });
  });

  group('SideChatDrawer', () {
    testWidgets('头部：侧对话 + 只读 + 同步 chip + 清空 + 关闭，320px 不溢出', (tester) async {
      final built = _drawer();
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(_host(built.drawer, width: 320));
      expect(tester.takeException(), isNull);
      expect(find.text('侧对话'), findsOneWidget);
      expect(find.text('只读'), findsOneWidget);
      expect(find.byKey(const ValueKey('side-chat-sync')), findsOneWidget);
      expect(find.text('同步主上下文'), findsOneWidget);
      expect(find.byKey(const ValueKey('side-chat-clear')), findsOneWidget);
      expect(find.byKey(const ValueKey('side-chat-close')), findsOneWidget);
      expect(find.byKey(const ValueKey('side-chat-send')), findsOneWidget);
      expect(find.byKey(const ValueKey('side-chat-stop')), findsNothing);
      expect(
        find.textContaining('不写文件、不跑命令'),
        findsWidgets,
        reason: '独立渲染时空态仍要说清只读承诺',
      );
    });

    testWidgets('输入区是凹陷输入块 + 图标发送键，不再有文字发送/只读提示', (tester) async {
      final built = _drawer();
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(_host(built.drawer));
      expect(find.text('发送'), findsNothing);
      expect(find.byIcon(Icons.arrow_upward), findsOneWidget);
      expect(find.textContaining('不写文件、不跑命令、不联网修改'), findsNothing);
      expect(tester.takeException(), isNull);
    });

    testWidgets('点关闭只回调 onClose，不动 controller 的消息', (tester) async {
      var closed = 0;
      final built = _drawer(onClose: () => closed++);
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(_host(built.drawer));
      await tester.tap(find.byKey(const ValueKey('side-chat-close')));
      await tester.pump();
      expect(closed, 1);
      expect(built.controller.messages, isEmpty);
    });

    testWidgets('收起再打开（同一个 controller）内容还在', (tester) async {
      final transport = _FakeTransport();
      final built = _drawer(transport: transport);
      addTearDown(built.controller.dispose);
      built.controller.send('第一条');
      await tester.pumpWidget(_host(built.drawer));
      await tester.pump();
      // 假传输能起来 ⇒ 消息真的进列表（这一条就是要验「重建后还在」）。
      expect(find.text('第一条'), findsOneWidget);

      // 收起 = 换掉整棵子树（等价于 `_sideOpen = false`）。
      await tester.pumpWidget(_host(const SizedBox.shrink()));
      await tester.pumpWidget(_host(built.drawer));
      await tester.pump();
      expect(
        find.text('第一条'),
        findsOneWidget,
        reason: '状态在 controller 里，抽屉重建不该把它清掉',
      );
      // 进程侧没被叫停：收起不是「结束这条侧对话」。
      expect(transport.disposed, isFalse);
    });

    testWidgets('pending 里的问题在首帧后发出去并清空 notifier', (tester) async {
      final pending = ValueNotifier<String?>('帮我看看这个');
      addTearDown(pending.dispose);
      final transport = _FakeTransport();
      final built = _drawer(pending: pending, transport: transport);
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(_host(built.drawer));
      expect(pending.value, isNull, reason: '消费一次后必须清空，避免重复发送');
      await tester.pump();
      expect(find.text('帮我看看这个'), findsOneWidget);
      expect(
        transport.sent.any((line) => jsonDecode(line)['type'] == 'user'),
        isTrue,
      );
    });

    testWidgets('「引用到主对话」只在回答收口后出现，点了把正文带回去', (tester) async {
      final quoted = <String>[];
      final transport = _FakeTransport();
      final built = _drawer(onQuoteToMain: quoted.add, transport: transport);
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(_host(built.drawer));
      // 空态没有任何引用按钮。
      expect(find.byKey(const ValueKey('side-chat-quote')), findsNothing);

      built.controller.send('解释一下');
      transport.emit({'type': 'result', 'result': '这是回答'});
      await tester.pump();
      final quote = find.byKey(const ValueKey('side-chat-quote'));
      expect(quote, findsOneWidget);
      await tester.tap(quote);
      await tester.pump();
      expect(quoted, ['这是回答']);
    });

    testWidgets('窄面板下正文不会溢出（长英文标识符要能换行）', (tester) async {
      final built = _drawer();
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(_host(built.drawer, width: 320));
      expect(tester.takeException(), isNull);
    });
  });

  group('内嵌预览标签（CMD-074）', () {
    Widget embedded(Widget drawer) =>
        _host(SideChatScope(child: drawer));

    testWidgets('去掉只读 / 同步 / 清空 / 关闭顶栏，只留消息区与图标发送键', (tester) async {
      final built = _drawer();
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(embedded(built.drawer));
      expect(tester.takeException(), isNull);
      expect(find.text('只读'), findsNothing);
      expect(find.byKey(const ValueKey('side-chat-sync')), findsNothing);
      expect(find.text('同步主上下文'), findsNothing);
      expect(find.byKey(const ValueKey('side-chat-clear')), findsNothing);
      expect(find.byKey(const ValueKey('side-chat-close')), findsNothing);
      expect(find.byKey(const ValueKey('side-chat-send')), findsOneWidget);
      expect(find.byIcon(Icons.arrow_upward), findsOneWidget);
      expect(find.textContaining('不写文件'), findsNothing);
      expect(find.text('发送'), findsNothing);
    });

    testWidgets('Enter 立即发送并清空输入框', (tester) async {
      final transport = _FakeTransport();
      final built = _drawer(transport: transport);
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(embedded(built.drawer));

      await tester.enterText(
        find.byKey(const ValueKey('side-chat-input')),
        '这个函数在干嘛',
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      expect(built.controller.messages.first.text, '这个函数在干嘛');
      expect(transport.sent.length, greaterThanOrEqualTo(1));
      expect(
        (tester.widget<TextField>(
          find.byKey(const ValueKey('side-chat-input')),
        )).controller!.text,
        isEmpty,
        reason: '发送成功要清空输入框',
      );
    });

    testWidgets('Shift+Enter 不发送（换行交给输入框）', (tester) async {
      final transport = _FakeTransport();
      final built = _drawer(transport: transport);
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(embedded(built.drawer));

      await tester.enterText(
        find.byKey(const ValueKey('side-chat-input')),
        '第一行',
      );
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await tester.pump();
      expect(built.controller.messages, isEmpty);
      expect(transport.sent, isEmpty);
      expect(
        (tester.widget<TextField>(
          find.byKey(const ValueKey('side-chat-input')),
        )).controller!.text,
        '第一行',
      );
    });

    testWidgets('忙时发送键变成停止图标，点了收口本轮', (tester) async {
      final transport = _FakeTransport();
      final built = _drawer(transport: transport);
      addTearDown(built.controller.dispose);
      await tester.pumpWidget(embedded(built.drawer));

      built.controller.send('慢慢答');
      await tester.pump();
      expect(built.controller.busy, isTrue);
      expect(find.byIcon(Icons.stop_rounded), findsOneWidget);
      expect(find.byIcon(Icons.arrow_upward), findsNothing);

      await tester.tap(find.byKey(const ValueKey('side-chat-send')));
      await tester.pump();
      expect(built.controller.busy, isFalse);
      expect(find.byIcon(Icons.arrow_upward), findsOneWidget);
    });
  });

  group('SideChatController（假传输：验发出去的报文）', () {
    SideChatController build(
      _FakeTransport transport, {
      SideChatContext Function()? snapshot,
    }) {
      final controller = SideChatController(
        transport: transport,
        mainContextSnapshot: snapshot,
      );
      addTearDown(controller.dispose);
      return controller;
    }

    test('第一句提问前先单向同步主上下文（带 compaction_summary）', () {
      final transport = _FakeTransport();
      final controller = build(
        transport,
        snapshot: () => const SideChatContext(
          messages: [
            {'role': 'user', 'content': '主线在补快照'},
            {'role': 'assistant', 'content': '已经补完了'},
          ],
          compactionSummary: '## Goal\n补快照',
        ),
      );
      controller.send('这个函数在干嘛');

      expect(transport.sent.length, 2, reason: '先 set_history，再 user');
      final history = jsonDecode(transport.sent.first) as Map<String, dynamic>;
      expect(history['type'], 'set_history');
      expect((history['messages'] as List).length, 2);
      expect(history['compaction_summary'], '## Goal\n补快照');
      final user = jsonDecode(transport.sent.last) as Map<String, dynamic>;
      expect(user['type'], 'user');
      expect(user['source'], 'side');
      expect(controller.contextSynced, isTrue);
      expect(controller.messages.length, 1, reason: '先是用户气泡');
      expect(controller.messages.first.text, '这个函数在干嘛');
      expect(controller.busy, isTrue);

      // 第二句不再重复同步（一次会话只复制一次）。
      controller.send('再问一句');
      expect(
        transport.sent.where((line) => line.contains('set_history')).length,
        1,
      );
    });

    test('关掉同步开关就不发 set_history', () {
      final transport = _FakeTransport();
      final controller = build(
        transport,
        snapshot: () => const SideChatContext(
          messages: [
            {'role': 'user', 'content': '主线'},
          ],
        ),
      );
      controller.setSyncMainContext(false);
      controller.send('随便问');
      expect(transport.sent.where((line) => line.contains('set_history')), isEmpty);
      expect(transport.sent.length, 1);
    });

    test('「同步主上下文」chip 可以单独触发一次复制，再点一次关掉', () {
      final transport = _FakeTransport();
      final controller = build(
        transport,
        snapshot: () => const SideChatContext(
          messages: [
            {'role': 'user', 'content': '主线'},
          ],
        ),
      );
      controller.syncContextNow();
      expect(transport.sent.length, 1);
      expect(controller.contextSynced, isTrue);

      // 开关语义：关掉之后提问不再带主线上下文。
      controller.setSyncMainContext(false);
      transport.sent.clear();
      controller.send('随便问');
      expect(transport.sent.where((line) => line.contains('set_history')), isEmpty);
    });

    test('清空：消息清掉、重置同步标记、给在跑的进程发空 history', () {
      final transport = _FakeTransport();
      final controller = build(transport);
      controller.send('问一句');
      expect(controller.messages, isNotEmpty);
      transport.sent.clear();

      controller.clear();
      expect(controller.messages, isEmpty);
      expect(controller.error, isNull);
      expect(controller.contextSynced, isFalse);
      expect(controller.busy, isFalse);
      final payload = jsonDecode(transport.sent.single) as Map<String, dynamic>;
      expect(payload['type'], 'set_history');
      expect(payload['messages'], isEmpty);
    });

    test('结果事件把回答收口成一条完整消息（可引用）', () async {
      final transport = _FakeTransport();
      final controller = build(transport);
      controller.send('解释一下');
      transport.emit({
        'type': 'result',
        'result': '这是一段 **Markdown** 回答',
      });
      // 事件经 `StreamController.broadcast` 异步派发：让出一个微任务再断言。
      await Future<void>.delayed(Duration.zero);
      expect(controller.busy, isFalse);
      final answer = controller.messages.last;
      expect(answer.mine, isFalse);
      expect(answer.complete, isTrue);
      expect(answer.text, contains('Markdown'));
    });

    test('起不来只给可读原因，不发假气泡', () {
      final transport = _FakeTransport()..startFailure = 'rust bridge not loaded';
      final controller = build(transport);
      controller.send('有人吗');
      expect(controller.messages, isEmpty);
      expect(controller.error, '侧对话未启动：rust bridge not loaded');
      expect(transport.sent, isEmpty);
    });

    test('停止：发 pause 并把这一轮收口', () {
      final transport = _FakeTransport();
      final controller = build(transport);
      controller.send('跑久一点');
      transport.sent.clear();
      controller.stop();
      expect(controller.busy, isFalse);
      expect(jsonDecode(transport.sent.single)['type'], 'pause');
      expect(controller.messages.last.text, '（已停止）');
    });

    test('dispose 只收本客户端，不冒充「停进程」', () {
      final transport = _FakeTransport();
      final controller = SideChatController(transport: transport);
      controller.dispose();
      expect(transport.disposed, isTrue);
      expect(transport.pollStops, greaterThan(0));
    });
  });

  group('侧对话分栏阈值（CMD-046R ③）', () {
    test('960 是切两栏的门槛：720 的 Sandbox 停靠档退化成浮层', () {
      expect(ChatPanel.kSideSplitMinWidth, 960);
      expect(ChatPanel.sideSplitsAt(960), isTrue);
      expect(ChatPanel.sideSplitsAt(959.9), isFalse);
      expect(ChatPanel.sideSplitsAt(720), isFalse);
      expect(ChatPanel.sideSplitsAt(1280), isTrue);
    });

    test('并排宽度 = 34%，夹在 320..400', () {
      expect(ChatPanel.sideSplitWidthFor(960), closeTo(326.4, 0.01));
      expect(ChatPanel.sideSplitWidthFor(800), 320);
      expect(ChatPanel.sideSplitWidthFor(1280), 400);
      expect(ChatPanel.sideSplitWidthFor(1920), 400);
    });
  });
}
