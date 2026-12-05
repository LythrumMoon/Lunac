// 「认知与演进」栏（CMD-114）：认知图谱状态 / 向量索引重建 / 人类主权提案审批 /
// 自举演进开关（默认关闭）的界面回归。
//
// 测试进程没有 `lunac_core.dll`，所以这里注入一个假的 `MindGraphClient`：
// 它记录调用、在内存里维护提案状态与开关值，断言只针对界面与外发调用。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/mind_graph.dart';
import 'package:lunac/search/ai_settings/ai_settings_mind_pane.dart';
import 'package:lunac/search/ai_settings_panel.dart';

/// 内存态假客户端：提案状态、自举开关、重建次数都留在对象上供断言。
class FakeMindGraphClient implements MindGraphClient {
  FakeMindGraphClient({
    this.nodes = 12,
    this.edges = 34,
    List<MindProposal>? proposals,
    this.selfBootstrap = false,
  }) : _proposals = List<MindProposal>.of(proposals ?? const []);

  int nodes;
  int edges;
  bool selfBootstrap;
  final List<MindProposal> _proposals;

  /// 重建索引被调用的次数与每次「重新编码」的节点数。
  int reindexCalls = 0;
  int reindexCount = 2;

  /// 审批调用记录：`(id, approve)`。
  final List<({String id, bool approve})> reviews = [];
  final List<String> listedStatuses = [];
  final List<bool> bootstrapWrites = [];

  @override
  Future<MindStats> fetchStats() async => MindStats(
    ok: true,
    nodes: nodes,
    edges: edges,
    proposals: _proposals.length,
    pendingProposals: _proposals.where((item) => item.isPending).length,
  );

  @override
  Future<MindEmbedStats> fetchEmbedStats() async => MindEmbedStats(
    ok: true,
    totalNodes: nodes,
    embeddedNodes: nodes - reindexCount,
    model: 'lunac-hash-int8-v1',
    dim: 256,
    backend: 'BuiltinHashInt8',
  );

  @override
  Future<List<MindProposal>> listProposals({String status = 'pending'}) async {
    listedStatuses.add(status);
    if (status == 'all') {
      return List<MindProposal>.of(_proposals);
    }
    return [
      for (final item in _proposals)
        if (item.status == status) item,
    ];
  }

  @override
  Future<bool> reviewProposal(String id, {required bool approve}) async {
    reviews.add((id: id, approve: approve));
    final index = _proposals.indexWhere((item) => item.id == id);
    if (index < 0) {
      return false;
    }
    final current = _proposals[index];
    if (!current.isPending) {
      return false;
    }
    _proposals[index] = MindProposal(
      id: current.id,
      kind: current.kind,
      scope: current.scope,
      title: current.title,
      body: current.body,
      sourceEpisodeId: current.sourceEpisodeId,
      surprise: current.surprise,
      status: approve ? 'approved' : 'rejected',
      createdMs: current.createdMs,
    );
    if (approve) {
      nodes += 1;
    }
    return true;
  }

  @override
  Future<int> reindexEmbeddings() async {
    reindexCalls += 1;
    reindexCount = 3;
    return reindexCount;
  }

  @override
  Future<bool> getSelfBootstrapEnabled() async => selfBootstrap;

  @override
  Future<void> setSelfBootstrapEnabled(bool enabled) async {
    selfBootstrap = enabled;
    bootstrapWrites.add(enabled);
  }
}

MindProposal proposal(String id, {String status = 'pending'}) => MindProposal(
  id: id,
  kind: 'fact',
  scope: 'global',
  title: '提案 $id',
  body: '这是一条待人类裁决的认知变更正文。',
  surprise: 0.73,
  status: status,
  createdMs: 1700000000000,
);

