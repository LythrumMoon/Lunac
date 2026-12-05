// 能力包（CapabilityPack abi: 3）管理段（CMD-115）的界面回归。
//
// 断言落在四件最容易退化的事上：
//   ① 已装能力包的元数据（name / id / version / bucket）如实渲染；
//   ② 填目录点「安装本地能力包」真的调到 `installLocalPack`，横幅报出挂载的
//      节点 / 边数，并且**列表被重新读过一遍**（安装后自动刷新）；
//   ③ 点「卸载」真的调到 `uninstallPack`，那一行从列表里消失；
//   ④ 640 档窄窗下没有 overflow（元数据徽标与按钮都在 `Wrap` 里）。
//
// 全部走注入的假 `CapabilityPackClient`：widget test 进程里没有原生桥。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/capability_pack.dart';
import 'package:lunac/search/settings/capability_pack_section.dart';

/// 假客户端：记录调用，返回预置数据（可选地让列表随安装 / 卸载变化）。
class _FakeCapabilityPackClient implements CapabilityPackClient {
  _FakeCapabilityPackClient({
    List<CapabilityPackEntry> packs = const [],
    this.installReceipt = const PackInstallReceipt(
      ok: true,
      id: 'installed-pack',
      name: '刚装的能力包',
      version: '1.2.0',
      source: 'foundry',
      scope: 'ai',
      nodesMounted: 7,
      edgesMounted: 5,
    ),
    this.packToAddOnInstall,
  }) : _packs = List<CapabilityPackEntry>.of(packs);

  final List<CapabilityPackEntry> _packs;
  final PackInstallReceipt installReceipt;
  final CapabilityPackEntry? packToAddOnInstall;

  int listCalls = 0;
  final List<String> installedPaths = [];
  final List<String> uninstalledIds = [];

  @override
  Future<List<CapabilityPackEntry>> listPacks() async {
    listCalls++;
    return List<CapabilityPackEntry>.of(_packs);
  }

  @override
  Future<PackInstallReceipt> installLocalPack(String dirPath) async {
    installedPaths.add(dirPath);
    final added = packToAddOnInstall;
    if (installReceipt.ok && added != null && !_packs.any((p) => p.id == added.id)) {
      _packs.add(added);
    }
    return installReceipt;
  }

  @override
  Future<PackUninstallReceipt> uninstallPack(String packId) async {
    uninstalledIds.add(packId);
    _packs.removeWhere((pack) => pack.id == packId);
    return PackUninstallReceipt(
      ok: true,
      id: packId,
      nodesRemoved: 4,
      edgesRemoved: 3,
      dirsRemoved: const [],
    );
  }

  @override
  Future<List<MirrorProbeResult>> raceMirrors(List<String> urls) async {
    return [
      for (final url in urls) MirrorProbeResult(url: url, latencyMs: 42, ok: true),
    ];
  }
}

const CapabilityPackEntry _marketPack = CapabilityPackEntry(
  id: 'com.lunac.demo',
  name: '演示能力包',
  version: '0.9.1',
  abi: 3,
  source: 'market',
  scope: 'ai',
  bucket: 'market',
  targetDir: r'D:\data\plugins\com.lunac.demo',
  tools: 2,
  skills: 1,
);

const CapabilityPackEntry _localPack = CapabilityPackEntry(
  id: 'my-local-pack',
  name: '本地手写包',
  version: '0.1.0',
  abi: 3,
  source: 'foundry',
  scope: 'global',
  bucket: 'local',
  targetDir: r'D:\data\extensions\local\my-local-pack',
);

/// 段本身按 640 档窄窗设计，这里用 640 宽的外框来压布局。
Future<void> pumpSection(
  WidgetTester tester,
  CapabilityPackClient client, {
  double width = 640,
  double height = 900,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SingleChildScrollView(
          child: SizedBox(
            width: width,
            height: height,
            child: CapabilityPackSection(client: client),
          ),
        ),
      ),
    ),
  );
  await tester.pump();
}

