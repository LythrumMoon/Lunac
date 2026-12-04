// 平台薄层：插件市场（拉索引 / 安装 / 卸载 / 已装清单）。
//
// 边界：网络、sha256、zip 解压与路径校验全在 `rust/src/plugin_market.rs`；
// 本文件只负责数据形状与四个 C ABI。装法与 v1 完全一致：`<exe 根>/Modules/<id>/`。
//
// 线程：`fetchMarketIndexRaw` / `installMarketPluginRaw` 是**阻塞**的（走网络 + 解压），
// 调用方必须放进 `Isolate.run`；已装清单是本机扫目录（毫秒级），可以同步读。
import 'dart:convert';
import 'dart:ffi';
import 'dart:isolate';

import 'package:ffi/ffi.dart';

import 'file_preview.dart';
import 'native_bridge.dart';

// 字节数格式化只有一份实现（`forbidden.md` §62）：这里转出去，让原本从本文件
// 取 `formatByteSize` 的调用方（设置面板 / 单测）继续拿到同一个实现。
export 'file_preview.dart' show formatByteSize;

/// 市场索引里的一条（只描述「去哪下」）。
class MarketIndexEntry {
  const MarketIndexEntry({
    required this.id,
    required this.name,
    required this.description,
    required this.version,
    required this.url,
    required this.sha256,
    required this.icon,
    required this.homepage,
    required this.keywords,
  });

  final String id;
  final String name;
  final String description;
  final String version;
  final String url;
  final String sha256;
  final String icon;
  final String homepage;
  final List<String> keywords;

  static MarketIndexEntry? fromJson(Map<String, dynamic> json) {
    final id = json['id'];
    final url = json['url'];
    if (id is! String || id.isEmpty || url is! String || url.isEmpty) {
      return null;
    }
    return MarketIndexEntry(
      id: id,
      name: json['name'] is String ? json['name'] as String : id,
      description:
          json['description'] is String ? json['description'] as String : '',
      version: json['version'] is String ? json['version'] as String : '',
      url: url,
      sha256: json['sha256'] is String ? json['sha256'] as String : '',
      icon: json['icon'] is String ? json['icon'] as String : '',
      homepage: json['homepage'] is String ? json['homepage'] as String : '',
      keywords: [
        for (final k in (json['keywords'] as List? ?? const []))
          if (k is String) k,
      ],
    );
  }
}

/// 已装插件（含坏包：`valid == false` 时 `error` 非空）。
class InstalledPlugin {
  const InstalledPlugin({
    required this.id,
    required this.name,
    required this.description,
    required this.version,
    required this.icon,
    required this.homepage,
    required this.dir,
    required this.entryPath,
    required this.valid,
    required this.error,
    required this.deps,
    required this.permissions,
    this.hasSidecar = false,
    this.enabled = true,
  });

  final String id;
  final String name;
  final String description;
  final String version;
  final String icon;
  final String homepage;
  final String dir;
  final String entryPath;
  final bool valid;
  final String error;
  final int deps;
  final List<String> permissions;

  /// 清单声明了 `sidecar`（插件自带本机进程，可用任何语言写）。
  final bool hasSidecar;

  /// 用户是否启用（`config/plugins/state.json`）。停用后不开窗、不起 sidecar。
  final bool enabled;

  static InstalledPlugin? fromJson(Map<String, dynamic> json) {
    final id = json['id'];
    if (id is! String || id.isEmpty) {
      return null;
    }
    return InstalledPlugin(
      id: id,
      name: json['name'] is String ? json['name'] as String : id,
      description:
          json['description'] is String ? json['description'] as String : '',
      version: json['version'] is String ? json['version'] as String : '',
      icon: json['icon'] is String ? json['icon'] as String : '',
      homepage: json['homepage'] is String ? json['homepage'] as String : '',
      dir: json['dir'] is String ? json['dir'] as String : '',
      entryPath:
          json['entryPath'] is String ? json['entryPath'] as String : '',
      valid: json['valid'] == true,
      error: json['error'] is String ? json['error'] as String : '',
      deps: json['deps'] is int ? json['deps'] as int : 0,
      permissions: [
        for (final p in (json['permissions'] as List? ?? const []))
          if (p is String) p,
      ],
      hasSidecar: json['hasSidecar'] == true,
      // 老桥接不带这个键：缺省视为启用，行为与 v2 之前一致。
      enabled: json['enabled'] != false,
    );
  }
}

