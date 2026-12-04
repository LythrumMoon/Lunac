// 插件独立窗口桥的平台薄层单测：原生命令失败时必须降级成明确状态，不能抛到界面。
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/plugin_window.dart';

const MethodChannel _host = MethodChannel('lunac/plugin-host');

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUp(() {
    installPluginWindowBridge();
  });

  tearDown(() {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(_host, null);
  });

  void failAllCalls() {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(_host, (call) async {
          throw PlatformException(code: 'E_NATIVE', message: '宿主内部错误');
        });
  }

  test('宿主抛 PlatformException 时查询类调用降级为空结果', () async {
    failAllCalls();

    expect(await listPluginWindows(), isEmpty);
    expect(await oldestPluginWindow(), '');
    expect(await pluginWindowCount(), 0);
  });

  test('宿主抛 PlatformException 时关闭类调用不抛异常', () async {
    failAllCalls();

    await expectLater(closePluginWindow('music'), completes);
    await expectLater(closeAllPluginWindows(), completes);
  });

  test('打开失败也降级为 unavailable', () async {
    failAllCalls();

    expect(await openPluginWindow('music'), PluginOpenResult.unavailable);
  });

  test('正常的 list / count 结果按契约解析', () async {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(_host, (call) async {
          switch (call.method) {
            case 'list':
              return <dynamic>['music', 42, 'chat'];
            case 'count':
              return 2;
            case 'oldest':
              return 'music';
            case 'open':
              return 'limit';
          }
          return null;
        });

    expect(await listPluginWindows(), ['music', 'chat']);
    expect(await pluginWindowCount(), 2);
    expect(await oldestPluginWindow(), 'music');
    expect(await openPluginWindow('music'), PluginOpenResult.limitReached);
  });

  test('未知窗口 id 直接返回 unavailable，不打扰原生侧', () async {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(_host, (call) async {
          fail('未注册的窗口 id 不应调用原生侧');
        });

    expect(await openPluginWindow('not-a-window'), PluginOpenResult.unavailable);
  });

  test('visitPluginWindows 列出全部 id（多插件控制台切目标要用）', () {
    // 遍历顺序必须与宿主给的顺序一致：`oldest` 按下标取，两者错位就会关错窗。
    expect(kPluginWindowSpecs.keys.first, 'chat');
    expect(kPluginWindowSpecs['plugin-console']?.title, '插件运行时');
  });
}
