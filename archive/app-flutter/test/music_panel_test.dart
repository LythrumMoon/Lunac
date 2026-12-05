// 音乐面板（用户 2026-11-22 / 2026-11-24 的两批口径）：
//   · 底部播放条：左 240px 组合按钮（歌名溢出时来回滚动）/ 右侧六个控制键 + 队列 + 进度条；
//   · 播放队列浮层下沿严格贴住播放条顶边（不再是半空中的 MenuAnchor）；
//   · 表头只留「音乐」+「调音」/「Spotify」；
//   · 曲目表单击高亮、双击播放；
//   · 右键菜单「添加到播放队列」与文件管理操作之间有分隔线；
//   · 自定义队列勾选态支持 Ctrl+A 全选、Shift 连选；
//   · 切歌（上一首 / 下一首 / 自动续播）把选中高亮与曲目表一起带到当前曲目（CMD-056）。
import 'dart:async';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/music.dart';
import 'package:lunac/search/music_panel.dart';

class _FakeEngine implements MusicAudioEngine {
  final _position = StreamController<Duration>.broadcast();
  final _duration = StreamController<Duration?>.broadcast();
  final _playing = StreamController<bool>.broadcast();
  final _completed = StreamController<void>.broadcast();

  String? opened;
  bool playing = false;
  final List<Duration> seeks = [];

  @override
  Stream<Duration> get positionStream => _position.stream;
  @override
  Stream<Duration?> get durationStream => _duration.stream;
  @override
  Stream<bool> get playingStream => _playing.stream;
  @override
  Stream<void> get completedStream => _completed.stream;

  @override
  Future<Duration?> open(String path) async {
    opened = path;
    return const Duration(minutes: 3);
  }

  @override
  Future<void> play() async {
    playing = true;
    _playing.add(true);
  }

  @override
  Future<void> pause() async {
    playing = false;
    _playing.add(false);
  }

  @override
  Future<void> stop() async {
    playing = false;
    _playing.add(false);
  }

  @override
  Future<void> seek(Duration position) async => seeks.add(position);

  @override
  Future<void> setVolume(double volume) async {}

  /// 测试专用：模拟引擎的 250ms 位置心跳。
  void publishPosition(Duration position) => _position.add(position);

  /// 测试专用：模拟「这一首放完了」。
  void complete() => _completed.add(null);

  @override
  Future<void> dispose() async {
    await _position.close();
    await _duration.close();
    await _playing.close();
    await _completed.close();
  }
}

MusicTrack _track(int index) => MusicTrack(
  path: r'D:\Music\track-'
      '${index.toString().padLeft(2, '0')}.mp3',
  title: '歌$index',
  artist: '歌手$index',
  album: '专辑$index',
  durationMs: 180000,
  cover: '',
);

/// 单击曲目行（选中但不播放，0ms 高亮）。
Future<void> _clickTrack(WidgetTester tester, String title) async {
  await tester.tap(find.text(title).first);
  await tester.pump();
}

/// 双击曲目行（开始播放）。行上不再挂 `onDoubleTap`：面板自己按 350ms 内的
/// 第二击判双击，所以这里只要两次点击落在 350ms 内即可。
Future<void> _doubleClickTrack(WidgetTester tester, String title) async {
  await tester.tap(find.text(title).first);
  await tester.pump();
  await tester.tap(find.text(title).first);
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 20));
}

