// 架构守卫：UI 层（`lib/search/`）不许直接调用 `Isolate.run`。
//
// 原因（2026-11-22 实测崩溃，日志原文）：
//   `Invalid argument(s): Illegal argument in isolate message: object is unsendable
//    - Class: _Timer@…  <- Instance of '_SettingsPanelState'
//    <- _SettingsPanelState._uninstallMarket.<anonymous closure>`
//
// Dart 在实例方法里创建闭包时会连同 `this` 一起进上下文；State 里有 Timer /
// FocusNode / StreamController 这类不可发送对象，`Isolate.run` 直接抛异常。
// 隔离线程的闭包必须建在**顶层函数**里（`lib/platform/isolate_jobs.dart`）。
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

void main() {
  test('lib/search 里不允许直接调用 Isolate.run', () {
    final dir = Directory('lib/search');
    expect(dir.existsSync(), isTrue, reason: '测试要在 app-flutter 目录下运行');

    final offenders = <String>[];
    for (final entity in dir.listSync(recursive: true)) {
      if (entity is! File || !entity.path.endsWith('.dart')) continue;
      final lines = entity.readAsLinesSync();
      for (var i = 0; i < lines.length; i++) {
        final line = lines[i];
        final isComment = line.trimLeft().startsWith('//');
        if (!isComment && line.contains('Isolate.run(')) {
          offenders.add('${entity.path}:${i + 1}');
        }
      }
    }
    expect(
      offenders,
      isEmpty,
      reason:
          '请在 lib/platform/isolate_jobs.dart 里加顶层 helper，'
          '不要在 State 里建隔离闭包（会捕获 this → unsendable Timer）',
    );
  });
}
