// 转换面板的生命周期单测：转换是分钟级异步调用，面板可能在等待期间被关掉。
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/convert.dart';
import 'package:lunac/search/convert_panel.dart';
import 'package:lunac/theme.dart';

void main() {
  testWidgets('missing ffmpeg offers a one-click market download and re-probes', (
    tester,
  ) async {
    // CMD-050：未装引擎时面板必须给「一键装」入口，装完立刻重算计划
    // （Rust 侧的引擎探测不再负缓存，所以不需要重启应用）。
    tester.view.physicalSize = const Size(1000, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    var engineInstalled = false;
    var installCalls = 0;
    final pending = Completer<String?>();

    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: Scaffold(
          body: SizedBox(
            width: 1000,
            height: 640,
            child: ConvertPanel(
              onClose: () {},
              attachments: const [r'C:\Media\clip.mov'],
              loadPlan: (_) => ConvertPlan(
                kind: 'video',
                targets: const ['mp4'],
                error: '',
                engine: 'ffmpeg',
                engineFound: engineInstalled,
              ),
              runJob: (path, target, outDir) async =>
                  const ConvertRunReply.ok(r'C:\Media\clip.mp4'),
              installEngine: () {
                installCalls++;
                return pending.future;
              },
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final downloadButton = find.text('从插件市场下载 FFmpeg 引擎');
    expect(downloadButton, findsOneWidget, reason: '未找到 ffmpeg 时必须给一键装入口');
    expect(find.text('引擎已就绪'), findsNothing);

    await tester.tap(downloadButton);
    await tester.pump();
    expect(installCalls, 1);
    expect(find.text('下载中…'), findsOneWidget);
    expect(find.text('取消'), findsOneWidget);

    // 装完之后：引擎变为可用，计划重算，「未找到 ffmpeg」消失、一键装按钮收起。
    engineInstalled = true;
    pending.complete('{"ok":true,"id":"convert","error":""}');
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
    expect(find.text('引擎已就绪'), findsOneWidget);
    expect(downloadButton, findsNothing);
    expect(find.text('引擎已装好，可以直接转换了'), findsOneWidget);
  });

  testWidgets('closing the panel mid-conversion does not touch a disposed State', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(1000, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    const first = r'C:\Media\clip-1.mov';
    const second = r'C:\Media\clip-2.mov';
    const plan = ConvertPlan(
      kind: 'video',
      targets: ['mp4'],
      error: '',
      engine: 'ffmpeg',
      engineFound: true,
    );
    final pending = Completer<ConvertRunReply>();
    final jobs = <String>[];

    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: Scaffold(
          body: SizedBox(
            width: 1000,
            height: 640,
            child: ConvertPanel(
              onClose: () {},
              attachments: const [first, second],
              loadPlan: (_) => plan,
              runJob: (path, target, outDir) {
                jobs.add(path);
                return pending.future;
              },
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('开始转换'));
    await tester.pump();
    expect(jobs, [first]);

    // 用户在中途关掉面板（独立窗关闭 / 主窗切走）⇒ State 已 dispose。
    await tester.pumpWidget(const MaterialApp(home: SizedBox.shrink()));
    // 第一个文件跑完：队列里还有第二个，旧代码会在这里
    // `setState(() => _jobIndex = 2)` —— State 已经 dispose。
    pending.complete(const ConvertRunReply.ok(r'C:\Media\clip-1.mp4'));
    await tester.pumpAndSettle();

    expect(
      tester.takeException(),
      isNull,
      reason: 'setState() called after dispose()',
    );
  });
}
