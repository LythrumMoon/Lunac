// 平台薄层：认知图谱（Stage 3B）的只读快照 + 人类主权审批 + 向量索引重建。
//
// 实现在 Rust（`rust/src/mind_graph.rs` / `rust/src/mind_embed.rs`），五个 C ABI 在
// `rust/src/lib.rs` 里已导出（本文件不改 Rust）：
//   · `lunac_mind_stats`                   → `{ok,nodes,edges,proposals,pendingProposals,error}`
//   · `lunac_mind_proposals_list(status)`  → `{ok,proposals:[…],error}`
//   · `lunac_mind_proposal_review(id,ok)`  → `{ok,id,status,promoted,sourceEpisodeId}`
//   · `lunac_mind_embed_stats`             → `{total_nodes,embedded_nodes,model,dim,backend}`
//   · `lunac_mind_reindex_embeddings`      → `{ok,reindexed,error}`
//
// 边界（docs/flutter-migration.md §一）：路径 / SQL / 权限判定全在 Rust；本文件只做
// 「查符号 + 解析 JSON + 一句人话失败原因」。桥接库缺失（widget test 进程）时**不抛异常**，
// 一律返回 `ok = false` 的空态，界面照常画得出来。
//
// 「自举演进」开关（CMD-114）不写 `config/ai.json`：它属于界面侧的偏好，落在
// `plugin_kv` 的 `ai` 命名空间里，默认关闭 —— 单 `agent.exe` 用户完全不受影响。
import 'dart:convert';
import 'dart:ffi';

import 'package:ffi/ffi.dart';

import 'native_bridge.dart';
import 'plugin_kv.dart';

/// `plugin_kv` 里这一组标记的归属与键名（自举演进开关只有这一个键）。
const String kMindPluginKvId = 'ai';
const String kSelfBootstrapKvKey = 'self_bootstrap_enabled';

int _intOf(dynamic value) => value is num ? value.toInt() : 0;

String _stringOf(dynamic value) => value is String ? value : '';

double _doubleOf(dynamic value) => value is num ? value.toDouble() : 0;

/// 认知库体量快照（`lunac_mind_stats`）。
class MindStats {
  const MindStats({
    required this.ok,
    this.nodes = 0,
    this.edges = 0,
    this.proposals = 0,
    this.pendingProposals = 0,
    this.error = '',
  });

  final bool ok;

  /// 活跃节点数（含已被批准晋升的提案节点）。
  final int nodes;

  /// 节点之间的关联边数。
  final int edges;

  /// 历史上产生过的全部提案数。
  final int proposals;

  /// 还在等人类裁决的提案数 —— 界面上的「待审批」徽标就看它。
  final int pendingProposals;

  final String error;

  static const unavailable = MindStats(ok: false, error: '当前环境没有原生桥');

  factory MindStats.fromJson(Map<String, dynamic> json) => MindStats(
    ok: json['ok'] == true,
    nodes: _intOf(json['nodes']),
    edges: _intOf(json['edges']),
    proposals: _intOf(json['proposals']),
    pendingProposals: _intOf(json['pendingProposals']),
    error: _stringOf(json['error']),
  );
}

/// 向量覆盖率快照（`lunac_mind_embed_stats`）。
///
/// 注意字段是 snake_case（Rust 侧直接 `json!({"total_nodes": …})` 输出），
/// 与提案列表里的 camelCase 字段**不是**同一套命名，别按一个模板猜。
class MindEmbedStats {
  const MindEmbedStats({
    required this.ok,
    this.totalNodes = 0,
    this.embeddedNodes = 0,
    this.model = '',
    this.dim = 0,
    this.backend = '',
    this.error = '',
  });

  final bool ok;
  final int totalNodes;
  final int embeddedNodes;

  /// 向量模型名（内置后端是 `lunac-hash-int8-v1` 一类）。
  final String model;

  /// 向量维度。
  final int dim;

  /// 后端名：`BuiltinHashInt8`（永远可用）或 `RemoteOpenAiCompat`（可选）。
  final String backend;

  final String error;

  /// 覆盖率 0..1；没有节点时算 1（「没什么要覆盖的」不等于「全丢了」）。
  double get coverage {
    if (totalNodes <= 0) {
      return 1;
    }
    final ratio = embeddedNodes / totalNodes;
    return ratio < 0 ? 0 : (ratio > 1 ? 1 : ratio);
  }

  /// 覆盖率的整数百分比（界面直接显示，不做二次四舍五入）。
  int get coveragePercent => (coverage * 100).round();

