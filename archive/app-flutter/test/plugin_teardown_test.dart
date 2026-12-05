// 插件窗关闭收尾（`lib/platform/plugin_teardown.dart`）的行为钉子。
//
// 闪退根因：原生拆插件窗的 FlutterEngine 时，面板里还在跑的 `Isolate.run`
// （音乐解码 / 文件转换）会跟着被销毁 —— 表现为「播放中关音乐插件就闪退」。
// 关窗流程必须等这些收尾 Future 完成再通知原生。
import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/plugin_teardown.dart';

void main() {
  setUp(resetPluginTeardownForTest);
  tearDown(resetPluginTeardownForTest);

  test('关窗等待已登记的收尾任务完成', () async {
    var finished = false;
    final done = Completer<void>();
    registerPluginTeardown(done.future);
    final gate = awaitPluginTeardown();
    await Future<void>.delayed(const Duration(milliseconds: 10));
    expect(finished, isFalse, reason: '任务还没完成，关窗不能放行');
    finished = true;
    done.complete();
    expect(await gate, isTrue);
    expect(finished, isTrue);
  });

  test('收尾任务抛异常也不阻塞关窗', () async {
    registerPluginTeardown(Future<void>.error(StateError('播放器已释放')));
    expect(await awaitPluginTeardown(), isTrue);
  });

  test('卡死的任务按超时放行（窗口不能被永远卡住）', () async {
    registerPluginTeardown(Completer<void>().future);
    final watch = Stopwatch()..start();
    final ok = await awaitPluginTeardown(
      timeout: const Duration(milliseconds: 80),
    );
    watch.stop();
    expect(ok, isFalse, reason: '超时要如实报告');
    expect(
      watch.elapsedMilliseconds,
      lessThan(2000),
      reason: '不能等满默认的 10 秒',
    );
  });

  test('等待期间新登记的任务也要等', () async {
    final first = Completer<void>();
    final second = Completer<void>();
    registerPluginTeardown(first.future);
    final gate = awaitPluginTeardown();
    registerPluginTeardown(second.future);
    first.complete();
    var gateDone = false;
    unawaited(gate.then((value) => gateDone = value));
    await Future<void>.delayed(const Duration(milliseconds: 20));
    expect(gateDone, isFalse, reason: '第二个任务还没完成，不能放行');
    second.complete();
    expect(await gate, isTrue);
  });
}