/// 已装插件快照（`dir` = 插件根绝对路径；桥接缺失时为 null）。
class MarketInstalled {
  const MarketInstalled({
    required this.entries,
    required this.dir,
    required this.error,
  });

  final List<InstalledPlugin> entries;
  final String dir;
  final String error;
}

/// 远端索引快照。
class MarketIndex {
  const MarketIndex({required this.entries, required this.error});

  final List<MarketIndexEntry> entries;
  final String error;

  /// 解析 FFI 返回的 JSON；`raw == null` = 桥接缺失。
  factory MarketIndex.fromRaw(String? raw) {
    if (raw == null) {
      return const MarketIndex(
        entries: [],
        error: '不可用（rust 桥接未加载）',
      );
    }
    return _decode(raw, (json) {
      return MarketIndex(
        entries: [
          for (final item in (json['entries'] as List? ?? const []))
            if (item is Map<String, dynamic>) ?MarketIndexEntry.fromJson(item),
        ],
        error: json['error'] is String ? json['error'] as String : '',
      );
    }, (reason) => MarketIndex(entries: const [], error: reason));
  }
}

/// 安装 / 卸载的结果。
class MarketActionResult {
  const MarketActionResult({required this.ok, required this.id, this.error = ''});

  final bool ok;
  final String id;
  final String error;

  factory MarketActionResult.fromRaw(String? raw, String fallbackId) {
    if (raw == null) {
      return const MarketActionResult(
        ok: false,
        id: '',
        error: '不可用（rust 桥接未加载）',
      );
    }
    return _decode(
      raw,
      (json) => MarketActionResult(
        ok: json['ok'] == true,
        id: json['id'] is String ? json['id'] as String : fallbackId,
        error: json['error'] is String ? json['error'] as String : '',
      ),
      (reason) => MarketActionResult(ok: false, id: fallbackId, error: reason),
    );
  }
}

/// 当前这次安装的进度快照（`lunac_market_install_state`）。
///
/// 字段与 v1 `InstallState` 同名同义：`kind` 区分「包本体 / 补依赖」，`url` 用来把进度
/// 挂回市场里对应的那一行，`paused` / `resumable` 决定按钮写「暂停」还是「继续下载」。
class MarketInstallState {
  const MarketInstallState({
    this.busy = false,
    this.active = false,
    this.kind = '',
    this.id = '',
    this.url = '',
    this.phase = '',
    this.downloaded = 0,
    this.total = 0,
    this.paused = false,
    this.resumable = false,
    this.index = 0,
    this.count = 0,
  });

  final bool busy;
  final bool active;
  final String kind;
  final String id;
  final String url;
  final String phase;
  final int downloaded;
  final int total;
  final bool paused;
  final bool resumable;
  final int index;
  final int count;

  /// 0..1；总长未知（服务端没给 Content-Length）时返回 null。
  double? get fraction => total > 0 ? (downloaded / total).clamp(0.0, 1.0) : null;

  factory MarketInstallState.fromRaw(String? raw) {
    if (raw == null) {
      return const MarketInstallState();
    }
    return _decode(raw, (json) {
      final state = json['state'];
      final map = state is Map<String, dynamic> ? state : const <String, dynamic>{};
      int intOf(String key) => map[key] is int ? map[key] as int : 0;
      return MarketInstallState(
        busy: json['busy'] == true,
        active: map['active'] == true,
        kind: map['kind'] is String ? map['kind'] as String : '',
        id: map['id'] is String ? map['id'] as String : '',
        url: map['url'] is String ? map['url'] as String : '',
        phase: map['phase'] is String ? map['phase'] as String : '',
        downloaded: intOf('downloaded'),
        total: intOf('total'),
        paused: map['paused'] == true,
        resumable: map['resumable'] == true,
        index: intOf('index'),
        count: intOf('count'),
      );
    }, (reason) => const MarketInstallState());
  }
}

