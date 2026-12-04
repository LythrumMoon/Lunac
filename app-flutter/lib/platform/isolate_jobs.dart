// 阻塞型平台调用的隔离线程封装（**只在这里创建 `Isolate.run` 的闭包**）。
//
// 为什么必须集中在顶层函数里：
//   Dart 在**实例方法**内创建闭包时，闭包上下文会把 `this` 一起捕获。把这种闭包
//   交给 `Isolate.run` 时，只要宿主对象里有任何不可发送的字段（`Timer` / `FocusNode`
//   / `StreamController` …）就会抛：
//     `Invalid argument(s): Illegal argument in isolate message:
//      object is unsendable - Class: _Timer@…`
//   2026-11-22 实测：`settings_panel._uninstallMarket` 的闭包捕获了
//   `_SettingsPanelState`（含 `_indexTimer`），卸载插件时直接报这条错。
//
// 纪律：**`lib/search/` 里的 UI 代码不许直接调用 `Isolate.run`**，一律走本文件的
// 顶层 helper（`test/isolate_capture_test.dart` 会静态检查这条规则）。
import 'dart:isolate';

import 'auto_start.dart';
import 'change_review.dart';
import 'plugin_market.dart';
import 'plugin_toolchain.dart';
import 'proxy.dart';
import 'skills_admin.dart';

/// 拉插件市场索引（阻塞：走网络）。
Future<String?> fetchMarketIndexInBackground() => Isolate.run(fetchMarketIndexRaw);

/// 下载并安装 / 更新一份插件包（阻塞：网络 + 解压）。
Future<String?> installMarketPluginInBackground(String url, String sha256) =>
    Isolate.run(() => installMarketPluginRaw(url, sha256));

/// 给已装插件补装依赖。
Future<String?> installMarketDependenciesInBackground(String id) =>
    Isolate.run(() => installMarketDependenciesRaw(id));

/// 卸载插件（删目录）。
Future<String?> uninstallMarketPluginInBackground(String id) =>
    Isolate.run(() => uninstallMarketPluginRaw(id));

/// 从本地目录或 `.zip` 安装插件（阻塞：解压 + 依赖下载）。
Future<String?> installLocalPluginInBackground(String path) =>
    Isolate.run(() => installLocalPluginRaw(path));

/// 从 URL 安装技能（阻塞：网络 + 落盘）。
Future<SkillResult> installSkillInBackground({
  required String key,
  required String url,
  String sha256 = '',
  bool overwrite = false,
  bool acceptScan = false,
  bool acceptPermissions = false,
}) => Isolate.run(
  () => installSkillFromUrl(
    key: key,
    url: url,
    sha256: sha256,
    overwrite: overwrite,
    acceptScan: acceptScan,
    acceptPermissions: acceptPermissions,
  ),
);

/// 下载并安装插件开发工具链。
Future<ToolchainInstallResult> installToolchainInBackground(String plugin) =>
    Isolate.run(() => installToolchain(plugin));

/// 跑插件的 `dev.build`。
Future<ToolchainBuildResult> buildToolchainInBackground(String plugin) =>
    Isolate.run(() => buildToolchain(plugin));

/// 写开机自启（可能弹一次 UAC，阻塞）。
Future<String?> setAutoStartInBackground(bool enable) =>
    Isolate.run(() => setAutoStart(enable));

/// 启动代理引擎（阻塞：解析订阅 + 起监听线程）。
///
/// `startLocalProxy` 要在 Rust 侧解析整份订阅（可能是几千行 YAML / 上百条链接）
/// 并起监听，最长会卡住数百毫秒；放在 UI isolate 上就是面板卡死、动画掉帧。
/// 这里只传**一个 JSON 字符串**进出，闭包不捕获任何 UI 对象（见文件头注释）。
Future<LocalProxyReply> startLocalProxyInBackground({
  List<String> links = const [],
  String subscription = '',
  int port = 7890,
  int active = 0,
  List<String> rules = const [],
  String mode = 'rule',
  String ruleMode = 'blacklist',
  List<String> ruleDomains = const [],
}) async {
  final payload = buildLocalStartPayload(
    links: links,
    subscription: subscription,
    port: port,
    active: active,
    rules: rules,
    mode: mode,
    ruleMode: ruleMode,
    ruleDomains: ruleDomains,
  );
  final raw = await Isolate.run(() => startLocalProxyRaw(payload));
  if (raw.isEmpty) {
    return const LocalProxyReply(ok: false, error: '引擎不可用（rust 桥接未加载）');
  }
  return LocalProxyReply.parse(raw);
}