Future<void> _pumpMusic(
  WidgetTester tester, {
  int count = 20,
  List<MusicTrack>? tracks,
  _FakeEngine? engine,
  Future<void> Function(bool mini)? onMiniMode,
  VoidCallback? onClose,
  Size size = const Size(1280, 720),
  Map<String, dynamic>? Function()? loadPlaybackState,
  void Function(Map<String, dynamic> state)? savePlaybackState,
}) async {
  final list = tracks ?? [for (var i = 1; i <= count; i++) _track(i)];
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: size.width,
          height: size.height,
          child: MusicPanel(
            onClose: onClose ?? () {},
            createEngine: () => engine ?? _FakeEngine(),
            loadLibrary: () async =>
                MusicLibrary(tracks: list, roots: const []),
            loadQueues: () => const [],
            saveQueues: (_) => null,
            onMiniMode: onMiniMode,
            loadPlaybackState: loadPlaybackState,
            savePlaybackState: savePlaybackState,
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

void main() {
  testWidgets('表头只留「音乐」+「调音」/「Spotify」', (tester) async {
    await _pumpMusic(tester);

    final header = find.byKey(const ValueKey('music-header'));
    expect(header, findsOneWidget);
    expect(find.descendant(of: header, matching: find.text('音乐')), findsOneWidget);
    expect(find.descendant(of: header, matching: find.text('调音')), findsOneWidget);
    expect(
      find.descendant(of: header, matching: find.text('Spotify')),
      findsOneWidget,
    );
    // 已移除的副标题与曲目数都不在表头里。
    expect(
      find.descendant(
        of: header,
        matching: find.text('本地媒体库 · 在线歌词（LRCLIB / 网易云）'),
      ),
      findsNothing,
    );
    expect(find.descendant(of: header, matching: find.textContaining('首')), findsNothing);
  });

  testWidgets('曲目表：单击只高亮不播放，双击才播放', (tester) async {
    final engine = _FakeEngine();
    await _pumpMusic(tester, engine: engine);

    // 单击：高亮（行底色变了）但没有打开任何文件。
    await _clickTrack(tester, '歌3');
    expect(engine.opened, isNull, reason: '单击不应开始播放');
    expect(find.byTooltip('点击打开播放界面'), findsNothing, reason: '没播放就没有播放条');

    // 双击：真的开始播放。
    await _doubleClickTrack(tester, '歌3');
    expect(engine.opened, endsWith('track-03.mp3'));
    expect(find.byTooltip('点击打开播放界面'), findsOneWidget);
  });

  // CMD-027 P1-4：引擎每 250ms 报一次位置，以前每次 `setState` 都重建整块
  // 4,700 行面板（曲库表 / 队列 / 左栏全排一遍）。现在只有进度条与歌词行挂在
  // 通知器上。判据：位置推进时，曲目表的行 widget 实例**不再重建**。
  testWidgets('位置推进只重建进度条，不重建整块面板（P1-4）', (tester) async {
    final engine = _FakeEngine();
    await _pumpMusic(tester, engine: engine);

    // 先开始播放，让播放条 + 进度条都出现。
    await _doubleClickTrack(tester, '歌3');
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('music-seek-slider')), findsOneWidget);

    // 取一行曲目（歌 5）的 Element 身份：整块重建会换掉实例。
    final rowFinder = find.text('歌5').first;
    final rowElement = tester.element(rowFinder);

    // 推一段位置（模拟引擎的 250ms 心跳）。
    // 流是异步投递的：先让事件落到监听器，再推一帧看界面。
    engine.publishPosition(const Duration(seconds: 12));
    await tester.pump();
    await tester.pump();

    // 进度条的时间标签跟上了。
    expect(find.text('0:12'), findsWidgets);
    // 而曲目行还是同一个 Element（没被整块重建）。
    expect(tester.element(rowFinder), same(rowElement));

    // 播放条上的总时长仍然是 3:00（duration 没被位置推进冲掉）。
    expect(find.text('3:00'), findsWidgets);
  });

  testWidgets('单击高亮 0ms 生效（不再等双击判定），第二击落在 350ms 内才播放', (
    tester,
  ) async {
    final engine = _FakeEngine();
    await _pumpMusic(tester, engine: engine);

    Color? rowColor(String title) {
      final box = tester.widget<Container>(
        find.ancestor(
          of: find.text(title).first,
          matching: find.byWidgetPredicate(
            (widget) => widget is Container && widget.decoration is BoxDecoration,
          ),
        ).first,
      );
      return (box.decoration! as BoxDecoration).color;
    }

    final before = rowColor('歌2');
    await tester.tap(find.text('歌2').first);
    // 只推一帧：选中的底色必须已经出现（旧实现要等 300ms 双击判负才亮）。
    await tester.pump();
    final after = rowColor('歌2');
    expect(after, isNotNull);
    expect(after, isNot(before), reason: '单击当帧就要高亮');
    expect(engine.opened, isNull, reason: '单击不播');

    // 350ms 之外的第二次点击只算又一次单击。判定用的是真实时钟
    // （`DateTime.now()`），所以这里必须走 `runAsync` 烧掉真实时间，
    // `tester.pump(duration)` 只推进测试时钟，对它无效。
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 400)),
    );
    await tester.tap(find.text('歌2').first);
    await tester.pump();
    expect(engine.opened, isNull, reason: '超出 350ms 不算双击');

    // 350ms 之内的第二次点击 = 双击 = 播放。
    await tester.tap(find.text('歌2').first);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));
    expect(engine.opened, endsWith('track-02.mp3'), reason: '双击要播这首');
  });

  testWidgets('播放队列浮层（1 首）下沿严格贴住播放条顶边', (tester) async {
    await _pumpMusic(tester, count: 1);
    await _doubleClickTrack(tester, '歌1');

    await tester.tap(find.byTooltip('播放队列'));
    await tester.pump();

    final popup = find.byKey(const ValueKey('music-play-queue-popup'));
    final bar = find.byKey(const ValueKey('music-now-bar'));
    expect(popup, findsOneWidget);
    expect(bar, findsOneWidget);

    // 浮层下沿 == 播放条顶边，误差 0（同一个 Stack 的 bottom: 0）。
    expect(
      tester.getBottomLeft(popup).dy,
      moreOrLessEquals(tester.getTopLeft(bar).dy, epsilon: 0.5),
      reason: '队列浮层必须贴住播放条，不能飘在半空',
    );
    // 浮层贴着右边。
    expect(
      tester.getTopRight(popup).dx,
      moreOrLessEquals(tester.getTopRight(bar).dx - 10, epsilon: 0.5),
    );

    // 点外部（曲目表中部，落在遮罩上）关掉浮层。
    await tester.tapAt(const Offset(620, 300));
    await tester.pump();
    expect(find.byKey(const ValueKey('music-play-queue-popup')), findsNothing);
  });

  testWidgets('播放队列浮层（20 首）仍然贴住播放条顶边', (tester) async {
    await _pumpMusic(tester);
    await _doubleClickTrack(tester, '歌1');

    await tester.tap(find.byTooltip('播放队列'));
    await tester.pump();

    final popup = find.byKey(const ValueKey('music-play-queue-popup'));
    final bar = find.byKey(const ValueKey('music-now-bar'));
    expect(
      tester.getBottomLeft(popup).dy,
      moreOrLessEquals(tester.getTopLeft(bar).dy, epsilon: 0.5),
    );
    // 高度有上限，不会把播放条顶出去。
    expect(tester.getSize(popup).height, lessThanOrEqualTo(260));
  });

  testWidgets('底部播放条：左侧按钮 240px，控制键在它右侧', (tester) async {
    await _pumpMusic(tester);
    await _doubleClickTrack(tester, '歌1');

    final left = find.byTooltip('点击打开播放界面');
    expect(left, findsOneWidget);
    // 设计宽度 240（窗口 1280 时不会被压缩）。
    expect(tester.getSize(left).width, closeTo(240, 1));

    // 原「打开播放界面」大按钮已换成小窗播放键，且在右侧控制区。
    final mini = find.byTooltip('小窗播放');
    expect(mini, findsOneWidget);
    expect(
      tester.getCenter(mini).dx,
      greaterThan(tester.getCenter(left).dx),
      reason: '控制键应在 240px 之后',
    );

    await tester.tap(left);
    await tester.pump();
    expect(find.text('正在播放'), findsOneWidget);
  });

  testWidgets('底部播放条：控制键在整条里数学居中，进度条仍从 240px 右缘起算', (
    tester,
  ) async {
    for (final size in const [Size(820, 600), Size(1000, 600)]) {
      await _pumpMusic(tester, size: size);
      await _doubleClickTrack(tester, '歌1');

      final bar = find.byKey(const ValueKey('music-now-bar'));
      final group = find.byKey(const ValueKey('music-now-controls-group'));
      expect(bar, findsOneWidget);
      expect(group, findsOneWidget);

      final barCenter = tester.getCenter(bar).dx;
      final groupCenter = tester.getCenter(group).dx;
      expect(
        (groupCenter - barCenter).abs(),
        lessThanOrEqualTo(2.0),
        reason: '$size：控制键组（含播放队列）应严格居中于整条播放条',
      );

      // 进度条那一行仍从左侧 240px 按钮的右缘之后开始（未被居中改动影响）。
      final left = find.byTooltip('点击打开播放界面');
      final slider = find.byKey(const ValueKey('music-seek-slider'));
      expect(
        tester.getTopLeft(slider).dx,
        greaterThan(tester.getTopRight(left).dx),
        reason: '$size：进度条不得压到左侧 240px 按钮上',
      );
      expect(tester.takeException(), isNull, reason: '$size：不应有溢出');
    }
  });

  testWidgets('长歌名溢出 240px 时来回滚动，且能收敛（不挂 pumpAndSettle）', (tester) async {
    final long = MusicTrack(
      path: r'D:\Music\long.mp3',
      title: '这是一首名字长到 240 像素肯定放不下的歌',
      artist: '一个名字同样很长的歌手组合',
      album: '专辑',
      durationMs: 180000,
      cover: '',
    );
    await _pumpMusic(tester, tracks: [long]);
    await _doubleClickTrack(tester, long.title);

    // 播放条里的那份歌名（曲目表里还有一份，要收敛到播放条内）。
    final title = find.descendant(
      of: find.byKey(const ValueKey('music-now-bar')),
      matching: find.text(long.title),
    );
    expect(title, findsOneWidget);
    // Text 是单行不换行；溢出由 _MarqueeText 用 Transform 平移处理。
    expect(tester.widget<Text>(title).softWrap, isFalse);
    expect(tester.widget<Text>(title).overflow, isNull, reason: '不用省略号截断');

    double dx() => tester.getTopLeft(title).dx;
    final start = dx();
    await tester.pump(const Duration(milliseconds: 2500));
    final moved = dx();
    expect(moved, lessThan(start), reason: '应当往左滚出被遮住的部分');

    // 一轮来回跑完会停在原位、不再排帧：pumpAndSettle 必须能收敛。
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    expect(dx(), moreOrLessEquals(start, epsilon: 0.5));
    expect(tester.takeException(), isNull);
  });

  testWidgets('右键菜单「添加到播放队列」与文件操作之间有分隔线', (tester) async {
    await _pumpMusic(tester);
    await tester.tap(find.text('歌1'), buttons: kSecondaryMouseButton);
    await tester.pumpAndSettle();

    expect(find.text('添加到播放队列'), findsOneWidget);
    expect(find.byType(PopupMenuDivider), findsOneWidget);
    expect(find.text('在资源管理器中显示'), findsOneWidget);
    expect(find.text('删除本地文件…'), findsOneWidget);

    final queueY = tester.getTopLeft(find.text('添加到播放队列')).dy;
    final revealY = tester.getTopLeft(find.text('在资源管理器中显示')).dy;
    expect(revealY, greaterThan(queueY), reason: '队列操作在上，文件操作在下');
  });

  testWidgets('自定义队列勾选态：Ctrl+A 全选', (tester) async {
    await _pumpMusic(tester);
    await tester.tap(find.byTooltip('自定义队列'));
    await tester.pump();

    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyA);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pump();

    expect(find.text('添加到队列 (20)'), findsOneWidget);
  });

  testWidgets('自定义队列勾选态：Shift+左键连选一段', (tester) async {
    await _pumpMusic(tester);
    await tester.tap(find.byTooltip('自定义队列'));
    await tester.pump();

    await tester.tap(find.text('歌1'));
    await tester.pump();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.tap(find.text('歌4'));
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pump();

    expect(find.text('添加到队列 (4)'), findsOneWidget);
  });

  testWidgets('小窗播放把面板切成小窗布局，并通知原生缩窗口', (tester) async {
    final calls = <bool>[];
    await _pumpMusic(tester, onMiniMode: (mini) async => calls.add(mini));
    await _doubleClickTrack(tester, '歌1');

    await tester.tap(find.byTooltip('小窗播放'));
    await tester.pump();

    expect(calls, [true], reason: '要通知原生把窗口缩成小窗');
    // 小窗布局：只剩播放控制 + 恢复按钮，歌单/侧栏不在了。
    expect(find.byTooltip('恢复完整窗口'), findsOneWidget);
    expect(find.text('歌2'), findsNothing);
    expect(find.byTooltip('自定义队列'), findsNothing);

    await tester.tap(find.byTooltip('恢复完整窗口'));
    await tester.pump();
    expect(calls, [true, false]);
    expect(find.text('歌2'), findsOneWidget);
  });

  testWidgets('小窗模式下 Esc 先回完整窗口而不是关插件', (tester) async {
    var closed = 0;
    await _pumpMusic(
      tester,
      onMiniMode: (_) async {},
      onClose: () => closed++,
    );
    await _doubleClickTrack(tester, '歌1');
    await tester.tap(find.byTooltip('小窗播放'));
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(find.byTooltip('恢复完整窗口'), findsNothing);
    expect(find.text('歌2'), findsOneWidget);
    expect(closed, 0);
  });

  testWidgets('进度条可拖动且不触发命中测试崩溃', (tester) async {
    final engine = _FakeEngine();
    await _pumpMusic(tester, engine: engine);
    await _doubleClickTrack(tester, '歌1');

    final seek = find.byKey(const ValueKey('music-seek-slider'));
    expect(seek, findsOneWidget);
    await tester.drag(seek, const Offset(120, 0));
    await tester.pump();

    expect(engine.seeks, isNotEmpty, reason: '拖动进度条要落到引擎');
    expect(tester.takeException(), isNull);
  });

  // CMD-056（v1 M2-21 ③ 回归）：切歌要把选中高亮 + 曲目表一起带到新歌。
  //
  // 以前 `_playTrack` 只更新 `_currentPath`，`_selectedTrackPath` 停在用户上一次
  // 单击的行上，歌单也一动不动 —— 手动下一首、自动续播都看不到「现在在放哪首」。
  testWidgets('点下一首：高亮跟着走，曲目表滚到新歌', (tester) async {
    final engine = _FakeEngine();
    await _pumpMusic(tester, engine: engine);
    await _doubleClickTrack(tester, '歌1');
    await tester.pumpAndSettle();

    final list = find.byKey(const ValueKey('music-track-list'));
    final scrollable = tester.state<ScrollableState>(
      find.descendant(of: list, matching: find.byType(Scrollable)),
    );
    expect(scrollable.position.pixels, 0, reason: '第一首在顶部，初始不滚');

    // 连点 10 次下一首：列表必须跟着走到第 11 首（前 5 首早就不在视野里了）。
    for (var i = 0; i < 10; i++) {
      await tester.tap(find.byTooltip('下一首'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 260));
    }
    await tester.pumpAndSettle();

    expect(engine.opened, endsWith('track-11.mp3'), reason: '确实切到了第 11 首');
    expect(
      scrollable.position.pixels,
      greaterThan(0),
      reason: '歌单要滚到当前曲目（不再原地不动）',
    );
    // 第 11 首的行要真的可见（滚到位，而不是只动了一点点）。
    expect(
      find.text('歌11'),
      findsWidgets,
      reason: '当前曲目要在可视区里',
    );
    // 高亮（accent 16%）落在歌 11 那一行上。
    final row = tester.widget<Container>(
      find.byKey(const ValueKey('music-track-row-D:\\Music\\track-11.mp3')),
    );
    final decoration = row.decoration! as BoxDecoration;
    expect(decoration.color, isNotNull, reason: '当前曲目的选中底色要在');
  });

  testWidgets('自动续播也把高亮与歌单带到新歌', (tester) async {
    final engine = _FakeEngine();
    await _pumpMusic(tester, engine: engine);
    await _doubleClickTrack(tester, '歌1');
    await tester.pumpAndSettle();

    final list = find.byKey(const ValueKey('music-track-list'));
    final scrollable = tester.state<ScrollableState>(
      find.descendant(of: list, matching: find.byType(Scrollable)),
    );

    // 自动续播 8 次（`completedStream` → `_onCompleted` → `_advance(auto: true)`）。
    for (var i = 0; i < 8; i++) {
      engine.complete();
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 260));
    }
    await tester.pumpAndSettle();

    expect(engine.opened, endsWith('track-09.mp3'));
    expect(
      scrollable.position.pixels,
      greaterThan(0),
      reason: '自动续播同样要把歌单滚到当前曲目',
    );
  });

  // ── CMD-058：播放状态持久化 ──────────────────────────────────────

  testWidgets('播放状态：模式 / 音量 / 上次那首 + 位置 / 调音页开关都落盘并在重开时还原', (
    tester,
  ) async {
    final saved = <Map<String, dynamic>>[];
    final engine = _FakeEngine();

    // 一轮：播歌 ⇒ 改模式 ⇒ 拖音量 ⇒ 进调音页。
    await _pumpMusic(
      tester,
      engine: engine,
      loadPlaybackState: () => null,
      savePlaybackState: saved.add,
    );

    await _doubleClickTrack(tester, '歌3');
    await tester.pumpAndSettle();
    // 播歌那一刻就把「哪一首 / 位置 0」存下去（关窗即丢也不能丢这一条）。
    expect(saved.last['currentPath'], endsWith('track-03.mp3'));
    expect(saved.last['positionMs'], 0);

    // off → shuffle（第一次点就是「随机播放：开」）。
    await tester.tap(find.byTooltip('随机播放：关'));
    await tester.pump();
    expect(saved.last['mode'], 'shuffle');

    // 推一段位置再存（引擎心跳由面板消费，位置到 12s）。
    engine.publishPosition(const Duration(seconds: 12));
    await tester.pump();
    await tester.pump();

    // 音量：拖动中不落盘、松手那一刻落一次。
    final slider = tester.widget<Slider>(
      find.descendant(
        of: find.byKey(const ValueKey('music-now-bar')),
        matching: find.byType(Slider),
      ).first,
    );
    slider.onChanged!(0.42);
    await tester.pump();
    final beforeCommit = saved.length;
    slider.onChangeEnd!(0.42);
    await tester.pump();
    expect(saved.length, beforeCommit + 1, reason: '松手要立刻存');
    expect(saved.last['volume'], closeTo(0.42, 1e-9));

    // 进调音页 ⇒ tuningOpen = true。
    await tester.tap(find.text('调音'));
    await tester.pump();
    expect(saved.last['tuningOpen'], isTrue);
    // 关面板：最后一次落盘里带着当前位置。
    await tester.pumpWidget(const SizedBox());
    await tester.pump();

    final state = saved.last;
    expect(state['tuningOpen'], isTrue);

    // 第二轮：用同一条存盘重开面板。
    final engine2 = _FakeEngine();
    final restored = <Map<String, dynamic>>[];
    await _pumpMusic(
      tester,
      engine: engine2,
      loadPlaybackState: () => state,
      savePlaybackState: restored.add,
    );
    await tester.pumpAndSettle();

    // 还原出来的就是「上次那个界面」：直接停在调音页上（不再是每次重开都回歌单）。
    expect(find.text('调音'), findsWidgets);
    await tester.tap(find.byTooltip('返回（Esc）').first);
    await tester.pumpAndSettle();

    // 模式 / 音量 / 上次那首都回来了，但是暂停状态、没碰引擎。
    expect(find.byTooltip('随机播放：开'), findsOneWidget);
    expect(find.byTooltip('点击打开播放界面'), findsOneWidget);
    expect(find.text('正在播放'), findsNothing, reason: '重开不该自动播');
    expect(engine2.opened, isNull, reason: '重开不该碰引擎');
    // 位置还原成 0:12。
    expect(find.text('0:12'), findsWidgets);

    // 按播放：因为引擎里还没有这一首，必须先 open + 定位再 play。
    await tester.tap(find.byTooltip('播放 / 暂停'));
    await tester.pump();
    await tester.pump();
    expect(engine2.opened, endsWith('track-03.mp3'));
    expect(engine2.seeks, contains(const Duration(seconds: 12)));
    expect(engine2.playing, isTrue);

    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  testWidgets('播放状态：模式循环把四个取值都写完', (tester) async {
    final saved = <Map<String, dynamic>>[];
    await _pumpMusic(
      tester,
      loadPlaybackState: () => null,
      savePlaybackState: saved.add,
    );
    // 模式键在底部播放条里 ⇒ 先播一首让它出现。
    await _doubleClickTrack(tester, '歌1');
    await tester.pumpAndSettle();
    final modes = <String>[];
    const labels = ['随机播放：关', '随机播放：开', '循环列表', '单曲循环'];
    for (var i = 0; i < 4; i++) {
      final next = labels.firstWhere(
        (label) => find.byTooltip(label).evaluate().isNotEmpty,
      );
      await tester.tap(find.byTooltip(next));
      await tester.pump();
      modes.add(saved.last['mode'] as String);
    }
    expect(modes, ['shuffle', 'repeatAll', 'repeatOne', 'off']);
    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  testWidgets('播放状态：上次那首已被删 ⇒ 重开时什么都不还原', (tester) async {
    final engine = _FakeEngine();
    await _pumpMusic(
      tester,
      engine: engine,
      loadPlaybackState: () => {
        'mode': 'off',
        'volume': 0.5,
        'currentPath': r'D:\Music\gone.mp3',
        'positionMs': 9000,
        'selectedRoot': '',
        'activeQueueId': null,
        'tuningOpen': false,
      },
      savePlaybackState: (_) {},
    );
    await tester.pumpAndSettle();

    expect(find.byTooltip('点击打开播放界面'), findsNothing, reason: '没这首歌就没有播放条');
    expect(engine.opened, isNull);
    await tester.pumpWidget(const SizedBox());
    await tester.pump();
  });

  testWidgets('播放队列浮层打开时滚到正在播放的那一行', (tester) async {
    final engine = _FakeEngine();
    await _pumpMusic(tester, engine: engine);
    // 直接双击第 18 首（列表要滚一段才看得到，所以先滚）。
    await tester.drag(
      find.byKey(const ValueKey('music-track-list')),
      const Offset(0, -760),
    );
    await tester.pump();
    await _doubleClickTrack(tester, '歌18');
    await tester.pumpAndSettle();

    await tester.tap(find.byTooltip('播放队列'));
    await tester.pumpAndSettle();

    final popup = find.byKey(const ValueKey('music-play-queue-list'));
    expect(popup, findsOneWidget);
    final scrollable = tester.state<ScrollableState>(
      find.descendant(of: popup, matching: find.byType(Scrollable)),
    );
    expect(
      scrollable.position.pixels,
      greaterThan(0),
      reason: '长队列默认从第一首画，浮层要滚到当前曲目',
    );
  });
}