/// 磁盘上还没下完的断点（`temp/downloads/*.part`）。
class MarketPendingDownload {
  const MarketPendingDownload({
    required this.url,
    required this.id,
    required this.downloaded,
    required this.total,
  });

  final String url;
  final String id;
  final int downloaded;
  final int total;

  double? get fraction => total > 0 ? (downloaded / total).clamp(0.0, 1.0) : null;

  static MarketPendingDownload? fromJson(Map<String, dynamic> json) {
    final url = json['url'];
    if (url is! String || url.isEmpty) {
      return null;
    }
    int intOf(String key) => json[key] is int ? json[key] as int : 0;
    return MarketPendingDownload(
      url: url,
      id: json['id'] is String ? json['id'] as String : '',
      downloaded: intOf('downloaded'),
      total: intOf('total'),
    );
  }
}

/// 市场源配置（`config/plugins/registry.json`）。
class MarketRegistryConfig {
  const MarketRegistryConfig({
    this.indexUrl = '',
    this.mirrorPrefixes = const [],
    this.builtinPrefixes = true,
    this.jsdelivrFallback = true,
    this.ok = true,
    this.error = '',
  });

  final String indexUrl;
  final List<String> mirrorPrefixes;
  final bool builtinPrefixes;
  final bool jsdelivrFallback;
  final bool ok;
  final String error;

  factory MarketRegistryConfig.fromJson(Map<String, dynamic> json) {
    final cfg = json['config'];
    final map = cfg is Map<String, dynamic> ? cfg : json;
    return MarketRegistryConfig(
      indexUrl: map['indexUrl'] is String ? map['indexUrl'] as String : '',
      mirrorPrefixes: [
        for (final p in (map['mirrorPrefixes'] as List? ?? const []))
          if (p is String) p,
      ],
      builtinPrefixes: map['builtinPrefixes'] != false,
      jsdelivrFallback: map['jsdelivrFallback'] != false,
      ok: json['ok'] != false,
      error: json['error'] is String ? json['error'] as String : '',
    );
  }
}

/// 插件窗口的打开回执（`ok` + 实际 url / port / error）。
class PluginHostOpenResult {
  const PluginHostOpenResult({
    required this.ok,
    this.id = '',
    this.mode = '',
    this.url = '',
    this.bridge = '',
    this.port,
    this.error = '',
  });

  final bool ok;
  final String id;
  final String mode;
  final String url;
  final String bridge;
  final int? port;
  final String error;

  static const PluginHostOpenResult unavailable = PluginHostOpenResult(
    ok: false,
    error: '不可用（rust 桥接未加载）',
  );

  factory PluginHostOpenResult.fromRaw(String? raw) {
    if (raw == null) {
      return unavailable;
    }
    return _decode(
      raw,
      (json) => PluginHostOpenResult(
        ok: json['ok'] == true,
        id: json['id'] is String ? json['id'] as String : '',
        mode: json['mode'] is String ? json['mode'] as String : '',
        url: json['url'] is String ? json['url'] as String : '',
        bridge: json['bridge'] is String ? json['bridge'] as String : '',
        port: json['port'] is int ? json['port'] as int : null,
        error: json['error'] is String ? json['error'] as String : '',
      ),
      (reason) => PluginHostOpenResult(ok: false, error: reason),
    );
  }
}

/// 开窗入口：返回结构化回执（失败时 `error` 是人话，界面直接显示）。
PluginHostOpenResult openPluginHost(String id) =>
    PluginHostOpenResult.fromRaw(openPluginHostRaw(id));

/// 读市场源配置。桥接缺失时 `ok = false` 且带原因。
MarketRegistryConfig readMarketRegistry() {
  final raw = readMarketRegistryRaw();
  if (raw == null) {
    return const MarketRegistryConfig(ok: false, error: '不可用（rust 桥接未加载）');
  }
  return _decode(
    raw,
    MarketRegistryConfig.fromJson,
    (reason) => MarketRegistryConfig(ok: false, error: reason),
  );
}

T _decode<T>(String raw, T Function(Map<String, dynamic>) build, T Function(String) fail) {
  try {
    final value = jsonDecode(raw);
    if (value is! Map<String, dynamic>) {
      return fail('返回格式不对');
    }
    return build(value);
  } catch (e) {
    return fail('返回不是合法 JSON：$e');
  }
}

