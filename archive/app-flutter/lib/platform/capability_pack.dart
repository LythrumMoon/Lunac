// 平台薄层：能力包（CapabilityPack，abi: 3）的列表 / 本地安装 / 卸载 / 镜像竞速。
//
// 四个 C ABI 在 `rust/src/lib.rs` 里已导出（本文件不改 Rust）：
//   · `lunac_packs_list()`            → `{ok,packs,error}`
//   · `lunac_pack_install_local(dir)` → `{ok,id,name,version,source,scope,target_dir,
//                                         nodes_mounted,edges_mounted,error}`
//   · `lunac_pack_uninstall(id)`      → `{ok,id,nodes_removed,edges_removed,dirs_removed,error}`
//   · `lunac_pack_race_mirrors(json)` → `{ok,results:[{url,latency_ms,ok}],error}`
//
// 字段名逐字取 `rust/src/capability_pack.rs`：`list_packs_json` 把整份
// `CapabilityPack` 序列化出来，再追加 `bucket`（`market` / `local`）与 `target_dir`，
// 所以这里全是 snake_case（与 `mind_graph.dart` 里提案那套 camelCase 不是一码事）。
//
// 边界（docs/flutter-migration.md §一）：路径 / 校验 / 图谱写入全在 Rust；本文件只做
// 「查符号 + 解析 JSON + 一句人话失败原因」。桥接库缺失（widget test 进程）时**不抛异常**：
// 列表返回空、操作返回 `ok = false` 的回执，界面照常画得出来。
import 'dart:convert';
import 'dart:ffi';

import 'package:ffi/ffi.dart';

import 'native_bridge.dart';

int _intOf(dynamic value) => value is num ? value.toInt() : 0;

String _stringOf(dynamic value) => value is String ? value : '';

/// 已安装的一个能力包（`lunac_packs_list` 的 `packs[]` 一项）。
class CapabilityPackEntry {
  const CapabilityPackEntry({
    required this.id,
    this.name = '',
    this.version = '',
    this.abi = 0,
    this.source = '',
    this.scope = '',
    this.bucket = '',
    this.targetDir = '',
    this.tools = 0,
    this.skills = 0,
    this.dependencies = 0,
  });

  final String id;
  final String name;
  final String version;

  /// 清单声明的 abi（必须是 3）。
  final int abi;

  /// `market`（市场安装）或 `foundry`（本地铸造 / 手写能力）。
  final String source;

  /// `ai` / `pet` / `global`。
  final String scope;

  /// 安装桶：`market`（`plugins/<id>`）或 `local`（`extensions/local/<id>`）。
  final String bucket;

  /// 盘上的绝对安装目录。
  final String targetDir;

  final int tools;
  final int skills;
  final int dependencies;

  bool get isMarket => bucket == 'market';

  /// 目录名兜底：清单里 `name` 可空，卡片标题不能空着。
  String get displayName => name.trim().isEmpty ? id : name.trim();

  /// 一个 id 为空的清单说明这条 JSON 不能用（卡片没有可卸载对象）。
  static CapabilityPackEntry? fromJson(dynamic json) {
    if (json is! Map) {
      return null;
    }
    final id = _stringOf(json['id']).trim();
    if (id.isEmpty) {
      return null;
    }
    final tools = json['tools'];
    final skills = json['skills'];
    final dependencies = json['dependencies'];
    return CapabilityPackEntry(
      id: id,
      name: _stringOf(json['name']),
      version: _stringOf(json['version']),
      abi: _intOf(json['abi']),
      source: _stringOf(json['source']),
      scope: _stringOf(json['scope']),
      bucket: _stringOf(json['bucket']),
      targetDir: _stringOf(json['target_dir']),
      tools: tools is List ? tools.length : 0,
      skills: skills is List ? skills.length : 0,
      dependencies: dependencies is List ? dependencies.length : 0,
    );
  }
}

/// 一次安装的回执（`lunac_pack_install_local`）。
///
/// 失败时 Rust 只回 `{ok:false,error}`，其余字段全空 —— 界面只看 [ok] / [error]。
class PackInstallReceipt {
  const PackInstallReceipt({
    required this.ok,
    this.id = '',
    this.name = '',
    this.version = '',
    this.source = '',
    this.scope = '',
    this.targetDir = '',
    this.dependenciesVerified = 0,
    this.nodesMounted = 0,
    this.edgesMounted = 0,
    this.error = '',
  });

  const PackInstallReceipt.failed(String reason)
    : ok = false,
      id = '',
      name = '',
      version = '',
      source = '',
      scope = '',
      targetDir = '',
      dependenciesVerified = 0,
      nodesMounted = 0,
      edgesMounted = 0,
      error = reason;

  final bool ok;
  final String id;
  final String name;
  final String version;
  final String source;
  final String scope;
  final String targetDir;
  final int dependenciesVerified;
  final int nodesMounted;
  final int edgesMounted;
  final String error;

  factory PackInstallReceipt.fromJson(Map<String, dynamic> json) => PackInstallReceipt(
    ok: json['ok'] == true,
    id: _stringOf(json['id']),
    name: _stringOf(json['name']),
    version: _stringOf(json['version']),
    source: _stringOf(json['source']),
    scope: _stringOf(json['scope']),
    targetDir: _stringOf(json['target_dir']),
    dependenciesVerified: _intOf(json['dependencies_verified']),
    nodesMounted: _intOf(json['nodes_mounted']),
    edgesMounted: _intOf(json['edges_mounted']),
    error: _stringOf(json['error']),
  );
}