/// 把整栏挂进「认知与演进」分类里；[width] 用来验窄窗不 overflow。
Future<void> pumpPane(
  WidgetTester tester,
  FakeMindGraphClient client, {
  double width = 720,
  double height = 640,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: width,
          height: height,
          child: AiSettingsPanel(
            onClose: () {},
            initialTab: 'mind',
            debugMindClient: client,
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

/// 直接挂这一栏本体（单独验证渲染，不经过面板的分类抽屉）。
Future<void> pumpBarePane(
  WidgetTester tester,
  FakeMindGraphClient client, {
  double width = 640,
  double height = 900,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: width,
          height: height,
          child: SingleChildScrollView(
            child: AiSettingsMindPane(client: client),
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

Future<void> unpump(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
}

void main() {
  testWidgets('认知与演进 栏在侧栏里，首屏渲染节点 / 边 / 向量覆盖与后端', (tester) async {
    final client = FakeMindGraphClient(proposals: [proposal('p1')]);
    await pumpPane(tester, client);

    expect(find.text('认知与演进'), findsWidgets);
    expect(find.byKey(const ValueKey('ai-settings-mind-pane')), findsOneWidget);

    // ① 状态段：节点 12 / 边 34 / 向量覆盖 10/12 / 待审 1。
    expect(find.byKey(const ValueKey('ai-mind-stat-nodes')), findsOneWidget);
    expect(find.text('12'), findsWidgets);
    expect(find.text('34'), findsOneWidget);
    expect(find.text('10 / 12'), findsOneWidget);
    expect(find.text('向量覆盖 83%'), findsOneWidget);
    expect(find.textContaining('BuiltinHashInt8'), findsOneWidget);
    expect(find.textContaining('lunac-hash-int8-v1'), findsOneWidget);

    await unpump(tester);
  });

  testWidgets('点「重建向量索引」会调用 reindexEmbeddings 并刷新统计', (tester) async {
    final client = FakeMindGraphClient(proposals: [proposal('p1')]);
    await pumpBarePane(tester, client);

    expect(client.reindexCalls, 0);
    expect(find.text('10 / 12'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('ai-mind-reindex')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(client.reindexCalls, 1);
    // 重建后 embedded = nodes - 3 = 9，覆盖率随之变化（统计确实被重读）。
    expect(find.text('9 / 12'), findsOneWidget);
    expect(find.textContaining('已重建 3 个节点的向量'), findsOneWidget);
  });

  testWidgets('待审提案渲染标题 / 作用域 / 惊讶度，批准调用 reviewProposal(approve: true)', (
    tester,
  ) async {
    final client = FakeMindGraphClient(proposals: [proposal('p1'), proposal('p2')]);
    await pumpBarePane(tester, client);

    expect(find.byKey(const ValueKey('ai-mind-proposal-p1')), findsOneWidget);
    expect(find.byKey(const ValueKey('ai-mind-proposal-p2')), findsOneWidget);
    expect(find.text('提案 p1'), findsOneWidget);
    expect(find.text('作用域 global'), findsNWidgets(2));
    expect(find.text('惊讶度 0.73'), findsNWidgets(2));

    await tester.tap(find.byKey(const ValueKey('ai-mind-approve-p1')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(client.reviews, [(id: 'p1', approve: true)]);
    // 批准后它不再是 `pending`，从「待审批」筛选里消失。
    expect(find.byKey(const ValueKey('ai-mind-proposal-p1')), findsNothing);
    expect(find.byKey(const ValueKey('ai-mind-proposal-p2')), findsOneWidget);
    expect(find.textContaining('已批准'), findsWidgets);
  });

  testWidgets('点「拒绝」调用 reviewProposal(approve: false)', (tester) async {
    final client = FakeMindGraphClient(proposals: [proposal('p1')]);
    await pumpBarePane(tester, client);

    await tester.tap(find.byKey(const ValueKey('ai-mind-reject-p1')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(client.reviews, [(id: 'p1', approve: false)]);
    expect(find.byKey(const ValueKey('ai-mind-proposal-p1')), findsNothing);
  });

  testWidgets('筛选项切换会按状态重新查询并显示对应空态', (tester) async {
    final client = FakeMindGraphClient(proposals: [proposal('p1')]);
    await pumpBarePane(tester, client);

    expect(client.listedStatuses, ['pending']);

    await tester.tap(find.byKey(const ValueKey('ai-mind-filter-rejected')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(client.listedStatuses.last, 'rejected');
    expect(find.text('没有待审提案：当前没有等你裁决的认知变更。'), findsNothing);
    expect(find.text('还没有拒绝过的提案。'), findsOneWidget);
  });

  testWidgets('自举演进开关默认关闭，打开后写入 plugin_kv（true）', (tester) async {
    final client = FakeMindGraphClient();
    await pumpBarePane(tester, client);

    final toggle = find.byKey(const ValueKey('ai-mind-bootstrap-switch'));
    expect(toggle, findsOneWidget);
    expect(tester.widget<Switch>(toggle).value, isFalse);
    expect(find.textContaining('只跑单个 agent.exe 的用户不受任何影响'), findsOneWidget);

    await tester.tap(toggle);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(client.bootstrapWrites, [true]);
    expect(tester.widget<Switch>(toggle).value, isTrue);
  });

  testWidgets('640px 窄宽下不出现布局溢出', (tester) async {
    final client = FakeMindGraphClient(
      nodes: 128,
      edges: 4096,
      proposals: [proposal('p1'), proposal('p2'), proposal('p3', status: 'approved')],
    );
    // 面板按 640 档设计：整栏挂在这里，任何 overflow 都会让测试失败。
    await pumpPane(tester, client, width: 640, height: 620);

    expect(tester.takeException(), isNull);
    expect(find.byKey(const ValueKey('ai-settings-mind-pane')), findsOneWidget);

    await unpump(tester);
  });
}