void main() {
  testWidgets('渲染已装能力包：name / id / version / bucket 都在', (tester) async {
    final client = _FakeCapabilityPackClient(packs: [_marketPack, _localPack]);
    await pumpSection(tester, client);

    expect(find.text('能力包 (CapabilityPack abi: 3)'), findsOneWidget);
    // name
    expect(find.text('演示能力包'), findsOneWidget);
    expect(find.text('本地手写包'), findsOneWidget);
    // id
    expect(find.text('com.lunac.demo'), findsOneWidget);
    expect(find.text('my-local-pack'), findsOneWidget);
    // version
    expect(find.text('v0.9.1'), findsOneWidget);
    expect(find.text('v0.1.0'), findsOneWidget);
    // bucket（market / local 各自的中文标签）
    expect(find.text('市场'), findsOneWidget);
    expect(find.text('本地'), findsOneWidget);
    // scope
    expect(find.text('ai'), findsOneWidget);
    expect(find.text('global'), findsOneWidget);
    // 每行一颗「卸载」
    expect(find.byKey(const ValueKey('capability-pack-uninstall-com.lunac.demo')),
        findsOneWidget);
    expect(find.text('卸载'), findsNWidgets(2));
    // 空态不该同时出现
    expect(find.byKey(const ValueKey('capability-pack-empty')), findsNothing);
  });

  testWidgets('没有能力包时显示干净空态', (tester) async {
    await pumpSection(tester, _FakeCapabilityPackClient());

    expect(find.byKey(const ValueKey('capability-pack-empty')), findsOneWidget);
    expect(find.textContaining('还没有安装任何能力包'), findsOneWidget);
    expect(find.text('卸载'), findsNothing);
  });

  testWidgets('填目录点安装：调到 installLocalPack、报挂载数、列表自动刷新', (tester) async {
    final client = _FakeCapabilityPackClient(
      packToAddOnInstall: _marketPack,
      installReceipt: const PackInstallReceipt(
        ok: true,
        id: 'com.lunac.demo',
        name: '演示能力包',
        version: '0.9.1',
        source: 'foundry',
        scope: 'ai',
        nodesMounted: 7,
        edgesMounted: 5,
      ),
    );
    await pumpSection(tester, client);

    final listCallsBefore = client.listCalls;
    await tester.enterText(
      find.byKey(const ValueKey('capability-pack-path-input')),
      r'D:\packs\demo',
    );
    await tester.tap(find.byKey(const ValueKey('capability-pack-install')));
    await tester.pumpAndSettle();

    expect(client.installedPaths, [r'D:\packs\demo']);
    // 横幅：成功 + 挂载了多少节点 / 边
    final banner = find.byKey(const ValueKey('capability-pack-message'));
    expect(banner, findsOneWidget);
    expect(tester.widget<Text>(banner).data, contains('7 个节点'));
    expect(tester.widget<Text>(banner).data, contains('5 条边'));
    // 列表被重新读过，且新装的包出现了
    expect(client.listCalls, greaterThan(listCallsBefore));
    expect(find.text('演示能力包'), findsOneWidget);
  });

  testWidgets('安装失败时横幅报错且列表不变', (tester) async {
    final client = _FakeCapabilityPackClient(
      installReceipt: const PackInstallReceipt.failed('capability-pack.json 缺少 id'),
    );
    await pumpSection(tester, client);

    await tester.enterText(
      find.byKey(const ValueKey('capability-pack-path-input')),
      r'D:\packs\broken',
    );
    await tester.tap(find.byKey(const ValueKey('capability-pack-install')));
    await tester.pumpAndSettle();

    final banner = find.byKey(const ValueKey('capability-pack-message'));
    expect(banner, findsOneWidget);
    expect(tester.widget<Text>(banner).data, contains('capability-pack.json 缺少 id'));
    expect(find.byKey(const ValueKey('capability-pack-empty')), findsOneWidget);
  });

  testWidgets('点「卸载」调到 uninstallPack，该包从列表消失', (tester) async {
    final client = _FakeCapabilityPackClient(packs: [_marketPack, _localPack]);
    await pumpSection(tester, client);

    await tester.tap(
      find.byKey(const ValueKey('capability-pack-uninstall-com.lunac.demo')),
    );
    await tester.pumpAndSettle();

    expect(client.uninstalledIds, ['com.lunac.demo']);
    expect(find.text('演示能力包'), findsNothing);
    expect(find.text('com.lunac.demo'), findsNothing);
    // 另一个包还在
    expect(find.text('本地手写包'), findsOneWidget);
    // 横幅：移除的节点 / 边数
    final banner = find.byKey(const ValueKey('capability-pack-message'));
    expect(tester.widget<Text>(banner).data, contains('4 个节点'));
    expect(tester.widget<Text>(banner).data, contains('3 条边'));
  });

  testWidgets('640 档窄窗下不溢出（元数据与按钮都在 Wrap 里）', (tester) async {
    final client = _FakeCapabilityPackClient(
      packs: [_marketPack, _localPack],
      installReceipt: const PackInstallReceipt(
        ok: true,
        id: 'com.lunac.demo',
        name: '演示能力包',
        version: '0.9.1',
        nodesMounted: 7,
        edgesMounted: 5,
      ),
    );
    await pumpSection(tester, client, width: 640, height: 1200);

    // 装一次，让横幅也参与布局（横幅里是 Expanded Text，最容易被长文案顶爆）。
    await tester.enterText(
      find.byKey(const ValueKey('capability-pack-path-input')),
      r'D:\packs\a-very-long-directory-name-for-narrow-layout-checks',
    );
    await tester.tap(find.byKey(const ValueKey('capability-pack-install')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('capability-pack-message')), findsOneWidget);

    // 更窄的 480 档也走一遍：徽标该折行就折行，不许出现黄黑条。
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SingleChildScrollView(
            child: SizedBox(
              width: 480,
              height: 1400,
              child: CapabilityPackSection(client: client),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
  });
}