/// 一次卸载的回执（`lunac_pack_uninstall`）。
class PackUninstallReceipt {
  const PackUninstallReceipt({
    required this.ok,
    this.id = '',
    this.nodesRemoved = 0,
    this.edgesRemoved = 0,
    this.dirsRemoved = const [],
    this.error = '',
  });

  const PackUninstallReceipt.failed(String reason)
    : ok = false,
      id = '',
      nodesRemoved = 0,
      edgesRemoved = 0,
      dirsRemoved = const [],
      error = reason;

  final bool ok;
  final String id;
  final int nodesRemoved;
  final int edgesRemoved;
  final List<String> dirsRemoved;
  final String error;

  factory PackUninstallReceipt.fromJson(Map<String, dynamic> json) {
    final dirs = json['dirs_removed'];
    return PackUninstallReceipt(
      ok: json['ok'] == true,
      id: _stringOf(json['id']),
      nodesRemoved: _intOf(json['nodes_removed']),
      edgesRemoved: _intOf(json['edges_removed']),
      dirsRemoved: dirs is List
          ? [for (final item in dirs) if (item is String) item]
          : const [],
      error: _stringOf(json['error']),
    );
  }
}

/// 一个镜像的探测结果（`lunac_pack_race_mirrors` 的 `results[]` 一项）。
class MirrorProbeResult {
  const MirrorProbeResult({
    required this.url,
    this.latencyMs = 0,
    this.ok = false,
  });

  final String url;
  final int latencyMs;

  /// `false` = 超时 / 非 2xx / 连不上（排在有结果的镜像之后）。
  final bool ok;

  static MirrorProbeResult? fromJson(dynamic json) {
    if (json is! Map) {
      return null;
    }
    final url = _stringOf(json['url']);
    if (url.isEmpty) {
      return null;
    }
    return MirrorProbeResult(
      url: url,
      latencyMs: _intOf(json['latency_ms']),
      ok: json['ok'] == true,
    );
  }
}

/// 能力包的界面侧接口（[CapabilityPackSection] 只认这个，测试注入假实现）。
abstract class CapabilityPackClient {
  /// 已安装的能力包（两个桶合并后按 id 排序）。
  Future<List<CapabilityPackEntry>> listPacks();

  /// 从本地目录原子安装；[dirPath] 是含 `capability-pack.json` 的包目录。
  Future<PackInstallReceipt> installLocalPack(String dirPath);

  /// 按 id 原子卸载：摘掉 `pack:<id>:` 前缀的全部节点 / 边并删除安装目录。
  Future<PackUninstallReceipt> uninstallPack(String packId);

  /// 多镜像竞速（3 秒/镜像有界并行 HEAD），最快且健康的排在最前。
  Future<List<MirrorProbeResult>> raceMirrors(List<String> urls);
}

/// 走原生桥的默认实现（同步 FFI 包一层 `Future`，接口保持可替换）。
class NativeCapabilityPackClient implements CapabilityPackClient {
  const NativeCapabilityPackClient();

  /// 约定：桥接不可用时一律「空列表 + 失败回执」，绝不抛异常。
  static const String _noBridge = '当前环境没有原生桥';

  @override
  Future<List<CapabilityPackEntry>> listPacks() async {
    final json = _decodeMap(_callText0('lunac_packs_list'));
    if (json == null || json['ok'] != true) {
      return const [];
    }
    final raw = json['packs'];
    if (raw is! List) {
      return const [];
    }
    return [for (final item in raw) ?CapabilityPackEntry.fromJson(item)];
  }

  @override
  Future<PackInstallReceipt> installLocalPack(String dirPath) async {
    final dir = dirPath.trim();
    if (dir.isEmpty) {
      return const PackInstallReceipt.failed('能力包目录不能为空');
    }
    final json = _decodeMap(_callText1('lunac_pack_install_local', dir));
    if (json == null) {
      return const PackInstallReceipt.failed(_noBridge);
    }
    final receipt = PackInstallReceipt.fromJson(json);
    if (!receipt.ok && receipt.error.isEmpty) {
      return const PackInstallReceipt.failed('安装失败');
    }
    return receipt;
  }

  @override
  Future<PackUninstallReceipt> uninstallPack(String packId) async {
    final id = packId.trim();
    if (id.isEmpty) {
      return const PackUninstallReceipt.failed('能力包 id 不能为空');
    }
    final json = _decodeMap(_callText1('lunac_pack_uninstall', id));
    if (json == null) {
      return const PackUninstallReceipt.failed(_noBridge);
    }
    final receipt = PackUninstallReceipt.fromJson(json);
    if (!receipt.ok && receipt.error.isEmpty) {
      return const PackUninstallReceipt.failed('卸载失败');
    }
    return receipt;
  }

  @override
  Future<List<MirrorProbeResult>> raceMirrors(List<String> urls) async {
    final cleaned = [
      for (final url in urls)
        if (url.trim().isNotEmpty) url.trim(),
    ];
    if (cleaned.isEmpty) {
      return const [];
    }
    final json = _decodeMap(
      _callText1('lunac_pack_race_mirrors', jsonEncode(cleaned)),
    );
    if (json == null || json['ok'] != true) {
      return const [];
    }
    final raw = json['results'];
    if (raw is! List) {
      return const [];
    }
    return [for (final item in raw) ?MirrorProbeResult.fromJson(item)];
  }
}

// ── C ABI 调用（形态与 `mind_graph.dart` / `plugin_kv.dart` 一致）───────

typedef _Text0C = Pointer<Utf8> Function();
typedef _Text0Dart = Pointer<Utf8> Function();
typedef _Text1C = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _Text1Dart = Pointer<Utf8> Function(Pointer<Utf8>);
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
