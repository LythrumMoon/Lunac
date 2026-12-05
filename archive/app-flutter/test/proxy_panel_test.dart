// TUN 模式（CMD-037）的模型与面板单测。
//
// 这里**不加载 DLL、不提权、不碰路由**：`ProxyTunStatus.parse` / `ProxyTunReply.parse`
// 是纯函数，面板级断言也只验证「没有桥接时如实显示不可用」这条边界 ——
// 与 `proxy_test.dart` 同一套口径（单测环境里 `lunac_core.dll` 不存在）。
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/proxy.dart';
import 'package:lunac/search/proxy_panel.dart';
import 'package:lunac/search/search_bridge.dart';
import 'package:lunac/search/search_page.dart';
import 'package:lunac/search/search_result.dart';
import 'package:lunac/theme.dart';

class _FakeBackend extends SearchBackend {
  _FakeBackend(this.items);

  final List<SearchResult> items;
  final List<String> actions = [];

  @override
  String? get unavailableReason => null;

  @override
  List<SearchResult> search(String query) => items;

  @override
  SearchActionOutcome runAction(String id) {
    actions.add(id);
    return SearchActionOutcome.uiHandled;
  }
}

Finder _row(String text) =>
    find.descendant(of: find.byType(ListView), matching: find.text(text));

void _useTallSurface(WidgetTester tester) {
  tester.view.physicalSize = const Size(1000, 900);
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}