typedef _String0C = Pointer<Utf8> Function();
typedef _String0Dart = Pointer<Utf8> Function();
typedef _String2C = Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _String2Dart = Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _TextStringC = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _TextStringDart = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _FreeC = Void Function(Pointer<Utf8>);
typedef _FreeDart = void Function(Pointer<Utf8>);
typedef _Int1C = Pointer<Utf8> Function(Int32);
typedef _Int1Dart = Pointer<Utf8> Function(int);
typedef _String1IntC = Pointer<Utf8> Function(Pointer<Utf8>, Int32);
typedef _String1IntDart = Pointer<Utf8> Function(Pointer<Utf8>, int);

/// 已装插件（本机扫描；桥接缺失返回 null）。
MarketInstalled? readInstalledPlugins() {
  final raw = _callString0('lunac_market_installed');
  if (raw == null) {
    return null;
  }
  return _decode(
    raw,
    (json) => MarketInstalled(
      entries: [
        for (final item in (json['entries'] as List? ?? const []))
          if (item is Map<String, dynamic>) ?InstalledPlugin.fromJson(item),
      ],
      dir: json['dir'] is String ? json['dir'] as String : '',
      error: json['error'] is String ? json['error'] as String : '',
    ),
    (reason) => MarketInstalled(entries: const [], dir: '', error: reason),
  );
}

/// 远端索引的原始 JSON（**阻塞网络**，调用方放进后台 isolate）。
String? fetchMarketIndexRaw() => _callString0('lunac_market_index');

/// 安装的原始 JSON（**阻塞网络 + 解压**，调用方放进后台 isolate）。
String? installMarketPluginRaw(String url, String sha256) =>
    _callString2('lunac_market_install', url, sha256);

/// 按 id 装市场里的一个插件（**阻塞：拉索引 + 下载 + 解压**，调用方放进后台 isolate）。
///
/// 面板用它做「一键装引擎」：`ocr` / `convert` / `pet` 这类插件的全部内容就是
/// 市场索引里的一个包 + 包清单里的依赖，宿主不需要认插件名（下面那句 `mirrors`
/// 是索引里作者声明的国内直连镜像，Rust 侧 `candidate_urls` 会按主地址 → 镜像 →
/// GitHub 加速前缀的顺序逐个试）。
///
/// 返回与 `installMarketPlugin` 同形的 `{ok, id, error}` 原始 JSON；找不到条目时
/// 返回一条人话原因（而不是抛异常）。
String? installMarketPluginByIdRaw(String pluginId) {
  final id = pluginId.trim();
  if (id.isEmpty) {
    return null;
  }
  final index = MarketIndex.fromRaw(fetchMarketIndexRaw());
  if (index.error.isNotEmpty) {
    return _actionJson(ok: false, id: id, error: index.error);
  }
  MarketIndexEntry? match;
  for (final entry in index.entries) {
    if (entry.id == id) {
      match = entry;
      break;
    }
  }
  if (match == null) {
    return _actionJson(
      ok: false,
      id: id,
      error: '市场索引里没有 $id（可能还没发布，检查网络或市场源）',
    );
  }
  // 包本体走 `lunac_market_install(url, sha256)`：C ABI 没有 mirrors 参数，
  // 镜像/加速由 Rust 侧 `candidate_urls` 自动兜底（主地址 → GitHub 直连前缀）；
  // 包清单里依赖各自的 `mirrors` 与 `sha256` 在解压后由 Rust 逐条走同一张候选表。
  final raw = installMarketPluginRaw(match.url, match.sha256);
  if (raw == null) {
    return _actionJson(ok: false, id: id, error: '不可用（rust 桥接未加载）');
  }
  return raw;
}

/// 手拼一份 `{ok, id, error}`（与 Rust 侧回执同形，调用方只解析一次）。
String _actionJson({
  required bool ok,
  required String id,
  String error = '',
}) => jsonEncode({'ok': ok, 'id': id, 'error': error});

