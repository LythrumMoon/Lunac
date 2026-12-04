// 设置面板（v1 `app/src/plugins/builtin/settings.ts` 的 Flutter 版）。
//
// 版式自 M5v 起按 v1 当前形态对齐：左侧分类抽屉（宽 30%）+ 右侧单分类内容，
// 分类与分区标题逐字取 v1 i18n（常规 / 风格 / AI / 搜索 / 插件；没有「关于」——
// 版本与更新检查在 v1 里就在「常规」分区），分区标题是主题色浅底 + 左侧 3px 色条，
// 行是扁平 `label + 控件` 的一行（不再是 v2 早期的卡片块）。
//
// 边界（docs/flutter-migration.md §一）：
//   · 所有读写都走平台薄层（`platform/settings.dart` / `platform/agent.dart` /
//     `platform/index_status.dart` / `platform/hotkey.dart`），本文件只做界面与交互，
//     不出现 FFI；唯一的直接联网是「测试连通」（v1 也有这个按钮）。
//   · 风格分区：点主题包立即切换（运行时色板 + config/appearance.json）；自定义配色
//     用 v1 同款取色器（hex 输入 + 饱和度-明度方块 + 色相条 + 8 个预设色 + 跟随主题），
//     背景图可选图 / 清空并调四个滑块；AI 分区是 v1 精简后的四项
//     （提供商 / 模型 / 接口地址 / API 密钥），vision 恒开。
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../platform/appearance.dart';
import '../platform/app_window.dart';
import '../platform/auto_start.dart';
import '../platform/capability_pack.dart';
import '../platform/hotkey.dart';
import '../platform/index_status.dart';
import '../platform/isolate_jobs.dart';
import '../platform/plugin_market.dart';
import '../platform/plugin_window.dart';
import '../platform/settings.dart';
import '../platform/shell_actions.dart';
import '../platform/updater.dart';
import '../theme.dart';
import '../widgets/lunac_controls.dart';
import 'settings/capability_pack_section.dart';
import 'folder_picker.dart';

// 三个分区与独立小组件拆进 `settings/` 的 part 文件（同一库，私有符号仍然互通，
// 外部 `import 'package:lunac/search/settings_panel.dart'` 的调用方零改动）：
//   · `settings_appearance_pane.dart` 风格分区（主题 / 背景 / 取色器）；
//   · `settings_plugins_pane.dart` 插件市场列表；
//   · `settings_widgets.dart` 市场行、次级按钮、AI 下拉、v1 开关等小组件。
part 'settings/settings_appearance_pane.dart';
part 'settings/settings_plugins_pane.dart';
part 'settings/settings_widgets.dart';

/// 设置面板：搜索栏右侧圆钮 / 「设置」结果项打开。
///
/// 与详细搜索大界面同高（640 档），Esc / 左上角返回关闭。
class SettingsPanel extends StatefulWidget {
  const SettingsPanel({
    super.key,
    required this.onClose,
    this.onEngineChanged,
    this.onDrag,
    this.onOpenPlugin,
    this.capabilityPackClient,
  });

  /// 关闭面板（Esc / 返回按钮）。
  final VoidCallback onClose;

  /// 默认引擎切换成功（主界面据此重算 Web 搜索行）。
  final VoidCallback? onEngineChanged;

  /// 标题栏区域的拖动 = 移动窗口。
  ///
  /// 设置面板独占整窗时搜索栏（原本的唯一拖拽区）已隐藏，所以必须由面板标题栏
  /// 接过这条通道；null 时走平台默认的 `startWindowDrag`（单测可注入以断言命中）。
  final Future<void> Function()? onDrag;

  /// 「内置插件」行的「打开」：交给主界面走它自己的打开通路
  /// （`_openChat` / `_openPet` / `_openTranslate` …）。
  ///
  /// CMD-052A：内置插件没有安装目录、没有 sidecar，也谈不上「卸载」，
  /// 所以这一行的按钮只有一个「打开」，由主界面决定打开哪个面板。
  final ValueChanged<String>? onOpenPlugin;

  /// 「能力包」段的数据来源（CMD-115；测试注入，生产走原生桥）。
  ///
  /// null ⇒ [CapabilityPackSection] 自己用 `NativeCapabilityPackClient`；
  /// 桥接未加载时客户端自身保证「空列表 + 失败回执」，不抛异常。
  final CapabilityPackClient? capabilityPackClient;

  @override
  State<SettingsPanel> createState() => _SettingsPanelState();
}

/// 设置侧边栏的分类（常规 / 风格 / 搜索 / 插件）。
///
/// CMD-059：v1 的「AI」栏整栏搬进了 AI 插件自己的 `AiSettingsPanel`
/// （对话面板「AI 设置」），设置面板不再保留这一栏 —— 一个入口比两个好。
const List<({String id, String label})> _settingsCategories = [
  (id: 'general', label: '常规'),
  (id: 'appearance', label: '风格'),
  (id: 'search', label: '搜索'),
  (id: 'plugins', label: '插件'),
];

/// 取色器的预设色板（逐字取 v1 `settings.ts::colorPickerHtml`）。
const List<String> _appearancePresets = [
  '#cfc8bb',
  '#3a7bd5',
  '#5b9a68',
  '#c9a227',
  '#c05555',
  '#8e6fc0',
  '#3f9a9a',
  '#d07aa0',
];

class _SettingsPanelState extends State<SettingsPanel> {
  late String _engine = webEngineName();

  /// 下拉里选中的引擎（还没点「保存」）；null = 与 _engine 一致。
  /// v1 的搜索分区就是「选择 + 保存」，不是即点即生效。
  String? _pendingEngine;
  String? _engineMessage;
  bool _engineError = false;

  final String? _dataDir = dataDirectory();

  /// 当前分类（点侧边栏切换；面板重开回到「通用」，与 v1 的
  /// `activeSettingsCategory` 缺省值一致）。
  String _category = 'general';

  /// 面板自己的焦点节点：录制热键时必须保证按键先到面板（否则会被页面级 Focus 截走）。
  late final FocusNode _panelFocus = FocusNode(
    debugLabel: 'settings-panel',
    onKeyEvent: _onKey,
  );

  // ── 通用：唤醒热键（录制 → Rust 换注册 → 写 config/hotkey.json）──
  String _hotkey = readHotkeyCombo();
  bool _recordingHotkey = false;
  String? _hotkeyMessage;
  bool _hotkeyError = false;

  // ── 通用：开机自启（Rust 侧注册表 + 计划任务双机制，可能弹 UAC）──
  AutoStartInfo? _autoStart = readAutoStart();
  bool _autoStartBusy = false;
  String? _autoStartMessage;
  bool _autoStartError = false;

  // ── 关于：更新检查 + 下载 / 静默安装 ──
  UpdateCheck? _update;
  bool _checkingUpdate = false;
  // ── 常规：自动更新（v1 2026-10-05 合并后的单开关，默认开）──
  bool _updateAuto = readUpdateConfig().enabled;
  String? _updateAutoMessage;
  bool _updateAutoError = false;

