// 后台 ComputerUse 实时画布（CMD-042）：解析契约 + 状态徽标 + 控制派发 + 接管坐标。
//
// 全部用注入的 `loadFrame` / `sendControl` / `readFrameBytes`：不碰 FFI、不读磁盘。
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/computer_use.dart';
import 'package:lunac/search/sandbox_panel.dart';
import 'package:lunac/theme.dart';

/// 一份「正常运行、会点 400x300 视口」的载荷（宿主 `lunac_cu_frame` 的形状）。
Map<String, Object?> payload({
  bool paused = false,
  bool takeover = false,
  String status = 'running',
  int updatedAtMs = 1000,
  Object? cursorX = 200,
  Object? cursorY = 150,
}) => {
  'ok': true,
  'sessionId': 'cu-1',
  'status': status,
  'url': 'https://example.com/form',
  'title': '示例页面',
  'lastAction': 'click',
  'framePath': 'C:/temp/lunac-cu/cu-1/frame.jpg',
  'updatedAtMs': updatedAtMs,
  'paused': paused,
  'takeover': takeover,
  'cursorX': cursorX,
  'cursorY': cursorY,
  'viewport': {'width': 400, 'height': 300},
};

ComputerUseSession sessionOf(Map<String, Object?> raw) =>
    ComputerUseSession.fromJson(raw)!;