/// 上面那条的**后台版**：面板的「一键装引擎」直接 await 它。
///
/// 闭包建在**顶层函数**里，只捕获一个 id 字符串 —— 面板 State 里的 `Timer` /
/// `FocusNode` 不会跟着进 isolate（`test/isolate_capture_test.dart` 守这条纪律）。
Future<String?> installMarketPluginByIdInBackground(String pluginId) =>
    Isolate.run(() => installMarketPluginByIdRaw(pluginId));

/// 按 id 装市场插件的进度文字（给面板的一行状态用）：阶段 + 百分比。
///
/// 只读快照，不阻塞；`state.active == false` 返回 null（没在装）。
String? marketInstallProgressText(MarketInstallState state) {
  if (!state.active) {
    return null;
  }
  const phases = {
    'download': '下载中',
    'verify': '校验中',
    'extract': '解压中',
    'deps': '装引擎文件',
  };
  final phase = phases[state.phase] ?? '安装中';
  final fraction = state.fraction;
  final percent = fraction == null ? '' : ' ${(fraction * 100).round()}%';
  final step = state.count > 0 ? ' (${state.index}/${state.count})' : '';
  final size = state.total > 0
      ? ' ${formatByteSize(state.downloaded)}/${formatByteSize(state.total)}'
      : '';
  return '$phase$percent$step$size';
}

/// 卸载的原始 JSON（本机删目录，毫秒级；仍放在后台 isolate 里跑以免大目录卡界面）。
String? uninstallMarketPluginRaw(String id) =>
    _callString1('lunac_market_uninstall', id);

/// 当前安装进度（不阻塞，可高频轮询；桥接缺失 = 全部默认值）。
MarketInstallState readMarketInstallState() =>
    MarketInstallState.fromRaw(_callString0('lunac_market_install_state'));

/// 磁盘上还没下完的断点（不阻塞）。null = 桥接缺失。
List<MarketPendingDownload>? readMarketPendingDownloads() {
  final raw = _callString0('lunac_market_pending_downloads');
  if (raw == null) {
    return null;
  }
  return _decode(
    raw,
    (json) => [
      for (final item in (json['entries'] as List? ?? const []))
        if (item is Map<String, dynamic>) ?MarketPendingDownload.fromJson(item),
    ],
    (reason) => const <MarketPendingDownload>[],
  );
}

/// 暂停 / 继续当前这次下载（只置标志，不阻塞）。
bool pauseMarketInstall(bool paused) =>
    _callInt1('lunac_market_install_pause', paused ? 1 : 0) != null;

/// 取消当前这次依赖下载（删断点，下一次安装从头来）。
bool cancelMarketDependency() =>
    _callString0('lunac_market_cancel_dependency') != null;

/// 给已装插件补装清单里的依赖（**阻塞网络**，调用方放进后台 isolate）。
String? installMarketDependenciesRaw(String id) =>
    _callString1('lunac_market_install_deps', id);

/// 启用 / 停用已装插件（停用会立刻收掉它的 sidecar、构建与窗口）。
///
/// 返回原始 JSON `{ok, id, enabled, error}`；桥接缺失返回 null。
String? setPluginEnabledRaw(String id, bool enabled) =>
    _callString1Int('lunac_market_set_enabled', id, enabled ? 1 : 0);

/// 从本地路径安装插件（目录或 `.zip`，**阻塞**：解压 + 依赖下载）。
String? installLocalPluginRaw(String path) =>
    _callString1('lunac_market_install_local', path);

/// 读市场源配置（`indexUrl` / `mirrorPrefixes` …）。
String? readMarketRegistryRaw() => _callString0('lunac_market_registry_get');

/// 写市场源配置（JSON 字符串；校验失败不落盘）。
String? writeMarketRegistryRaw(String json) =>
    _callString1('lunac_market_registry_set', json);

/// 打开插件窗口（`webview-local` / `webview-url` / `native-window`）。
///
/// 返回原始 JSON `{ok, id, mode, url, port, bridge, error}`。
String? openPluginHostRaw(String id) => _callString1('lunac_plugin_host_open', id);

/// 关掉一个插件窗口（幂等）。返回原始 JSON `{ok, id, closed}`。
String? closePluginHostRaw(String id) =>
    _callString1('lunac_plugin_host_close', id);