void main() {
  group('ProxyTunStatus 解析', () {
    test('缺少全部字段时默认全关', () {
      final status = ProxyTunStatus.parse('{}');
      expect(status.supported, isFalse);
      expect(status.running, isFalse);
      expect(status.installed, isFalse);
      expect(status.elevated, isFalse);
      expect(status.needsElevation, isFalse);
      expect(status.needsDriver, isFalse);
      expect(status.outboundIfIndex, 0);
      expect(status.error, '');
    });

    test('非 Windows 平台：supported=false 且给出原因文案', () {
      final status = ProxyTunStatus.parse(
        '{"supported":false,"running":false,"error":"TUN 模式仅在 Windows 上可用"}',
      );
      expect(status.supported, isFalse);
      expect(status.ready, isFalse);
      expect(status.blockedBySetup, isFalse);
      expect(status.summary, 'TUN 模式仅在 Windows 上可用');
    });

    test('未提权：needsElevation 为真，summary 指向提权', () {
      final status = ProxyTunStatus.parse(
        '{"supported":true,"running":false,"installed":true,"elevated":false,'
        '"needsElevation":true,"needsDriver":false,"adapter":"LunacTun"}',
      );
      expect(status.supported, isTrue);
      expect(status.needsElevation, isTrue);
      expect(status.ready, isFalse, reason: '没提权不能开');
      expect(status.blockedBySetup, isTrue);
      expect(status.summary, contains('管理员'));
    });

    test('已提权但缺驱动：needsDriver 为真，summary 用 Rust 给的原因', () {
      final status = ProxyTunStatus.parse(
        '{"supported":true,"installed":false,"elevated":true,'
        '"needsElevation":false,"needsDriver":true,'
        '"driverReason":"缺少 wintun.dll（应位于 D:\\\\Lunac\\\\Modules\\\\proxy\\\\wintun.dll）"}',
      );
      expect(status.needsDriver, isTrue);
      expect(status.elevated, isTrue);
      expect(status.ready, isFalse);
      expect(status.summary, contains('wintun.dll'));
    });

    test('全部就绪：ready 为真，summary 说明还没接管', () {
      final status = ProxyTunStatus.parse(
        '{"supported":true,"installed":true,"elevated":true,'
        '"needsElevation":false,"needsDriver":false,"adapter":"LunacTun"}',
      );
      expect(status.ready, isTrue);
      expect(status.blockedBySetup, isFalse);
      expect(status.running, isFalse);
      expect(status.summary, contains('打开开关'));
    });

    test('已接管：运行态优先于「就绪」，summary 带适配器与出站接口', () {
      final status = ProxyTunStatus.parse(
        '{"supported":true,"running":true,"installed":true,"elevated":true,'
        '"adapter":"LunacTun","outboundIfIndex":12,"listenerPort":40123,"ifIndex":34}',
      );
      expect(status.running, isTrue);
      expect(status.ready, isFalse, reason: '已经在跑就不是「可开」');
      expect(status.listenerPort, 40123);
      expect(status.outboundIfIndex, 12);
      expect(status.summary, contains('LunacTun'));
      expect(status.summary, contains('12'));
    });

    test('坏 JSON / 非对象都回可展示的错误，不抛异常', () {
      expect(ProxyTunStatus.parse('not json').error, isNotEmpty);
      expect(ProxyTunStatus.parse('[1,2]').error, isNotEmpty);
    });
  });

  group('ProxyTunReply 解析', () {
    test('成功与失败都不抛异常', () {
      expect(ProxyTunReply.parse('{"ok":true,"error":""}').ok, isTrue);
      final failed = ProxyTunReply.parse('{"ok":false,"error":"需要管理员权限"}');
      expect(failed.ok, isFalse);
      expect(failed.error, '需要管理员权限');
    });

    test('坏 JSON 回 ok=false 且带原因', () {
      final reply = ProxyTunReply.parse('<html>');
      expect(reply.ok, isFalse);
      expect(reply.error, isNotEmpty);
    });

    test('缺 error 字段时回空串（不是 null）', () {
      final reply = ProxyTunReply.parse('{"ok":true}');
      expect(reply.ok, isTrue);
      expect(reply.error, '');
    });
  });

  group('面板配置里的 tunEnabled', () {
    test('默认关闭并能存进 JSON 读回来', () {
      final config = ProxyPanelConfig();
      expect(config.tunEnabled, isFalse, reason: '新装用户默认不接管全局流量');
      config.tunEnabled = true;
      final restored = parseProxyPanelConfig(config.toJson());
      expect(restored.tunEnabled, isTrue);
    });

    test('缺字段 / 非布尔都回落 false', () {
      expect(parseProxyPanelConfig({'port': 7890}).tunEnabled, isFalse);
      expect(parseProxyPanelConfig({'tunEnabled': 'yes'}).tunEnabled, isFalse);
      expect(parseProxyPanelConfig({'tunEnabled': 1}).tunEnabled, isFalse);
      expect(parseProxyPanelConfig(null).tunEnabled, isFalse);
    });

    test('copy() 带上 tunEnabled', () {
      final config = ProxyPanelConfig()..tunEnabled = true;
      expect(config.copy().tunEnabled, isTrue);
      expect(ProxyPanelConfig().copy().tunEnabled, isFalse);
    });
  });

  testWidgets('没有 rust 桥接时面板如实显示不可用（不假装 TUN 就绪）', (tester) async {
    _useTallSurface(tester);
    final backend = _FakeBackend(const [
      SearchResult(
        id: 'proxy',
        title: '代理',
        subtitle: 'Windows 系统代理开关',
        kind: 'command',
      ),
    ]);
    await tester.pumpWidget(
      MaterialApp(
        theme: buildLunacTheme(),
        home: SearchPage(backend: backend, onResize: (height) async {}),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(_row('代理'));
    await tester.pumpAndSettle();

    // 单测环境没有 lunac_core.dll：整个面板走「不可用」分支（既有行为），
    // 主体（含 TUN 行）因此不会被构建。这里钉住的重点是「不假装」：
    // 不得显示「已接管」，也不得冒出只有拿到真实状态才该出现的按钮。
    expect(find.text('不可用（rust 桥接未加载）'), findsOneWidget);
    expect(find.text('已接管', skipOffstage: false), findsNothing);
    expect(find.text('安装 Wintun 驱动', skipOffstage: false), findsNothing);
    expect(find.text('以管理员身份重启', skipOffstage: false), findsNothing);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 200));
    await tester.pumpAndSettle();
  });
}