  // ── 关于：安装流程状态（下载进度 / 二次确认 / 失败原因）──
  bool _installing = false;
  double? _installProgress;
  String? _installMessage;
  bool _installError = false;
  bool _confirmInstall = false;
  Timer? _confirmInstallTimer;

  // ── 风格：主题包 + 自定义配色（config/appearance.json）──
  final List<ThemePackage>? _themes = readThemes();
  AppearanceConfig _appearance = readAppearanceConfig();

  /// 当前生效的主题 id（点泡泡框即写盘 + 应用）。
  late String _appearanceTheme = _appearance.themeId;
  String? _appearanceMessage;
  bool _appearanceError = false;

  late final TextEditingController _baseColor = TextEditingController(
    text: _appearance.baseColor,
  );
  late final TextEditingController _btnLineColor = TextEditingController(
    text: _appearance.btnLineColor,
  );
  late final TextEditingController _btnBgColor = TextEditingController(
    text: _appearance.btnBgColor,
  );
  late final TextEditingController _overlayColor = TextEditingController(
    text: _appearance.overlayColor,
  );

  // 「自定义 ▾」面板的展开状态（v1 在会话内保留，不落盘）。
  bool _bgPanelOpen = false;
  bool _basePanelOpen = false;
  bool _btnPanelOpen = false;
  bool _textPanelOpen = false;
  bool _otherPanelOpen = false;

  /// 目前展开色板（SV 方块 + 色相条 + 预设）的那个颜色槽位（null = 都收起）。
  String? _pickerOpen;

  /// 每个槽位上次拖动色相条选中的色相 —— 颜色被拖成全白/全黑时色相仍能保留
  /// （v1 取色器把 HSV 存在实例里，这里按槽位记一份等价状态）。
  final Map<String, double> _pickerHue = {};

  FileIndexStatus? _indexStatus;
  Timer? _indexTimer;

  /// 已经点过「重建索引」、等 Rust 侧 `scanning` 接管。
  bool _rebuilding = false;

  // ── 插件市场（M5m）：已装清单 + 远端索引 + 安装 / 卸载 ──
  bool _marketLoaded = false;
  bool _marketLoading = false;
  MarketInstalled? _marketInstalled;
  MarketIndex? _marketIndex;
  String? _marketMessage;
  bool _marketError = false;

  /// 正在安装 / 卸载的那一条（同一时刻只跑一个，按钮显示处理中）。
  String? _marketBusyId;

  /// 安装进度（`lunac_market_install_state` 的 500ms 轮询快照）。
  ///
  /// v2 没有 v1 的插件事件总线，所以用轮询代替 `plugin-install-progress` 事件 ——
  /// 语义一致（暂停 / 继续 / 断点续传都看这份状态）。
  MarketInstallState _marketState = const MarketInstallState();
  Timer? _marketPoll;

  /// 磁盘上还没下完的断点（重启后也能看到「继续下载 (n%)」）。
  List<MarketPendingDownload> _marketPending = const [];