  /// 混合检索是否真的在生效：每个节点都有向量。
  bool get fullyCovered => totalNodes == 0 || embeddedNodes >= totalNodes;

  static const unavailable = MindEmbedStats(ok: false, error: '当前环境没有原生桥');

  factory MindEmbedStats.fromJson(Map<String, dynamic> json) => MindEmbedStats(
    // 这个 C ABI 没有 `ok` 字段：能拿到 JSON 且没有 `error` 就算读到了。
    ok: json['error'] == null || _stringOf(json['error']).isEmpty,
    totalNodes: _intOf(json['total_nodes']),
    embeddedNodes: _intOf(json['embedded_nodes']),
    model: _stringOf(json['model']),
    dim: _intOf(json['dim']),
    backend: _stringOf(json['backend']),
    error: _stringOf(json['error']),
  );
}

/// 一条 `mind_proposals` 记录（待人类裁决的认知变更）。
///
/// 字段名与 `mind_graph::list_proposals` 的 `json!({…})` 逐字一致：
/// `id / kind / scope / title / body / sourceEpisodeId / surprise / status / createdMs`。
class MindProposal {
  const MindProposal({
    required this.id,
    this.kind = '',
    this.scope = '',
    this.title = '',
    this.body = '',
    this.sourceEpisodeId = '',
    this.surprise = 0,
    this.status = 'pending',
    this.createdMs = 0,
  });

  final String id;

  /// 节点类型（`fact` / `preference` / `insight` …）。
  final String kind;

  /// 作用域（`global` / 项目名 …）。
  final String scope;
  final String title;

  /// 提案正文：摘要行从它折叠出来。
  final String body;

  /// 这条提案来自哪段经历（可空）。
  final String sourceEpisodeId;

  /// 惊讶度（0..1，越高越「出乎意料」，也就是越值得学）。
  final double surprise;

  /// `pending` / `approved` / `rejected`。
  final String status;
  final int createdMs;

  bool get isPending => status == 'pending';

  /// 摘要：把正文压成单行（界面上只给两行，回车换行会把卡片撑爆）。
  String get summary => body.trim().replaceAll(RegExp(r'\s+'), ' ');

  /// 按 id 透传给 Rust 时用；id 为空说明这条 JSON 不可用。
  static MindProposal? fromJson(dynamic json) {
    if (json is! Map) {
      return null;
    }
    final id = _stringOf(json['id']).trim();
    if (id.isEmpty) {
      return null;
    }
    return MindProposal(
      id: id,
      kind: _stringOf(json['kind']),
      scope: _stringOf(json['scope']),
      title: _stringOf(json['title']),
      body: _stringOf(json['body']),
      sourceEpisodeId: _stringOf(json['sourceEpisodeId']),
      surprise: _doubleOf(json['surprise']),
      status: _stringOf(json['status']).isEmpty
          ? 'pending'
          : _stringOf(json['status']),
      createdMs: _intOf(json['createdMs']),
    );
  }
}

/// 认知图谱的界面侧接口（[MindGraphPane] 只认这个，测试注入假实现）。
abstract class MindGraphClient {
  /// 节点 / 边 / 提案体量。
  Future<MindStats> fetchStats();

  /// 向量覆盖率。
  Future<MindEmbedStats> fetchEmbedStats();

  /// 提案列表；[status] = `pending` / `approved` / `rejected` / `all`。
  Future<List<MindProposal>> listProposals({String status = 'pending'});

  /// 审批一条提案：`approve = true` 原子晋升为活跃节点，`false` 干净拒绝。
  Future<bool> reviewProposal(String id, {required bool approve});

  /// 回填 / 刷新向量索引，返回本次真正重新编码的节点数；`-1` = 失败。
  Future<int> reindexEmbeddings();

  /// 自举演进开关（默认 `false`，持久化在 `plugin_kv` 的 `ai` 命名空间）。
  Future<bool> getSelfBootstrapEnabled();

  Future<void> setSelfBootstrapEnabled(bool enabled);
}

/// 走原生桥的默认实现（同步 FFI 包一层 `Future`，接口保持可替换）。
class NativeMindGraphClient implements MindGraphClient {
  const NativeMindGraphClient();

  /// 最近一次 `reindexEmbeddings` 的失败原因（界面提示用；成功时为空）。
  static String lastReindexError = '';

  @override
  Future<MindStats> fetchStats() async {
    final json = _decodeMap(_callText0('lunac_mind_stats'));
    if (json == null) {
      return MindStats.unavailable;
    }
    return MindStats.fromJson(json);
  }