/// 节点时延探测（阻塞：要真的 TCP 连一次节点）。
///
/// 同一条纪律：节点不通时要等满超时，绝不能卡在 UI isolate 上。
Future<ProxyDelayReply> probeLocalProxyDelayInBackground(int index) async {
  final raw = await Isolate.run(() => probeLocalProxyDelayRaw(index));
  if (raw.isEmpty) {
    return const ProxyDelayReply(ok: false, error: '引擎不可用（rust 桥接未加载）');
  }
  return ProxyDelayReply.parse(raw);
}

/// 出口地区探测（阻塞：经节点请求一次 ipinfo）。
Future<ProxyExitReply> probeExitCountryInBackground() async {
  final raw = await Isolate.run(probeExitCountryRaw);
  if (raw.isEmpty) {
    return const ProxyExitReply(ok: false, error: '引擎不可用（rust 桥接未加载）');
  }
  return ProxyExitReply.parse(raw);
}

/// 拉取远程订阅（阻塞：HTTP(S) 网络请求，最长 20 秒）。
///
/// 返回 `{ok, error, text}`。只传 URL 字符串进出，不捕获任何 UI 对象。
Future<Map<String, dynamic>> fetchSubscriptionInBackground(String url) =>
    Isolate.run(() => fetchSubscription(url));

/// 读一个文件的改动 diff（**阻塞**：Rust FFI 要扫快照仓 + 逐行算差异）。
///
/// 用户 2026-11-22：点左侧树里被 AI 改过的文件，大文件算 diff 会把整窗冻住
/// 一两秒。这里只传一个路径字符串进出，闭包建在顶层函数里（不捕获 `this`）。
Future<ChangeDiff?> readChangeDiffInBackground(String path) =>
    Isolate.run(() => readChangeDiff(path));

// ── Windows TUN 模式 ────────────────────────────────────────────────

/// 读 TUN 状态（很快，但底层要查一次注册表 / 文件系统，仍放到后台）。
Future<ProxyTunStatus?> readTunStatusInBackground() async {
  final raw = await Isolate.run(readTunStatusRaw);
  if (raw.isEmpty) {
    return null;
  }
  return ProxyTunStatus.parse(raw);
}

/// 装 `wintun.dll`（**阻塞：下载 + 校验 + 解包，最长 30 秒**）。
///
/// 必须在后台跑：这是整条代理链里最慢的一次网络操作，放 UI isolate 上窗口会假死。
Future<ProxyTunReply> installTunDriverInBackground() async {
  final raw = await Isolate.run(installTunDriverRaw);
  if (raw.isEmpty) {
    return const ProxyTunReply(ok: false, error: '引擎不可用（rust 桥接未加载）');
  }
  return ProxyTunReply.parse(raw);
}

/// 开 TUN（阻塞：建虚拟网卡 + 装路由，需要管理员）。
Future<ProxyTunReply> startTunInBackground() async {
  final raw = await Isolate.run(startTunRaw);
  if (raw.isEmpty) {
    return const ProxyTunReply(ok: false, error: '引擎不可用（rust 桥接未加载）');
  }
  return ProxyTunReply.parse(raw);
}

/// 关 TUN（阻塞：要拆路由并等线程收尾）。
Future<ProxyTunReply> stopTunInBackground() async {
  final raw = await Isolate.run(stopTunRaw);
  if (raw.isEmpty) {
    return const ProxyTunReply(ok: false, error: '引擎不可用（rust 桥接未加载）');
  }
  return ProxyTunReply.parse(raw);
}