/// 关掉全部插件窗口（退出应用前调）。
bool closeAllPluginHosts() {
  final library = openLunacNative().library;
  if (library == null) {
    return false;
  }
  try {
    final call = library.lookupFunction<Void Function(), void Function()>(
      'lunac_plugin_host_close_all',
    );
    call();
    return true;
  } catch (_) {
    return false;
  }
}

/// 当前开着的插件窗口列表（原始 JSON）。
String? listPluginHostsRaw() => _callString0('lunac_plugin_host_list');

String? _callString0(String symbol) {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  Pointer<Utf8>? raw;
  try {
    raw = library.lookupFunction<_String0C, _String0Dart>(symbol)();
    if (raw == nullptr) {
      return null;
    }
    return raw.toDartString();
  } catch (_) {
    return null;
  } finally {
    _free(library, raw);
  }
}

String? _callInt1(String symbol, int value) {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  Pointer<Utf8>? raw;
  try {
    raw = library.lookupFunction<_Int1C, _Int1Dart>(symbol)(value);
    if (raw == nullptr) {
      return null;
    }
    return raw.toDartString();
  } catch (_) {
    return null;
  } finally {
    _free(library, raw);
  }
}

/// `(String, int32) → char*`（启用 / 停用）。
String? _callString1Int(String symbol, String a, int value) {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  Pointer<Utf8>? arg;
  Pointer<Utf8>? raw;
  try {
    final call = library.lookupFunction<_String1IntC, _String1IntDart>(symbol);
    arg = a.toNativeUtf8();
    raw = call(arg, value);
    if (raw == nullptr) {
      return null;
    }
    return raw.toDartString();
  } catch (_) {
    return null;
  } finally {
    if (arg != null) {
      malloc.free(arg);
    }
    _free(library, raw);
  }
}

String? _callString1(String symbol, String a) {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  Pointer<Utf8>? arg;
  Pointer<Utf8>? raw;
  try {
    final call = library.lookupFunction<_TextStringC, _TextStringDart>(symbol);
    arg = a.toNativeUtf8();
    raw = call(arg);
    if (raw == nullptr) {
      return null;
    }
    return raw.toDartString();
  } catch (_) {
    return null;
  } finally {
    if (arg != null) {
      malloc.free(arg);
    }
    _free(library, raw);
  }
}

String? _callString2(String symbol, String a, String b) {
  final library = openLunacNative().library;
  if (library == null) {
    return null;
  }
  Pointer<Utf8>? argA;
  Pointer<Utf8>? argB;
  Pointer<Utf8>? raw;
  try {
    final call = library.lookupFunction<_String2C, _String2Dart>(symbol);
    argA = a.toNativeUtf8();
    argB = b.toNativeUtf8();
    raw = call(argA, argB);
    if (raw == nullptr) {
      return null;
    }
    return raw.toDartString();
  } catch (_) {
    return null;
  } finally {
    if (argA != null) {
      malloc.free(argA);
    }
    if (argB != null) {
      malloc.free(argB);
    }
    _free(library, raw);
  }
}

void _free(DynamicLibrary library, Pointer<Utf8>? pointer) {
  if (pointer == null || pointer == nullptr) {
    return;
  }
  try {
    library.lookupFunction<_FreeC, _FreeDart>('lunac_free_string')(pointer);
  } catch (_) {
    // 符号缺失时忽略。
  }
}

// ── 安装进度的显示口径（纯函数，单测直接打）──────────────────────────

/// `0.3712` → `37%`；总数未知（null）时给空串 —— 不编造百分比。
String percentText(double? fraction) =>
    fraction == null ? '' : '${(fraction * 100).floor()}%';

/// 字节数的人话（1024 进制）。实现已统一到 [formatByteSize]（`forbidden.md` §62）。
String formatByteSizeCompat(int bytes) => formatByteSize(bytes);

/// URL 最后一段（包本体阶段还没有插件 id，用它当人话标识）。
String urlTail(String url) {
  final cut = url.split(RegExp(r'[?#]')).first;
  final parts = cut.split('/');
  return parts.isEmpty || parts.last.isEmpty ? url : parts.last;
}