  @override
  Future<MindEmbedStats> fetchEmbedStats() async {
    final json = _decodeMap(_callText0('lunac_mind_embed_stats'));
    if (json == null) {
      return MindEmbedStats.unavailable;
    }
    return MindEmbedStats.fromJson(json);
  }

  @override
  Future<List<MindProposal>> listProposals({String status = 'pending'}) async {
    final json = _decodeMap(
      _callText1('lunac_mind_proposals_list', status.trim()),
    );
    if (json == null) {
      return const [];
    }
    final raw = json['proposals'];
    if (raw is! List) {
      return const [];
    }
    return [for (final item in raw) ?MindProposal.fromJson(item)];
  }

  @override
  Future<bool> reviewProposal(String id, {required bool approve}) async {
    final json = _decodeMap(
      _callReview('lunac_mind_proposal_review', id, approve),
    );
    if (json == null) {
      return false;
    }
    return json['ok'] == true;
  }

  @override
  Future<int> reindexEmbeddings() async {
    final json = _decodeMap(_callText0('lunac_mind_reindex_embeddings'));
    if (json == null) {
      lastReindexError = '当前环境没有原生桥';
      return -1;
    }
    if (json['ok'] != true) {
      lastReindexError = _stringOf(json['error']).isEmpty
          ? '重建向量索引失败'
          : _stringOf(json['error']);
      return -1;
    }
    lastReindexError = '';
    return _intOf(json['reindexed']);
  }

  @override
  Future<bool> getSelfBootstrapEnabled() async {
    final reply = readPluginKv(kMindPluginKvId, kSelfBootstrapKvKey);
    if (!reply.ok || !reply.found) {
      return false;
    }
    final value = reply.value;
    if (value is bool) {
      return value;
    }
    if (value is num) {
      return value != 0;
    }
    if (value is String) {
      return value.trim().toLowerCase() == 'true';
    }
    return false;
  }

  @override
  Future<void> setSelfBootstrapEnabled(bool enabled) async {
    writePluginKv(id: kMindPluginKvId, key: kSelfBootstrapKvKey, value: enabled);
  }
}

// ── C ABI 调用（形态与 `memory.dart` / `plugin_kv.dart` 一致）────────

typedef _Text0C = Pointer<Utf8> Function();
typedef _Text0Dart = Pointer<Utf8> Function();
typedef _Text1C = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _Text1Dart = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _ReviewC = Pointer<Utf8> Function(Pointer<Utf8>, Int32);
typedef _ReviewDart = Pointer<Utf8> Function(Pointer<Utf8>, int);
typedef _FreeC = Void Function(Pointer<Utf8>);
typedef _FreeDart = void Function(Pointer<Utf8>);

Map<String, dynamic>? _decodeMap(String? text) {
  if (text == null || text.isEmpty) {
    return null;
  }
  try {
    final decoded = jsonDecode(text);
    return decoded is Map<String, dynamic> ? decoded : null;
  } catch (_) {
    return null;
  }
}

/// 取出字符串结果并释放 Rust 侧那份内存。
String? _readAndFree(DynamicLibrary library, Pointer<Utf8>? raw) {
  if (raw == null || raw == nullptr) {
    return null;
  }
  try {
    return raw.toDartString();
  } finally {
    try {
      library.lookupFunction<_FreeC, _FreeDart>('lunac_free_string')(raw);
    } catch (_) {
      // 旧桥没有这个符号：漏一份也就是进程退出时随 DLL 一起收走。
    }
  }
}

String? _callText0(String symbol) {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  // 释放只在 `_readAndFree` 里做（那里同时负责 `lunac_free_string`），
  // 这里再 free 一次就是 double free。
  try {
    final raw = library.lookupFunction<_Text0C, _Text0Dart>(symbol)();
    return _readAndFree(library, raw);
  } catch (_) {
    return null;
  }
}

String? _callText1(String symbol, String argument) {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  Pointer<Utf8>? arg;
  try {
    arg = argument.toNativeUtf8();
    final raw = library.lookupFunction<_Text1C, _Text1Dart>(symbol)(arg);
    return _readAndFree(library, raw);
  } catch (_) {
    return null;
  } finally {
    if (arg != null) {
      malloc.free(arg);
    }
  }
}

String? _callReview(String symbol, String id, bool approve) {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  Pointer<Utf8>? arg;
  try {
    arg = id.toNativeUtf8();
    final raw = library
        .lookupFunction<_ReviewC, _ReviewDart>(symbol)(arg, approve ? 1 : 0);
    return _readAndFree(library, raw);
  } catch (_) {
    return null;
  } finally {
    if (arg != null) {
      malloc.free(arg);
    }
  }
}