void main() {
  test('payload parses into viewport, cursor, status and history', () {
    final session = ComputerUseSession.fromJson({
      ...payload(),
      'frameSeq': 7,
      'history': [
        'open',
        {'action': 'click'},
        {'text': ''},
        42,
      ],
    });
    expect(session, isNotNull);
    final s = session!;
    expect(s.sessionId, 'cu-1');
    expect(s.width, 400);
    expect(s.height, 300);
    expect(s.frameSeq, 7);
    expect(s.cursorX, 200);
    expect(s.cursorY, 150);
    expect(s.hasCursor, isTrue);
    expect(s.statusLabel, '运行中');
    // 字符串与对象两种历史形态都收；空文案 / 非文本项丢掉。
    expect(s.history, ['open', 'click']);
    // `BoxFit.contain` 缩放后的光标位置（渲染宽 200 = 视口宽的一半）。
    expect(s.scaledCursorX(200), 100);
    expect(s.scaledCursorY(150), 75);
  });

  test('malformed payloads degrade to null instead of throwing', () {
    expect(ComputerUseSession.fromJson(null), isNull);
    expect(ComputerUseSession.fromJson('nope'), isNull);
    expect(ComputerUseSession.fromJson(const {'url': 'x'}), isNull);
    // 没有视口 / 没有光标：不算错，只是没有可画的东西。
    final bare = ComputerUseSession.fromJson(const {'sessionId': 'cu-2'})!;
    expect(bare.width, 0);
    expect(bare.hasCursor, isFalse);
    expect(bare.framePath, isNull);
    expect(bare.statusLabel, '运行中');
  });

  test('status label prefers takeover over pause and reports closed', () {
    expect(sessionOf(payload(paused: true)).statusLabel, '已暂停');
    expect(sessionOf(payload(takeover: true)).statusLabel, '人工接管中');
    expect(
      sessionOf(payload(paused: true, takeover: true)).statusLabel,
      '人工接管中',
    );
    final closed = sessionOf(payload(status: 'closed'));
    expect(closed.statusLabel, '已关闭');
    expect(closed.isLive, isFalse);
  });

  testWidgets('canvas renders the status pill, url and last action', (
    tester,
  ) async {
    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: Scaffold(
          body: ComputerUseCanvas(
            sessionId: 'cu-1',
            pollInterval: const Duration(minutes: 5),
            loadFrame: (_) => sessionOf(payload(paused: true)),
            sendControl: (_, _) => true,
            readFrameBytes: (_) async => null,
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.text('已暂停'), findsOneWidget);
    expect(find.text('示例页面'), findsOneWidget);
    expect(find.text('click'), findsOneWidget);
    // 暂停态下那个按钮就是「继续代理」。
    expect(find.text('继续代理'), findsOneWidget);
    expect(find.text('人工接管'), findsOneWidget);
    expect(find.text('销毁沙箱'), findsOneWidget);
    // 没接管 ⇒ 没有输入行。
    expect(find.text('发送输入'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  testWidgets('pause / takeover / close dispatch their control actions', (
    tester,
  ) async {
    final sent = <Map<String, Object?>>[];
    var closed = false;
    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: Scaffold(
          body: ComputerUseCanvas(
            sessionId: 'cu-1',
            pollInterval: const Duration(minutes: 5),
            loadFrame: (_) => sessionOf(payload()),
            sendControl: (id, body) {
              sent.add({'session': id, ...body});
              return true;
            },
            readFrameBytes: (_) async => null,
            onClosed: () => closed = true,
          ),
        ),
      ),
    );
    await tester.pump();

    await tester.tap(find.text('暂停代理'));
    await tester.pump();
    // 本地立刻翻面（不等下一拍 350ms 轮询）。
    expect(find.text('继续代理'), findsOneWidget);

    await tester.tap(find.text('人工接管'));
    await tester.pump();
    expect(find.text('交回代理'), findsOneWidget);

    await tester.tap(find.text('交回代理'));
    await tester.pump();

    await tester.tap(find.text('销毁沙箱'));
    await tester.pump();

    expect(sent.map((e) => e['action']).toList(), [
      'pause',
      'takeover',
      'release',
      'close',
    ]);
    expect(sent.every((e) => e['session'] == 'cu-1'), isTrue);
    expect(closed, isTrue, reason: '销毁沙箱要回调 onClosed 让预览窗关标签');
    // 「销毁沙箱」后按钮禁用（status == closed ⇒ isLive 为假）。
    expect(find.text('销毁沙箱'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  testWidgets('tap maps widget coordinates onto the viewport only in takeover', (
    tester,
  ) async {
    final sent = <Map<String, Object?>>[];
    ComputerUseCanvas build({required bool takeover}) => ComputerUseCanvas(
      // 两个阶段用不同的 key：接管开关是**会话状态**，真实场景靠 350ms 轮询带回来，
      // 这里用新 State 直接构造「已知关闭接管」的画面。
      key: ValueKey(takeover ? 'cu-on' : 'cu-off'),
      sessionId: 'cu-1',
      pollInterval: const Duration(minutes: 5),
      loadFrame: (_) => sessionOf(payload(takeover: takeover)),
      sendControl: (id, body) {
        sent.add(Map<String, Object?>.from(body));
        return true;
      },
      readFrameBytes: (_) async => null,
    );

    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: Scaffold(body: build(takeover: true)),
      ),
    );
    await tester.pump();

    // 画面中央点一下 ⇒ 视口正中（`BoxFit.contain` 的留白对称，中心恒等于中心）。
    final area = find.byKey(const ValueKey('cu-frame'));
    await tester.tapAt(tester.getCenter(area));
    await tester.pump();

    expect(sent, hasLength(1));
    expect(sent.single['action'], 'click');
    expect(sent.single['button'], 'left');
    expect((sent.single['x'] as int) - 200, inInclusiveRange(-2, 2));
    expect((sent.single['y'] as int) - 150, inInclusiveRange(-2, 2));

    // 接管关掉之后：点同一个位置**一个事件都不发**。
    sent.clear();
    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: Scaffold(body: build(takeover: false)),
      ),
    );
    await tester.pump();
    final idle = find.byKey(const ValueKey('cu-frame'));
    await tester.tapAt(tester.getCenter(idle));
    await tester.pump();
    expect(sent, isEmpty, reason: '没接管时点画面绝不能把事件发给无头浏览器');

    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  testWidgets('takeover off-screen point is rejected by the mapping', (
    tester,
  ) async {
    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: Scaffold(
          body: ComputerUseCanvas(
            sessionId: 'cu-1',
            pollInterval: const Duration(minutes: 5),
            loadFrame: (_) => sessionOf(payload(takeover: true)),
            sendControl: (_, _) => true,
            readFrameBytes: (_) async => null,
          ),
        ),
      ),
    );
    await tester.pump();

    final state = tester.state<ComputerUseCanvasState>(
      find.byType(ComputerUseCanvas),
    );
    // 400x300 的视口画进 400x300 的方框：坐标是 1:1。
    expect(state.viewportPoint(const Offset(100, 60), const Size(400, 300)),
        (x: 100, y: 60));
    // 落在黑边上（左侧留白）⇒ null，不发事件。
    expect(state.viewportPoint(const Offset(-40, 60), const Size(400, 300)),
        isNull);
    expect(state.viewportPoint(const Offset(500, 60), const Size(400, 300)),
        isNull);

    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  testWidgets('takeover input row forwards text and keys', (tester) async {
    final sent = <Map<String, Object?>>[];
    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: Scaffold(
          body: ComputerUseCanvas(
            sessionId: 'cu-1',
            pollInterval: const Duration(minutes: 5),
            loadFrame: (_) => sessionOf(payload(takeover: true)),
            sendControl: (id, body) {
              sent.add(Map<String, Object?>.from(body));
              return true;
            },
            readFrameBytes: (_) async => null,
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.text('发送输入'), findsOneWidget);
    await tester.enterText(
      find.byKey(const ValueKey('cu-takeover-input')),
      'hello',
    );
    await tester.tap(find.text('发送输入'));
    await tester.pump();
    expect(sent.last['action'], 'type');
    expect(sent.last['text'], 'hello');

    await tester.tap(find.text('回车'));
    await tester.pump();
    expect(sent.last['action'], 'key');
    expect(sent.last['key'], 'Enter');

    await tester.tap(find.text('退格'));
    await tester.pump();
    expect(sent.last['action'], 'key');
    expect(sent.last['key'], 'Backspace');

    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  testWidgets('wheel over the canvas becomes a scroll payload', (
    tester,
  ) async {
    final sent = <Map<String, Object?>>[];
    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: Scaffold(
          body: ComputerUseCanvas(
            sessionId: 'cu-1',
            pollInterval: const Duration(minutes: 5),
            loadFrame: (_) => sessionOf(payload(takeover: true)),
            sendControl: (id, body) {
              sent.add(Map<String, Object?>.from(body));
              return true;
            },
            readFrameBytes: (_) async => null,
          ),
        ),
      ),
    );
    await tester.pump();

    final area = find.byKey(const ValueKey('cu-surface'));
    final center = tester.getCenter(area);
    final pointer = TestPointer(1, PointerDeviceKind.mouse);
    await tester.sendEventToBinding(pointer.hover(center));
    await tester.sendEventToBinding(
      pointer.scroll(const Offset(0, 120)),
    );
    await tester.pump();

    expect(sent, hasLength(1));
    expect(sent.single['action'], 'scroll');
    expect(sent.single['delta_y'], 120);

    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });
}