  @override
  void initState() {
    super.initState();
    _refreshIndex();
    // 面板自己拿焦点：录制热键 / Esc 都靠它先收到按键（页面级 Focus 是祖先，收不到子级按键）。
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _panelFocus.requestFocus();
      }
    });
    // 与详细搜索同频率：2 秒一轮，面板关闭即停。
    _indexTimer = Timer.periodic(
      const Duration(seconds: 2),
      (_) => _refreshIndex(),
    );
  }

  @override
  void dispose() {
    _indexTimer?.cancel();
    _marketPoll?.cancel();
    _confirmInstallTimer?.cancel();
    _panelFocus.dispose();
    _baseColor.dispose();
    _btnLineColor.dispose();
    _btnBgColor.dispose();
    _overlayColor.dispose();
    super.dispose();
  }

  void _refreshIndex() {
    final status = readFileIndexStatus();
    if (!mounted) {
      return;
    }
    // 2 秒一轮的轮询：状态没变就不重建整块设置面板（P1-4 / P1-6）。
    final same = _indexStatus == null
        ? status == null
        : status != null &&
              _indexStatus!.count == status.count &&
              _indexStatus!.scanning == status.scanning &&
              _indexStatus!.truncated == status.truncated &&
              _indexStatus!.savedMs == status.savedMs &&
              _indexStatus!.notLoaded == status.notLoaded;
    if (same && (!_rebuilding || (status != null && status.scanning))) {
      return;
    }
    setState(() {
      _indexStatus = status;
      if (status != null && !status.scanning) {
        _rebuilding = false;
      }
    });
  }

  /// 下拉改选中项：只更新界面，等用户点「保存」才落盘（v1 同口径）。
  void _selectEngine(String name) {
    setState(() {
      _pendingEngine = name == _engine ? null : name;
      _engineMessage = null;
    });
  }

  void _saveEngine() {
    final target = _pendingEngine ?? _engine;
    if (target != _engine) {
      if (!setWebEngine(target)) {
        setState(() {
          _engineError = true;
          _engineMessage = '保存失败（rust 桥接未加载）';
        });
        return;
      }
      setState(() {
        _engine = target;
        _pendingEngine = null;
      });
      widget.onEngineChanged?.call();
    }
    setState(() {
      _engineError = false;
      _engineMessage = '已保存';
    });
  }

  /// `setState` 是 `@protected`：`settings/` 下的 part 扩展方法在自己的作用域里调不到，
  /// 统一经这一手转发（扩展里写 `_updateUi(() { ... })`）。名字不能再叫 `_update`
  /// ——本类已有 `UpdateCheck? _update` 字段。
  void _updateUi(VoidCallback fn) => setState(fn);

  void _rebuild() {
    if (!rebuildFileIndex()) {
      return;
    }
    setState(() => _rebuilding = true);
  }

  // ── 插件市场 ────────────────────────────────────────────────────

  /// 拉已装清单（本机扫目录）+ 远端索引（走网络 → 后台 isolate）。
  Future<void> _loadMarket() async {
    if (_marketLoading) {
      return;
    }
    setState(() {
      _marketLoaded = true;
      _marketLoading = true;
      _marketError = false;
      _marketMessage = null;
    });
    // 已装清单是本机扫描（同步）：先画出来，别让「已装」跟着网络一起等。
    final installed = readInstalledPlugins();
    if (mounted) {
      setState(() => _marketInstalled = installed);
    }
    final raw = await fetchMarketIndexInBackground();
    if (!mounted) {
      return;
    }
    setState(() {
      _marketLoading = false;
      _marketInstalled = installed;
      _marketIndex = MarketIndex.fromRaw(raw);
    });
    // 断点是本机扫目录（毫秒级）：进页面就能看到「继续下载 (37%)」。
    _refreshMarketDownloads();
  }

  /// 读一次断点清单 + 安装进度（都不阻塞）。
  void _refreshMarketDownloads() {
    final pending = readMarketPendingDownloads();
    final state = readMarketInstallState();
    if (!mounted) {
      return;
    }
    setState(() {
      _marketPending = pending ?? const [];
      _marketState = state;
    });
    if (state.active && _marketPoll == null) {
      _startMarketPoll();
    }
  }

  /// 安装期间每 500ms 读一次进度快照（v1 是事件推送，v2 用轮询）。
  void _startMarketPoll() {
    _marketPoll?.cancel();
    _marketPoll = Timer.periodic(const Duration(milliseconds: 500), (_) {
      if (!mounted) {
        _marketPoll?.cancel();
        _marketPoll = null;
        return;
      }
      final state = readMarketInstallState();
      final pending = readMarketPendingDownloads();
      setState(() {
        _marketState = state;
        if (pending != null) {
          _marketPending = pending;
        }
      });
      // 安装结束（成功 / 失败 / 取消）就停表：再转下去只是白耗 CPU。
      if (!state.active) {
        _marketPoll?.cancel();
        _marketPoll = null;
      }
    });
  }

  /// 下载并安装 / 更新一条市场插件（地址与 sha256 都由索引给出）。
  Future<void> _installMarket(MarketIndexEntry entry) async {
    if (_marketBusyId != null) {
      return;
    }
    setState(() {
      _marketBusyId = entry.id;
      _marketError = false;
      _marketMessage = '正在下载并安装「${entry.name}」…';
    });
    // 断点存在时这次是**续传**，不是从 0 开始（`.part` 在 temp/downloads）。
    _startMarketPoll();
    final raw = await installMarketPluginInBackground(
      entry.url,
      entry.sha256,
    );
    if (!mounted) {
      return;
    }
    final result = MarketActionResult.fromRaw(raw, entry.id);
    setState(() {
      _marketBusyId = null;
      _marketError = !result.ok;
      _marketMessage = result.ok
          ? '已安装「${entry.name}」${entry.version.isEmpty ? '' : ' ${entry.version}'}'
                '（写入 Modules 目录；当前版本不加载第三方插件）'
          : result.error;
    });
    _refreshMarketDownloads();
    if (result.ok) {
      await _loadMarket();
    }
  }

  /// 暂停 / 继续当前这次安装（暂停时下载连接断开、原地等；继续时重发 `Range` 接上）。
  void _toggleMarketPause() {
    final next = !_marketState.paused;
    pauseMarketInstall(next);
    setState(() {
      _marketState = MarketInstallState(
        busy: _marketState.busy,
        active: _marketState.active,
        kind: _marketState.kind,
        id: _marketState.id,
        url: _marketState.url,
        phase: _marketState.phase,
        downloaded: _marketState.downloaded,
        total: _marketState.total,
        paused: next,
        resumable: _marketState.resumable,
        index: _marketState.index,
        count: _marketState.count,
      );
      _marketMessage = next ? '已暂停：点「继续」接着下（断点已保存）' : '继续下载…';
      _marketError = false;
    });
  }

  /// 取消当前这次依赖下载（断点文件一起删掉，下次从头来）。
  void _cancelMarketInstall() {
    cancelMarketDependency();
    setState(() {
      _marketMessage = '已取消下载（断点已删除）';
      _marketError = false;
    });
    _refreshMarketDownloads();
  }

  /// 这一条有没有磁盘上的断点（有就把按钮换成「继续下载 (n%)」）。
  MarketPendingDownload? _pendingForRow(_MarketRow row) {
    for (final p in _marketPending) {
      if (p.id.isNotEmpty && p.id == row.id) {
        return p;
      }
      if (p.id.isEmpty && row.url.isNotEmpty && p.url == row.url) {
        return p;
      }
    }
    return null;
  }

  /// 断点的人话名字：有 id 用 id，否则用 URL 尾段；有百分比时一起给。
  String _pendingName(MarketPendingDownload p) {
    final who = p.id.isEmpty ? urlTail(p.url) : p.id;
    final pct = percentText(p.fraction);
    return pct.isEmpty ? who : '$who ($pct)';
  }

  /// 打开插件运行时控制台（sidecar：起进程 / 信任卡 / 调用 / 事件）。
  ///
  /// 走独立插件窗（v1 的插件面板也是独立窗）；单测 / 无宿主时如实说明。
  Future<void> _openPluginRuntime(String pluginId) async {
    final result = await openPluginWindow('plugin-console', query: pluginId);
    if (!mounted) {
      return;
    }
    setState(() {
      _marketError = result != PluginOpenResult.opened;
      _marketMessage = switch (result) {
        PluginOpenResult.opened => '已打开「$pluginId」的运行时控制台',
        PluginOpenResult.limitReached => '插件窗最多同时开两个，先关掉一个再试',
        PluginOpenResult.unavailable => '没有插件窗口宿主（单测 / Linux 预览下不可用）',
      };
    });
  }

  /// 打开插件的窗口本体（`webview-local` / `webview-url` / `native-window`）。
  ///
  /// 「运行时」给的是 sidecar 控制台，这个按钮给的是插件**自己**的界面；
  /// 清单 `ui.mode = none` 的插件没有窗口，如实说明而不是弹个空窗。
  ///
  /// CMD-052A：主界面给了 [SettingsPanel.onOpenPlugin] 就直接交给它 —— 它能开
  /// 内置面板、也能按插件 id 开窗口，并且自己会把主窗降回非置顶；
  /// 只有没有委托（单测 / 预览）时才退到「本面板直接开窗」。
  Future<void> _openPluginHostWindow(String pluginId, String name) async {
    final delegate = widget.onOpenPlugin;
    if (delegate != null) {
      delegate(pluginId);
      return;
    }
    final result = openPluginHost(pluginId);
    // 插件窗起在下面会被主窗压住：主窗先降回非置顶再让用户看新窗。
    unawaited(setMainWindowTopmost(false));
    if (!mounted) {
      return;
    }
    setState(() {
      _marketError = !result.ok;
      _marketMessage = result.ok
          ? '已打开「$name」（${result.mode}）'
          : (result.error.isEmpty ? '打不开「$name」的窗口' : result.error);
    });
  }

  /// 让用户选「插件目录」或「插件 .zip」。
  ///
  /// 只用一个对话框：v1 是「文件 / 文件夹」两个入口，用户每次都要先想一次自己手上
  /// 是哪一种。这里先问一次，再把选择器开成对应的模式。
  Future<String?> _pickPluginSource() async {
    final asZip = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        backgroundColor: LunacColors.background,
        title: Text(
          '从本地安装插件',
          style: TextStyle(color: LunacColors.text, fontSize: 13.5),
        ),
        content: Text(
          '选整包 .zip，还是选一个已经解开的插件目录？',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
        actions: [
          _settingsButton('插件目录', () => Navigator.of(ctx).pop(false)),
          _settingsButton('.zip 压缩包', () => Navigator.of(ctx).pop(true)),
        ],
      ),
    );
    if (asZip == null || !mounted) {
      return null;
    }
    if (asZip) {
      return pickFileDialog(
        context,
        title: '选择插件 .zip',
        filters: const [PathFileFilter('插件压缩包', ['zip'])],
      );
    }
    return pickFolderDialog(context, title: '选择插件目录');
  }

  /// 从本地选一个插件目录或 `.zip` 安装（解压 + 依赖下载在后台 isolate）。
  Future<void> _installLocalPlugin() async {
    if (_marketBusyId != null) {
      return;
    }
    final chosen = await _pickPluginSource();
    if (chosen == null || chosen.trim().isEmpty) {
      return;
    }
    setState(() {
      _marketBusyId = 'local';
      _marketError = false;
      _marketMessage = '正在安装本地插件…';
    });
    final raw = await installLocalPluginInBackground(chosen);
    if (!mounted) {
      return;
    }
    final result = MarketActionResult.fromRaw(raw, '');
    setState(() {
      _marketBusyId = null;
      _marketError = !result.ok;
      _marketMessage = result.ok
          ? '已安装本地插件${result.id.isEmpty ? '' : '「${result.id}」'}'
          : (result.error.isEmpty ? '本地安装失败' : result.error);
    });
    if (result.ok) {
      await _loadMarket();
    }
  }

  /// 编辑市场源（索引地址 + 镜像前缀）。写盘前由 Rust 侧校验，失败原样显示。
  Future<void> _editMarketRegistry() async {
    final current = readMarketRegistry();
    if (!current.ok) {
      setState(() {
        _marketError = true;
        _marketMessage = current.error;
      });
      return;
    }
    final controller = TextEditingController(text: current.indexUrl);
    final mirrors = TextEditingController(
      text: current.mirrorPrefixes.join('\n'),
    );
    final saved = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        backgroundColor: LunacColors.background,
        title: Text(
          '市场源',
          style: TextStyle(color: LunacColors.text, fontSize: 13.5),
        ),
        content: SizedBox(
          width: 520,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text(
                '索引地址（留空 = 用内置默认）',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
              ),
              const SizedBox(height: 4),
              TextField(
                controller: controller,
                style: TextStyle(color: LunacColors.text, fontSize: 12),
                decoration: const InputDecoration(
                  isDense: true,
                  border: OutlineInputBorder(),
                ),
              ),
              const SizedBox(height: 10),
              Text(
                '镜像前缀（每行一个，按顺序尝试）',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
              ),
              const SizedBox(height: 4),
              TextField(
                controller: mirrors,
                maxLines: 4,
                style: TextStyle(color: LunacColors.text, fontSize: 12),
                decoration: const InputDecoration(
                  isDense: true,
                  border: OutlineInputBorder(),
                ),
              ),
            ],
          ),
        ),
        actions: [
          _settingsButton('取消', () => Navigator.of(ctx).pop(false)),
          _settingsButton('保存', () => Navigator.of(ctx).pop(true)),
        ],
      ),
    );
    if (saved != true || !mounted) {
      controller.dispose();
      mirrors.dispose();
      return;
    }
    final json = jsonEncode({
      'indexUrl': controller.text.trim(),
      'mirrorPrefixes': [
        for (final line in mirrors.text.split('\n'))
          if (line.trim().isNotEmpty) line.trim(),
      ],
    });
    controller.dispose();
    mirrors.dispose();
    final result = MarketActionResult.fromRaw(
      writeMarketRegistryRaw(json),
      '',
    );
    setState(() {
      _marketError = !result.ok;
      _marketMessage = result.ok
          ? '已保存市场源；点「重新扫描」生效'
          : (result.error.isEmpty ? '保存失败' : result.error);
    });
  }

  /// 卸载一条已装插件（整个目录删掉）。
  Future<void> _uninstallMarket(InstalledPlugin plugin) async {
    if (_marketBusyId != null) {
      return;
    }
    setState(() {
      _marketBusyId = plugin.id;
      _marketError = false;
      _marketMessage = '正在卸载「${plugin.name}」…';
    });
    final raw = await uninstallMarketPluginInBackground(plugin.id);
    if (!mounted) {
      return;
    }
    final result = MarketActionResult.fromRaw(raw, plugin.id);
    setState(() {
      _marketBusyId = null;
      _marketError = !result.ok;
      _marketMessage = result.ok ? '已卸载「${plugin.name}」' : result.error;
    });
    if (result.ok) {
      await _loadMarket();
    }
  }

  /// 两个来源合成一张表：内置插件 → 已装（含坏包）→ 索引里本机还没有的。
  ///
  /// 内置插件排最前面：它们随程序分发，不受盘上目录与索引影响。
  /// 版本号只判「不同」不判大小（索引里的版本是作者写的自由文本，比大小只会比出误报）。
  List<_MarketRow> _mergeMarketRows() {
    final out = <_MarketRow>[..._builtinPluginRows()];
    final installed = _marketInstalled?.entries ?? const <InstalledPlugin>[];
    final index = _marketIndex?.entries ?? const <MarketIndexEntry>[];
    final indexById = {for (final e in index) e.id: e};
    // 与内置插件同 id 时内置那条赢（不让外部包冒充内置插件，也不重复两行）。
    final seen = <String>{for (final row in out) row.id};
    for (final p in installed) {
      if (seen.contains(p.id)) {
        continue;
      }
      seen.add(p.id);
      final e = indexById[p.id];
      final hasNewer =
          e != null &&
          (p.version.isEmpty || e.version.isEmpty || e.version != p.version);
      out.add(
        _MarketRow(
          id: p.id,
          name: p.name,
          description: p.description,
          icon: p.icon,
          version: p.version,
          installed: true,
          valid: p.valid,
          error: p.error,
          deps: p.deps,
          permissions: p.permissions,
          hasSidecar: p.hasSidecar,
          enabled: p.enabled,
          url: hasNewer ? e.url : '',
          sha256: hasNewer ? e.sha256 : '',
          update: hasNewer,
        ),
      );
    }
    for (final e in index) {
      if (seen.contains(e.id)) {
        continue;
      }
      out.add(
        _MarketRow(
          id: e.id,
          name: e.name,
          description: e.description,
          icon: e.icon,
          version: e.version,
          installed: false,
          valid: true,
          error: '',
          deps: 0,
          permissions: const [],
          url: e.url,
          sha256: e.sha256,
          update: false,
        ),
      );
    }
    return out;
  }

  /// 内置插件清单（CMD-052A）：随程序分发，盘上没有目录，所以不参与「已装 / 未装」。
  ///
  /// `id` 与搜索结果的 id 同口径（`ai` / `clipboard-history` / `memo` …），
  /// 「打开」按钮把它交回主界面，由 `_openBuiltinPlugin` 决定开哪个面板。
  static const List<({String id, String name, String description})>
  _builtinPlugins = [
    (id: 'ai', name: 'AI 对话', description: '内置 AI 助手与多代理协作'),
    (id: 'clipboard-history', name: '剪贴板历史', description: '浏览、搜索与粘贴历史剪贴板记录'),
    (id: 'memo', name: '便签笔记', description: '轻量本地备忘录与全文检索'),
    (id: 'quick-launch', name: '快捷启动', description: '自定义常用程序与网址快捷入口'),
    (id: 'translate', name: '翻译', description: '划词与输入框即时翻译'),
    (id: 'music', name: '音乐', description: '本地音乐播放与歌词浮窗'),
    (id: 'proxy', name: '网络代理', description: '本地代理规则与流量分流控制'),
    (id: 'tool-editor', name: 'AI 工具管理', description: '查看与管理 AI 扩展工具'),
  ];

  List<_MarketRow> _builtinPluginRows() => [
    for (final p in _builtinPlugins)
      _MarketRow(
        id: p.id,
        name: p.name,
        description: p.description,
        icon: '',
        version: '',
        installed: true,
        valid: true,
        error: '',
        deps: 0,
        permissions: const [],
        url: '',
        sha256: '',
        update: false,
        builtin: true,
      ),
  ];

  /// 切「自动更新」：写 `config/update.json` 的两个字段（同真同假），失败如实显示。
  void _toggleUpdateAuto(bool on) {
    final error = setUpdateAuto(on);
    setState(() {
      if (error == null) {
        _updateAuto = on;
        _updateAutoMessage = on ? '已开启：启动时自动检查并安装新版本' : '已关闭：不再自动检查更新';
        _updateAutoError = false;
      } else {
        _updateAutoMessage = error;
        _updateAutoError = true;
      }
    });
  }

  /// 检查更新（手动触发）。失败如实显示原因，不假装「已是最新」。
  Future<void> _checkUpdate() async {
    if (_checkingUpdate || _installing) {
      return;
    }
    setState(() {
      _checkingUpdate = true;
      _update = null;
    });
    final result = await checkForUpdate();
    if (!mounted) {
      return;
    }
    setState(() {
      _checkingUpdate = false;
      _update = result;
    });
  }

  /// 第一次点「下载并安装」只是上膛：按钮变成「再点一次确认」，3 秒内不点第二次就还原。
  void _armInstall() {
    _confirmInstallTimer?.cancel();
    setState(() => _confirmInstall = true);
    _confirmInstallTimer = Timer(const Duration(seconds: 3), () {
      if (!mounted) {
        return;
      }
      setState(() => _confirmInstall = false);
    });
  }

  /// 下载 → sha256 校验 → 静默安装 → 退出交棒（安装器覆盖 exe 后重新拉起应用）。
  Future<void> _installUpdate(UpdateStatus status) async {
    if (_installing) {
      return;
    }
    final dir = dataDirectory() ?? _dataDir;
    if (dir == null || dir.isEmpty) {
      setState(() {
        _installError = true;
        _installMessage = '定位不了安装目录';
      });
      return;
    }
    _confirmInstallTimer?.cancel();
    setState(() {
      _installing = true;
      _confirmInstall = false;
      _installProgress = null;
      _installError = false;
      _installMessage = '下载中…';
    });

    final result = await downloadInstaller(
      status,
      installDir: dir,
      onProgress: (downloaded, total) {
        if (!mounted) {
          return;
        }
        setState(() {
          if (total > 0) {
            final percent = downloaded * 100 / total;
            _installProgress = percent;
            _installMessage = '下载中 ${percent.toStringAsFixed(0)}%';
          } else {
            _installProgress = null;
            _installMessage = '下载中…';
          }
        });
      },
    );
    if (!mounted) {
      return;
    }

    final installerPath = result.installerPath;
    if (installerPath == null) {
      setState(() {
        _installing = false;
        _installProgress = null;
        _installError = true;
        _installMessage = result.error ?? '下载安装包失败 —— 请稍后重试';
      });
      return;
    }

    setState(() {
      _installProgress = 100;
      _installMessage = '正在启动安装程序…';
    });
    final reason = await launchInstaller(installerPath, installDir: dir);
    if (!mounted) {
      return;
    }
    if (reason != null) {
      setState(() {
        _installing = false;
        _installProgress = null;
        _installError = true;
        _installMessage = reason;
      });
      return;
    }
    // 交棒：安装器会覆盖 exe 并重新拉起；测试环境无平台通道时 quitApp 自身已兜底。
    await quitApp();
    if (!mounted) {
      return;
    }
    setState(() {
      _installing = false;
      _installProgress = null;
    });
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    // 录制期间接管全部按键：Esc 取消，其余按「修饰键 + 主键」组成组合串。
    if (_recordingHotkey) {
      if (event is KeyDownEvent) {
        if (event.logicalKey == LogicalKeyboardKey.escape) {
          setState(() => _recordingHotkey = false);
          return KeyEventResult.handled;
        }
        final combo = _comboFromEvent(event);
        if (combo != null) {
          _applyHotkey(combo);
        }
      }
      return KeyEventResult.handled;
    }
    if (event is KeyDownEvent &&
        event.logicalKey == LogicalKeyboardKey.escape) {
      widget.onClose();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  void _toggleRecording() {
    setState(() {
      _recordingHotkey = !_recordingHotkey;
      _hotkeyMessage = null;
    });
    if (_recordingHotkey) {
      // 录制期间必须由面板收键（点按钮后焦点可能在按钮上，先拉回面板）。
      _panelFocus.requestFocus();
    }
  }

  /// 一次按键 → 组合串（`Ctrl+Alt+Space`）；没有修饰键 / 不认识的键返回 null。
  String? _comboFromEvent(KeyEvent event) {
    final keyboard = HardwareKeyboard.instance;
    final parts = <String>[
      if (keyboard.isControlPressed) 'Ctrl',
      if (keyboard.isAltPressed) 'Alt',
      if (keyboard.isShiftPressed) 'Shift',
      if (keyboard.isMetaPressed) 'Win',
    ];
    if (parts.isEmpty) {
      return null;
    }
    final name = _keyComboName(event.logicalKey);
    if (name == null) {
      return null;
    }
    return '${parts.join('+')}+$name';
  }

  /// 逻辑键 → Rust `key_name_to_vk` 认的键名（与 v1 的热键录制同一套口径）。
  static String? _keyComboName(LogicalKeyboardKey key) {
    switch (key) {
      case LogicalKeyboardKey.space:
        return 'Space';
      case LogicalKeyboardKey.enter:
      case LogicalKeyboardKey.numpadEnter:
        return 'Enter';
      case LogicalKeyboardKey.tab:
        return 'Tab';
      case LogicalKeyboardKey.backspace:
        return 'Backspace';
      case LogicalKeyboardKey.delete:
        return 'Delete';
      case LogicalKeyboardKey.insert:
        return 'Insert';
      case LogicalKeyboardKey.home:
        return 'Home';
      case LogicalKeyboardKey.end:
        return 'End';
      case LogicalKeyboardKey.pageUp:
        return 'PageUp';
      case LogicalKeyboardKey.pageDown:
        return 'PageDown';
      case LogicalKeyboardKey.arrowUp:
        return 'Up';
      case LogicalKeyboardKey.arrowDown:
        return 'Down';
      case LogicalKeyboardKey.arrowLeft:
        return 'Left';
      case LogicalKeyboardKey.arrowRight:
        return 'Right';
      case LogicalKeyboardKey.period:
        return '.';
      case LogicalKeyboardKey.comma:
        return ',';
      case LogicalKeyboardKey.slash:
        return '/';
      case LogicalKeyboardKey.backslash:
        return r'\';
      case LogicalKeyboardKey.minus:
        return '-';
      case LogicalKeyboardKey.equal:
        return '=';
      case LogicalKeyboardKey.bracketLeft:
        return '[';
      case LogicalKeyboardKey.bracketRight:
        return ']';
      case LogicalKeyboardKey.semicolon:
        return ';';
      case LogicalKeyboardKey.quote:
        return "'";
      case LogicalKeyboardKey.backquote:
        return '`';
    }
    final label = key.keyLabel.toUpperCase();
    if (RegExp(r'^[A-Z0-9]$').hasMatch(label)) {
      return label;
    }
    if (RegExp(r'^F([1-9]|1[0-2])$').hasMatch(label)) {
      return label;
    }
    return null;
  }

  void _applyHotkey(String combo) {
    setState(() => _recordingHotkey = false);
    final reason = setHotkeyCombo(combo);
    setState(() {
      _hotkeyError = reason != null;
      if (reason == null) {
        _hotkey = combo;
        _hotkeyMessage = '已改为 $combo（立即生效，已写入 config/hotkey.json）';
      } else {
        _hotkeyMessage = reason;
      }
    });
  }

  /// 拨开机自启开关。
  ///
  /// Rust 侧非管理员时会**弹一次 UAC 并阻塞等待**，所以放到独立 isolate 里跑，
  /// 避免界面卡死；结束后重新读一次状态（以实际生效结果为准，不信乐观更新）。
  Future<void> _toggleAutoStart(bool enable) async {
    if (_autoStartBusy) {
      return;
    }
    setState(() {
      _autoStartBusy = true;
      _autoStartMessage = null;
    });
    final reason = await setAutoStartInBackground(enable);
    if (!mounted) {
      return;
    }
    setState(() {
      _autoStartBusy = false;
      _autoStartError = reason != null;
      _autoStartMessage =
          reason ?? (enable ? '已开启：登录 Windows 后自动启动' : '已关闭开机自启');
      _autoStart = readAutoStart() ?? _autoStart;
    });
  }

  @override
  Widget build(BuildContext context) {
    // 面板自己接管键盘：Esc 无论焦点在哪个子控件上都关闭面板。
    //
    // 布局对齐 v1：左侧分类抽屉，右侧只画当前分类（打开设置时搜索栏整个消失）。
    return Focus(
      focusNode: _panelFocus,
      autofocus: true,
      onKeyEvent: _onKey,
      child: Container(
        decoration: BoxDecoration(
          color: LunacColors.surface,
          border: Border.all(color: LunacColors.border),
          borderRadius: BorderRadius.circular(12),
        ),
        clipBehavior: Clip.antiAlias,
        child: Column(
          children: [
            _buildHeader(),
            Divider(height: 1, color: LunacColors.border),
            Expanded(
              child: LayoutBuilder(
                builder: (context, constraints) {
                  // v1：侧栏宽 30%（min 100px）；这里限到 180 免得宽窗时把内容挤窄。
                  final sidebarWidth = (constraints.maxWidth * 0.3)
                      .clamp(100.0, 180.0)
                      .toDouble();
                  return Row(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      _buildSidebar(sidebarWidth),
                      VerticalDivider(width: 1, color: LunacColors.border),
                      Expanded(child: _buildPane()),
                    ],
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildHeader() {
    // 2026-11-20：设置面板打开后搜索栏整个消失，标题栏必须自己接住窗口拖动；
    // `onPanStart` 只在移动超过手势阈值后触发，所以左侧返回键 / 面板内控件照常可点。
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onPanStart: (_) {
        final drag = widget.onDrag;
        if (drag != null) {
          unawaited(drag());
        } else {
          unawaited(startWindowDrag());
        }
      },
      child: Padding(
        padding: const EdgeInsets.fromLTRB(10, 8, 12, 6),
        child: Row(
          children: [
            IconButton(
              tooltip: '返回（Esc）',
              icon: const Icon(Icons.arrow_back, size: 18),
              color: LunacColors.textDim,
              visualDensity: VisualDensity.compact,
              onPressed: widget.onClose,
            ),
            const SizedBox(width: 2),
            Text(
              '设置',
              style: TextStyle(
                color: LunacColors.text,
                fontSize: 14,
                fontWeight: FontWeight.w600,
              ),
            ),
          ],
        ),
      ),
    );
  }

  /// 左侧分类抽屉（v1 `settings-sidebar`）：宽 30%，选中时左侧 3px 强调条。
  Widget _buildSidebar(double width) {
    return SizedBox(
      width: width,
      child: Container(
        color: LunacColors.background,
        child: ListView(
          padding: const EdgeInsets.symmetric(vertical: 6),
          children: [
            for (final item in _settingsCategories)
              _buildSidebarItem(item.id, item.label),
          ],
        ),
      ),
    );
  }

  Widget _buildSidebarItem(String id, String label) {
    final selected = id == _category;
    return Material(
      color: selected ? LunacColors.surfaceHover : Colors.transparent,
      child: InkWell(
        onTap: () => _selectCategory(id),
        child: Container(
          height: 36,
          decoration: BoxDecoration(
            border: Border(
              left: BorderSide(
                width: 3,
                color: selected ? LunacColors.accent : Colors.transparent,
              ),
            ),
          ),
          padding: const EdgeInsets.only(left: 11, right: 8),
          alignment: Alignment.centerLeft,
          child: Text(
            label,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              color: selected ? LunacColors.text : LunacColors.textDim,
              fontSize: 12.5,
              fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
            ),
          ),
        ),
      ),
    );
  }

  void _selectCategory(String id) {
    if (id == _category) {
      return;
    }
    setState(() => _category = id);
    if (id == 'plugins' && !_marketLoaded) {
      unawaited(_loadMarket());
    }
    // 离开插件页就别再轮询安装进度（定时器只在这一页活着）。
    if (id != 'plugins') {
      _marketPoll?.cancel();
      _marketPoll = null;
    }
  }

  /// 右侧内容区：只渲染当前分类（v1 `settings-pane` 同口径）。
  Widget _buildPane() {
    // 分区标题逐字取 v1（`settings-pane-title`）：常规 / 风格 / AI / 网页搜索 / 插件市场。
    final children = switch (_category) {
      'appearance' => [
        _paneTitle('风格'),
        // 三段与 v1 当前形态一致：背景 → 主题颜色 → 主题包。
        _section('背景', _buildBackgroundRows()),
        _section('主题颜色', _buildColorRows()),
        _section('主题包', _buildThemeRows()),
      ],
      'search' => [
        _paneTitle('网页搜索'),
        _section(null, [_buildEngineRow()]),
        _section('文件索引', _buildIndexRows()),
      ],
      'plugins' => [
        _paneTitle('插件'),
        // CMD-115：能力包（abi: 3）管理段挂在插件市场上面，两者互不影响。
        _section(null, [_buildCapabilityPackSection()]),
        _section('插件市场', _buildMarketRows()),
      ],
      _ => [
        _paneTitle('常规'),
        _section(null, _buildGeneralRows()),
        _section(null, _buildUpdateRows()),
      ],
    };
    // 每次换分类都从顶部开始（滚动位置不跨分类保留）。
    return SingleChildScrollView(
      key: ValueKey('settings-pane-$_category'),
      padding: const EdgeInsets.fromLTRB(14, 0, 14, 16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: children,
      ),
    );
  }

  /// 分区标题（v1 `.settings-pane-title`）：13px 半粗 + 底部 1px 细线。
  Widget _paneTitle(String label) {
    return Padding(
      padding: const EdgeInsets.only(top: 8, bottom: 10),
      child: Container(
        padding: const EdgeInsets.only(bottom: 6),
        decoration: BoxDecoration(
          border: Border(bottom: BorderSide(color: LunacColors.border)),
        ),
        child: Text(
          label,
          style: TextStyle(
            color: LunacColors.text,
            fontSize: 13,
            fontWeight: FontWeight.w600,
          ),
        ),
      ),
    );
  }

  /// 分组：v1 `.settings-group-title`（主题色浅底 + 左侧 3px 色条），下面直接接扁平行。
  /// [title] 为 null 时只画内容（v1 的「常规」「网页搜索」就是没有分组标题的扁平行）。
  Widget _section(String? title, List<Widget> children) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (title != null)
          Container(
            margin: const EdgeInsets.only(top: 18, bottom: 8),
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
            decoration: BoxDecoration(
              color: LunacColors.accent.withValues(alpha: 0.14),
              border: Border(
                left: BorderSide(width: 3, color: LunacColors.accent),
              ),
              borderRadius: BorderRadius.circular(4),
            ),
            child: Text(
              title,
              style: TextStyle(
                color: LunacColors.text,
                fontSize: 13.5,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
        ...children.map(
          (child) => Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: child,
          ),
        ),
      ],
    );
  }

  Widget _label(String text) =>
      Text(text, style: TextStyle(color: LunacColors.textDim, fontSize: 12.5));

  /// 数据根目录下的具体绝对路径：`<数据根>\<rel>`。
  ///
  /// 界面上不再出现安装目录占位符 —— 用户要的是「去哪儿找」。
  /// 纯 Dart 测试里没有原生桥（`dataDirectory()` 返回 null），那时退回相对路径，
  /// 也绝不回落到占位符。
  String _dataPath(String rel) {
    final dir = _dataDir;
    return dir == null || dir.isEmpty ? rel : '$dir\\$rel';
  }

  /// 一条路径的可复制展示：单行省略 + Tooltip（长路径不撑破布局，也不丢信息）。
  Widget _pathText(String path) {
    return Tooltip(
      message: path,
      child: Text(
        path,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
      ),
    );
  }

  Widget _hint(String text) => Padding(
    padding: const EdgeInsets.only(top: 4),
    child: Text(
      text,
      style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
    ),
  );

  /// v1 `.settings-btn` 的等价物（细描边 + 极浅底的小按钮）。
  Widget _settingsButton(String label, VoidCallback? onPressed, {Key? key}) =>
      _SettingsButton(key: key, label: label, onPressed: onPressed);

  /// 「常规」分区：热键设置 + 开机自启（v1 `buildGeneralPane` 的前两行）。
  List<Widget> _buildGeneralRows() {
    final message = _hotkeyMessage;
    return [
      Row(
        children: [
          _label('热键设置'),
          const Spacer(),
          // v1 的 `.settings-hotkey`：圆角描边按钮本身就是录制入口（无独立「录制」按钮）。
          Tooltip(
            message: '点击录制新热键',
            child: Material(
              color: LunacColors.surfaceHover,
              borderRadius: BorderRadius.circular(6),
              child: InkWell(
                borderRadius: BorderRadius.circular(6),
                onTap: _toggleRecording,
                child: Container(
                  constraints: const BoxConstraints(minWidth: 90),
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 5,
                  ),
                  decoration: BoxDecoration(
                    borderRadius: BorderRadius.circular(6),
                    border: Border.all(
                      color: LunacColors.accent.withValues(alpha: 0.24),
                    ),
                  ),
                  alignment: Alignment.center,
                  child: Text(
                    _recordingHotkey ? '按下组合键…' : _hotkey,
                    style: TextStyle(
                      color: _recordingHotkey
                          ? LunacColors.accent
                          : LunacColors.text,
                      fontSize: 12,
                    ),
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
      _hint('点按钮后按组合键；Esc 取消。'),
      if (message != null)
        Padding(
          padding: const EdgeInsets.only(top: 4),
          child: Text(
            message,
            style: TextStyle(
              color: _hotkeyError ? LunacColors.danger : LunacColors.textMuted,
              fontSize: 11,
            ),
          ),
        ),
      const SizedBox(height: 10),
      ..._buildAutoStartRows(),
    ];
  }

  /// 「开机自启」两行（状态 + 开关 / 修复）。
  ///
  /// 开发构建不允许注册（v1 的硬结论：会被开机项拉起成「弹黑窗 + 旧界面」），
  /// 所以开关直接禁用并写明原因，不做「点了报错」的空转按钮。
  List<Widget> _buildAutoStartRows() {
    final info = _autoStart;
    final message = _autoStartMessage;
    final rows = <Widget>[];
    if (info == null) {
      rows.add(
        Row(
          children: [
            _label('开机自启'),
            const Spacer(),
            Text(
              '不可用（rust 桥接未加载）',
              style: TextStyle(color: LunacColors.textDim, fontSize: 12),
            ),
          ],
        ),
      );
    } else if (!info.supported) {
      rows.add(
        Row(
          children: [
            _label('开机自启'),
            const Spacer(),
            Text(
              '当前平台暂不支持',
              style: TextStyle(color: LunacColors.textDim, fontSize: 12),
            ),
          ],
        ),
      );
    } else {
      // v1 的 `.settings-toggle`：只有一个开关，不写「开启 / 关闭」文字。
      final canToggle = !info.dev && !_autoStartBusy;
      rows.add(
        Row(
          children: [
            _label('开机自启'),
            const Spacer(),
            if (_autoStartBusy)
              Padding(
                padding: EdgeInsets.only(right: 8),
                child: Text(
                  '处理中…',
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
                ),
              ),
            _V1Toggle(
              value: info.enabled,
              onChanged: canToggle ? (on) => _toggleAutoStart(on) : null,
            ),
          ],
        ),
      );
      if (info.stale && info.enabled) {
        rows.add(
          Row(
            children: [
              Expanded(
                child: Text(
                  '开机项指向旧程序（开机可能弹命令行窗口）',
                  style: TextStyle(color: LunacColors.textDim, fontSize: 11),
                ),
              ),
              _settingsButton(
                '修复',
                canToggle ? () => _toggleAutoStart(true) : null,
              ),
            ],
          ),
        );
      }
      if (info.dev) {
        rows.add(_hint('开发构建不注册自启动，请用安装版。'));
      }
      if (info.stale && info.enabled) {
        rows.add(_hint('开机项指向旧程序，点「修复」重建。'));
      }
    }
    if (message != null) {
      rows.add(
        Padding(
          padding: const EdgeInsets.only(top: 4),
          child: Text(
            message,
            style: TextStyle(
              color: _autoStartError
                  ? LunacColors.danger
                  : LunacColors.textMuted,
              fontSize: 11,
            ),
          ),
        ),
      );
    }
    return rows;
  }

  /// 「网页搜索」分区（v1 `buildSearchPane`）：搜索引擎下拉 + 保存 + 已保存提示。
  Widget _buildEngineRow() {
    final selected = _pendingEngine ?? _engine;
    final message = _engineMessage;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            _label('搜索引擎'),
            const Spacer(),
            DropdownButtonHideUnderline(
              child: DropdownButton<String>(
                value: webEngines.containsKey(selected) ? selected : 'google',
                isDense: true,
                focusColor: Colors.transparent,
                dropdownColor: LunacColors.surfaceHover,
                borderRadius: BorderRadius.circular(6),
                icon: Icon(
                  Icons.expand_more,
                  size: 16,
                  color: LunacColors.textMuted,
                ),
                style: TextStyle(color: LunacColors.text, fontSize: 12),
                items: [
                  for (final entry in webEngines.entries)
                    DropdownMenuItem(
                      value: entry.key,
                      child: Text(entry.value),
                    ),
                ],
                onChanged: (value) {
                  if (value != null) {
                    _selectEngine(value);
                  }
                },
              ),
            ),
            const SizedBox(width: 8),
            _settingsButton('保存', _saveEngine),
            if (message != null)
              Flexible(
                child: Text(
                  message,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: _engineError
                        ? LunacColors.danger
                        : LunacColors.textMuted,
                    fontSize: 11,
                  ),
                ),
              ),
          ],
        ),
        _hint('右键启动器的 "Web Search" 可快速切换引擎。'),
      ],
    );
  }

  List<Widget> _buildIndexRows() {
    final status = _indexStatus;
    final Widget statusText;
    if (status == null) {
      statusText = Text(
        '文件索引不可用（rust 桥接未加载）',
        style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
      );
    } else if (_rebuilding || status.scanning || status.notLoaded) {
      statusText = Row(
        children: [
          SizedBox(
            width: 12,
            height: 12,
            child: CircularProgressIndicator(
              strokeWidth: 1.5,
              color: LunacColors.accent,
            ),
          ),
          SizedBox(width: 8),
          Text(
            '正在建立文件索引…',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
          ),
        ],
      );
    } else {
      statusText = Text(
        status.truncated
            ? '已索引 ${status.count} 项（已达上限，结果只覆盖部分目录）'
            : '已索引 ${status.count} 项',
        style: TextStyle(color: LunacColors.textDim, fontSize: 12),
      );
    }
    return [
      Row(
        children: [
          _label('状态'),
          const Spacer(),
          _settingsButton(
            '重建索引',
            _rebuilding || status == null ? null : _rebuild,
          ),
        ],
      ),
      statusText,
      if (status != null && status.roots.isNotEmpty)
        _hint('扫描范围：${status.roots.join('、')}'),
    ];
  }

  /// 「更新」两行（v1 `buildGeneralPane` 的软件更新 + 下载进度）：
  /// 状态文字 / 检查更新 / 下载并安装，进度与说明另起一行；末尾附数据目录。
  List<Widget> _buildUpdateRows() {
    final dir = _dataDir;
    final update = _update;
    final status = update?.status;
    final error = update?.error;

    // v1 的状态文字口径：没查过 =「当前版本 vX」；查过 =「有新版本 vX」/「已是最新版本」。
    final String statusText;
    if (_checkingUpdate) {
      statusText = '检查中…';
    } else if (status == null) {
      statusText = '当前版本 $kAppVersion';
    } else if (status.hasUpdate) {
      statusText = '有新版本 v${status.latest}';
    } else {
      statusText = '已是最新版本';
    }

    return [
      Row(
        children: [
          _label('更新'),
          const SizedBox(width: 12),
          Expanded(
            child: Text(
              statusText,
              textAlign: TextAlign.right,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textDim, fontSize: 12),
            ),
          ),
          const SizedBox(width: 8),
          _settingsButton(
            _checkingUpdate ? '检查中…' : '检查更新',
            _checkingUpdate || _installing ? null : _checkUpdate,
          ),
          if (status != null && status.hasUpdate && !_installing) ...[
            const SizedBox(width: 8),
            _settingsButton(
              _confirmInstall ? '再点一次确认' : '下载并安装',
              _confirmInstall ? () => _installUpdate(status) : _armInstall,
            ),
          ],
        ],
      ),
      if (status != null && status.hasUpdate) ...[
        if (status.notes.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(top: 2),
            child: Text(
              status.notes,
              maxLines: 4,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          ),
        if (_installing || _installMessage != null)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (_installing && _installProgress != null)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 3),
                    child: LinearProgressIndicator(
                      value: (_installProgress! / 100)
                          .clamp(0.0, 1.0)
                          .toDouble(),
                      minHeight: 2,
                      backgroundColor: LunacColors.border,
                      color: LunacColors.accent,
                    ),
                  ),
                Text(
                  _installMessage ?? '下载中…',
                  style: TextStyle(
                    color: _installError
                        ? LunacColors.danger
                        : LunacColors.textMuted,
                    fontSize: 11,
                  ),
                ),
              ],
            ),
          ),
      ],
      if (error != null)
        Padding(
          padding: const EdgeInsets.only(top: 2),
          child: Text(
            error,
            style: TextStyle(color: LunacColors.danger, fontSize: 11),
          ),
        ),
      Row(
        children: [
          _label('自动更新'),
          const Spacer(),
          _V1Toggle(value: _updateAuto, onChanged: _toggleUpdateAuto),
        ],
      ),
      _hint('开启后启动时自动检查并在有新版本时安装重启。'),
      if (_updateAutoMessage != null)
        Padding(
          padding: const EdgeInsets.only(top: 2),
          child: Text(
            _updateAutoMessage!,
            style: TextStyle(
              color: _updateAutoError
                  ? LunacColors.danger
                  : LunacColors.textMuted,
              fontSize: 11,
            ),
          ),
        ),
      _hint('安装包下载到 ${dir ?? '数据目录'}/cache/update。'),
      const SizedBox(height: 6),
      Row(
        children: [
          _label('数据目录'),
          const SizedBox(width: 12),
          Expanded(
            child: SelectableText(
              dir ?? '不可用',
              textAlign: TextAlign.right,
              maxLines: 1,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          ),
        ],
      ),
      _hint('配置 / 索引缓存 / 使用频次都在这里。'),
    ];
  }
}

// ── 插件安装进度的显示口径见 `platform/plugin_market.dart`
//（`percentText` / `formatByteSize` / `urlTail`，单测在 test/plugin_market_test.dart）──
