// 工作区预览面板（2026-11-13，用户需求：依附 AI 助手的预览窗）。
//
// **口径（必须如实）**：这不是 OS 级隔离，也不是虚拟机。预览根跟随工作区选择：
//   · 选了项目 ⇒ 项目根，**只读**（写操作走 agent 的审批流程）；
//   · 没选项目 ⇒ `<exe 根>/sandbox/workspace` 草稿区，可新建 / 改名 / 删除 / 清空。
// 真正的写边界在 agent 进程（cwd + `--add-dir` + 工作区锁）。文案里不写「隔离环境」。
//
// 数据与统计在 `rust/src/sandbox.rs`；本文件只做界面与轮询（2 秒一轮）。
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../platform/app_preview.dart';
import '../platform/change_review.dart';
import '../platform/chat_history.dart';
import '../platform/computer_use.dart';
import '../platform/file_preview.dart' show formatByteSize, byteSizePlaceholder;
import '../platform/host_log.dart';
import '../platform/isolate_jobs.dart';
import '../platform/plugin_kv.dart';
import '../platform/sandbox.dart';
import '../platform/shell_actions.dart';
import '../theme.dart';
import '../widgets/hover_reveal_button.dart';
import '../widgets/lunac_controls.dart';
import 'canonical_path.dart';
import 'chat/chat_session_sidebar.dart';
import 'code_editor.dart';
import 'folder_picker.dart';
import 'markdown_preview_view.dart';
import 'preview_state.dart';
import 'side_chat.dart';
import 'terminal_panel.dart';

part 'computer_use_canvas.dart';

/// 面板外部的预览指令通道（用户 2026-12-02：消除 1 秒 FFI 轮询的滞后）。
///
/// `ChatPanel` 持有同一个 controller，在 agent 事件到达的那一刻直接开标签 / 刷新；
/// 面板还没挂上时指令先排队，等 `SandboxPanel(embedded: true)` 出现后按序补上。
class SandboxController {
  _SandboxPanelState? _panel;
  final List<void Function(_SandboxPanelState)> _pending = [];

  /// 面板挂载 / 卸载由 `_SandboxPanelState` 自己调用（同库私有入口）。
  void _attach(_SandboxPanelState panel) {
    _panel = panel;
    if (_pending.isEmpty) {
      return;
    }
    final queued = List<void Function(_SandboxPanelState)>.of(_pending);
    _pending.clear();
    for (final op in queued) {
      op(panel);
    }
  }

  void _detach(_SandboxPanelState panel) {
    if (identical(_panel, panel)) {
      _panel = null;
    }
  }

  void _run(void Function(_SandboxPanelState) op) {
    final panel = _panel;
    if (panel != null) {
      op(panel);
      return;
    }
    if (_pending.length >= 40) {
      _pending.removeAt(0);
    }
    _pending.add(op);
  }

  /// 打开 / 切换一条预览标签（`file` / `change` / `app` / `url` / `workspace`）。
  void openTab(PreviewTabRequest request) => _run((panel) {
    final title = request.title.trim().isEmpty ? request.kind : request.title;
    panel._applyPreviewRequest(
      PreviewTabRequest(
        title: title,
        kind: request.kind,
        target: request.target,
      ),
    );
  });

  /// 打开某个文件的 diff 标签（AI 改动的文件卡 / 抽屉里的一行）。
  void openChange(String path) => _run((panel) => panel._openChangeTab(path));

  /// 打开某个文件的只读内容标签（绝对 / 相对路径都认）。
  void openFile(String path) => _run((panel) => panel._openPathTab(path));

  /// 打开 / 聚焦「侧对话」标签（CMD-073：侧对话内嵌成预览标签）。
  void openSideChat() => _run((panel) => panel._openSideChatTab());

  /// 打开一条 URL 标签。
  void openUrl(String url) => _run((panel) => panel._openUrlTab(url));

  /// 重新读一遍状态 / 清单（写类工具成功后调用）。
  void refreshWorkspace() => _run((panel) => panel._refresh());
}

/// Windows 路径去重键：大小写不敏感 + `/` 与 `\` 统一 + 相对路径按工作区解析。
///
/// 同一个文件经不同来源（AI 绝对路径 / 浏览树相对路径 / 大小写不一的盘符）到达时，
/// 不能再开第二个标签 —— 用户看到的是「同一个文件出现两遍」。规则与
/// `chat_model.noteChangedFile` 共用同一份实现（`canonical_path.dart`），否则
/// 「列表里合并了、标签又开出两个」。
String normalizePathKey(String path, [String workspace = '']) =>
    canonicalFileKey(path, workspace);

/// 截断到 1 MiB 时，末尾可能停在一个多字节 UTF-8 字符中间。把那段不完整的
/// 序列去掉再解码，大文本文件就不会被误判成二进制。
List<int> trimIncompleteUtf8(List<int> bytes) {
  var end = bytes.length;
  var i = end - 1;
  var continuation = 0;
  while (i >= 0 && (bytes[i] & 0xC0) == 0x80) {
    i--;
    continuation++;
    if (continuation > 3) {
      return bytes;
    }
  }
  if (i < 0) {
    return bytes;
  }
  final lead = bytes[i];
  final int need;
  if ((lead & 0x80) == 0) {
    need = 1;
  } else if ((lead & 0xE0) == 0xC0) {
    need = 2;
  } else if ((lead & 0xF0) == 0xE0) {
    need = 3;
  } else if ((lead & 0xF8) == 0xF0) {
    need = 4;
  } else {
    return bytes; // 非法首字节：交给 utf8.decode 判定（会如实标 binary）
  }
  if (i + need <= end) {
    return bytes; // 序列完整（或本来就只有 ASCII）
  }
  return bytes.sublist(0, i);
}

/// 读取绝对路径文件的前 [capBytes] 字节（预览区用；只读、不复制）。
///
/// 大文件按字节截断后先裁掉不完整的多字节序列再解码 —— 否则 `utf8.decode` 会抛
/// 异常，一整个正常的 UTF-8 文本会被误标成「二进制」。
SandboxFile readAbsolutePreviewFile(
  String target, {
  int capBytes = 1024 * 1024,
}) {
  final path = target.trim();
  final name = path.split(RegExp(r'[\\/]')).last;
  try {
    final file = File(path);
    final stat = file.statSync();
    if (stat.type == FileSystemEntityType.notFound) {
      return SandboxFile(
        ok: false,
        kind: 'binary',
        path: path,
        name: name,
        error: '文件不存在',
      );
    }
    if (stat.type == FileSystemEntityType.directory) {
      return SandboxFile(
        ok: false,
        kind: 'binary',
        path: path,
        name: name,
        error: '不是文件',
      );
    }
    final lower = name.toLowerCase();
    if (const ['.png', '.jpg', '.jpeg', '.gif', '.webp', '.bmp', '.ico']
        .any(lower.endsWith)) {
      return SandboxFile(
        ok: true,
        kind: 'image',
        path: path,
        name: name,
        size: stat.size,
      );
    }
    final raf = file.openSync();
    List<int> bytes;
    try {
      bytes = raf.readSync(math.min(stat.size, capBytes));
    } finally {
      raf.closeSync();
    }
    final truncated = stat.size > capBytes;
    if (truncated) {
      bytes = trimIncompleteUtf8(bytes);
    }
    try {
      return SandboxFile(
        ok: true,
        kind: 'text',
        path: path,
        name: name,
        size: stat.size,
        truncated: truncated,
        text: utf8.decode(bytes),
      );
    } catch (_) {
      return SandboxFile(
        ok: true,
        kind: 'binary',
        path: path,
        name: name,
        size: stat.size,
      );
    }
  } catch (e) {
    hostLogWarn('[sandbox] 预览读取失败：$e');
    return SandboxFile(
      ok: false,
      kind: 'binary',
      path: path,
      name: name,
      error: '读取失败，详情见日志',
    );
  }
}

class SandboxPanel extends StatefulWidget {
  const SandboxPanel({
    super.key,
    this.onClose,
    this.loadStatus,
    this.loadListing,
    this.loadDir,
    this.loadFile,
    this.pullTabs,
    this.loadChangeDiff,
    this.saveFile,
    this.revertChangeFile,
    this.loadLayout,
    this.saveLayout,
    this.windowControls,
    this.embedded = false,
    this.controller,
    this.sideChatBuilder,
    this.pickWorkspace,
    this.applyWorkspace,
    this.aiBusy = false,
    this.sessions = const [],
    this.activeSessionId,
    this.runningSessionIds = const {},
    this.sessionActivities = const {},
    this.onSelectSession,
    this.onNewSession,
    this.onResumeSession,
    this.onDeleteSession,
  });

  /// 关闭窗口（窗口壳传 `close` 通道；内嵌使用时为 null）。
  final VoidCallback? onClose;

  /// `true` = 嵌在 AI 窗左侧的预览栏（Route A）：无圆角 / 无外框 / 不播展开动画，
  /// 也不画任何最小化 / 置顶 / 关窗键。
  final bool embedded;

  /// 0ms 指令通道：由 `ChatPanel` 持有，直接开 / 刷新标签。
  final SandboxController? controller;

  /// 独立窗的「置顶 / 最小化 / 关闭」（由 `plugin_window_main` 注入）。
  /// 非 null ⇒ 不再画「关闭」返回键，三个窗口键常驻右上角。
  final Widget? windowControls;

  /// 数据源（测试注入；默认走 rust 桥接）。
  final SandboxStatus? Function()? loadStatus;
  final SandboxListing? Function()? loadListing;

  /// 单层懒加载（测试注入；默认走 `listSandboxDir`）。空串 = 预览根。
  final SandboxDirListing? Function(String rel)? loadDir;
  final SandboxFile? Function(String path)? loadFile;

  /// 待开标签的来源（测试注入；默认走 Rust 进程内队列）。
  final List<PreviewTabRequest> Function()? pullTabs;

  /// 改动文件的 diff（测试注入；默认走 `change_review` 桥接）。
  final ChangeDiff? Function(String path)? loadChangeDiff;

  /// 保存注入（测试用）：返回 `true` = 已落盘。默认按路径直接写盘。
  final bool Function(String path, String content)? saveFile;

  /// 单文件撤销注入（测试用）：返回 `true` = 已还原。默认走 `revertChanges`。
  final bool Function(String path)? revertChangeFile;

  /// 布局（侧栏宽度 / 终端高度）读写注入（测试用）；默认走 `plugin_kv`。
  final String? Function(String key)? loadLayout;
  final void Function(String key, String value)? saveLayout;

  /// 「侧对话」标签的正文（由 `ChatPanel` 提供，复用同一个 `SideChatController`）。
  final Widget Function()? sideChatBuilder;

  /// 选择工作区目录的注入（测试用）；默认走统一 `folder_picker.dart`。
  final Future<String?> Function()? pickWorkspace;

  /// 工作区切换（null = 恢复默认沙箱）的回调；由 `ChatPanel` 落设置并重启 / 延后重启 AI。
  final Future<String?> Function(String? path)? applyWorkspace;

  /// AI 是否正在跑一个回合：手动换工作区时要提示「将在回合结束后生效」。
  final bool aiBusy;

  /// 并行会话元数据（CMD-098）：内嵌预览时在左树展示三级工作区会话树。
  final List<ChatHistoryMeta> sessions;
  final String? activeSessionId;
  final Set<String> runningSessionIds;

  /// 每个会话的实时活动（CMD-102），转发给 `WorkspaceSessionTree`。
  final Map<String, String> sessionActivities;
  final ValueChanged<String>? onSelectSession;
  final VoidCallback? onNewSession;
  final ValueChanged<String>? onResumeSession;
  final ValueChanged<String>? onDeleteSession;

  @override
  State<SandboxPanel> createState() => _SandboxPanelState();
}

class _SandboxPanelState extends State<SandboxPanel>
    with SingleTickerProviderStateMixin {
  SandboxStatus? _status;
  SandboxListing? _listing;
  String? _selected;
  SandboxFile? _file;
  Timer? _timer;
  Timer? _previewTimer;

  /// 预览标签（VS Code 风格）：`workspace` 常驻，文件 / 应用 / URL 按需加。
  final List<_PreviewTab> _tabs = [
    const _PreviewTab(id: 'workspace', title: '工作区', kind: 'workspace'),
  ];
  String _activeTabId = 'workspace';

  /// 文件标签的预览缓存（按 `file:<相对路径>` 存）。
  final Map<String, SandboxFile?> _tabFiles = {};

  /// 改动文件（`change:` 标签）的 diff 缓存。
  final Map<String, ChangeDiff?> _changeDiffs = {};

  /// 正在后台算 diff 的标签 id（显示轻量加载态，不冻 UI 线程）。
  final Set<String> _changeDiffLoading = <String>{};

  /// 每个标签自己的编辑缓冲（`CodeSyntaxController`，按需创建）。
  final Map<String, CodeSyntaxController> _editors = {};

  /// 保存基线：用来判断标签是否「有未保存修改」。
  final Map<String, String> _savedTexts = {};

  /// 有未保存修改的标签 id。
  final Set<String> _dirtyTabs = {};

  /// CMD-118：强制走「源码」的 Markdown 标签 id。
  ///
  /// 缺省：`.md` / `.markdown` 文件开在**渲染后的预览**；点顶栏「源码」才把这个
  /// 标签记进来（切回 `LunacCodeEditor`），再点「预览」把它移出去。
  final Set<String> _markdownSourceTabs = {};

  /// 标签的预览形态：`edit`（可编辑代码）/ `diff`（红绿对比）。
  final Map<String, String> _previewModes = {};

  /// 当前跳到第几处改动（0 起）。
  final Map<String, int> _hunkIndex = {};

  /// Diff 正文的滚动控制器（跳转到某一处改动）。
  final ScrollController _diffScroll = ScrollController();

  /// 终端标签栏的操作入口（顶栏「终端」菜单 / 右键「在终端中打开」）。
  final GlobalKey<TerminalViewState> _terminalKey =
      GlobalKey<TerminalViewState>();

  /// 默认 shell（`powershell` / `cmd`），经 `plugin_kv` 持久化。
  String _terminalShell = 'powershell';

  /// 每个文件标签的编辑器 key（顶栏「查找 / 替换」要直接打开浮条）。
  final Map<String, GlobalKey<LunacCodeEditorState>> _editorKeys = {};

  /// 侧对话标签的固定 id（不随文件去重）。
  static const String _sideChatTabId = 'side_chat';

  /// CMD-070B：预览侧栏视图。`null` = 跟随默认（项目工作区默认 `AI 改动`，
  /// 沙箱草稿默认 `全部文件`）；用户点过就固定。
  String? _treeView;

  /// `全部文件` 的单层懒加载缓存（相对路径 → 该层直接子项）。
  final Map<String, SandboxDirListing?> _dirListings = {};

  /// 已展开的目录（懒加载：展开一层才取一层，不设 2000 条上限）。
  final Set<String> _expandedDirs = {};

  /// 目录缓存的根路径：工作区切换后旧缓存必须整个丢掉。
  String _dirRootPath = '';

  /// 终端面板（用户 2026-11-15：不做成标签，放在文件显示区**下方**）。
  ///
  /// `_terminalEverOpened` 只用于「点过才起进程」——面板一打开就 spawn 一个 shell 不合适。
  /// 收起时组件仍挂在树上（`Visibility` + `maintainState`），所以输出继续进缓冲、展开即续上。
  bool _terminalOpen = false;
  bool _terminalEverOpened = false;
  double _terminalHeight = 220;
  static const double _terminalMinHeight = 90;
  static const double _terminalMaxHeight = 560;

  /// 工作区文件列表的宽度（逻辑像素）：可左右拖，拖到最小直接收起（0），
  /// 收起后点左侧最上方的「工作区」图标恢复默认宽度（用户 2026-11-14 要求）。
  static const double _explorerDefaultWidth = 210;
  static const double _explorerMinWidth = 110;
  static const double _explorerMaxWidth = 420;
  double _explorerWidth = _explorerDefaultWidth;

  /// 标签条的横向滚动（滚轮 / 下方滚动条共用）。
  final ScrollController _tabScroll = ScrollController();

  String? _message;
  bool _error = false;
  bool _confirmClear = false;
  Timer? _confirmTimer;
  bool _busy = false;

  /// 预览根是不是用户选的项目（只读）。项目根下禁用新建 / 改名 / 删除 / 清空。
  /// 状态与清单谁先刷新都可能：任一说是项目就按只读处理，避免短暂露出可写按钮。
  bool get _readOnly =>
      (_status?.readOnly == true) || (_listing?.readOnly == true);

  /// 应用预览（一档缩略图 / 二档停靠）。
  AppCapture? _appShot;
  Uint8List? _appBytes;
  String? _appError;
  bool _appDocked = false;
  Timer? _appTimer;

  /// 抓帧代号：1.5 秒一轮可能重叠，只有最新一轮的结果能落到界面。
  int _appGen = 0;

  /// 上一帧的签名（路径 + 尺寸 + 错误）：没变就不重建面板。
  String _appFrameSignature = '';
  final GlobalKey _appBodyKey = GlobalKey();

  /// CMD-109：当前展开着下拉菜单的那颗顶栏动作按钮（`file` / `term` /
  /// `session` / `sidebar`）。命中项的按钮保持「锁展开」外观，直到菜单关闭。
  String? _openMenuKey;

  /// 「从粘合线向左拉开」的展开动画（只在独立窗口里播；窗口本身已经是最终尺寸，
  /// 动画只做内容裁剪，避免逐帧 SetWindowPos 重建 swapchain）。
  late final AnimationController _reveal = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 180),
    value: 1,
  );

  @override
  void initState() {
    super.initState();
    // 用户 2026-11-22：预览区关掉再打开要回到上次的标签与当前标签，而不是重置成
    // 只有「工作区」。状态存 `ModuleData/plugins/sandbox/kv.json`（跨引擎可读）。
    _restorePreviewState();
    _restoreLayoutState();
    // CMD-131：首帧**不再同步扫盘**。`_refresh()` 会串行跑两次同步 FFI
    // （`lunac_sandbox_status` + `lunac_sandbox_listing`，后者要把工作区目录整个
    // 走一遍），压在「展开预览工作区」的点击栈里 —— 目录越大越像卡死。推迟到首帧
    // 之后：面板先按已恢复的标签画出来，扫描结果到了再 setState 填内容。
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _refresh();
      }
    });
    // 与详细搜索同频率：2 秒一轮，窗口关闭即停。
    _timer = Timer.periodic(const Duration(seconds: 2), (_) => _refresh());
    // agent 的 `Preview` 工具事件经 Rust 进程内队列转交；1 秒取一次。
    _previewTimer = Timer.periodic(
      const Duration(seconds: 1),
      (_) => _pullPreviewTabs(),
    );
    // 应用标签的缩略图：1.5 秒抓一帧（低频，几乎不占 CPU / GPU）。
    // 只在 `'app'` 标签激活时才存在（P1-3）：其它标签下连 FFI 抓帧都不该发生。
    _syncAppTimer();
    // 独立窗口（窗口壳传了 onClose）第一次出现时播展开动画；内嵌面板不播。
    if (widget.onClose != null && !widget.embedded) {
      _reveal.value = 0;
      _reveal.forward();
    }
    widget.controller?._attach(this);
  }

  @override
  void dispose() {
    widget.controller?._detach(this);
    _timer?.cancel();
    _previewTimer?.cancel();
    _confirmTimer?.cancel();
    _appTimer?.cancel();
    if (_appDocked) {
      unawaited(undockAppWindow());
    }
    // 终端是进程级会话池：切标签不关（`TerminalView` 卸载后 Rust 继续缓冲输出），
    // 只有整个预览窗关掉时才收掉这些 shell（CMD-070B 多标签）。
    for (final info in listTerminalSessions()) {
      stopTerminal(id: info.id);
    }
    _reveal.dispose();
    _tabScroll.dispose();
    _diffScroll.dispose();
    for (final editor in _editors.values) {
      editor.dispose();
    }
    _editors.clear();
    super.dispose();
  }

  /// 应用标签激活时才有抓帧定时器；切走立刻停掉（P1-3）。
  ///
  /// 这样「非应用标签」下不会每 1.5 秒跑一次跨进程抓帧 FFI —— 那些工作纯属浪费，
  /// 而且抓到的帧根本不会被画出来。
  void _syncAppTimer() {
    final tab = _tabs.isEmpty
        ? null
        : _tabs.firstWhere(
            (t) => t.id == _activeTabId,
            orElse: () => _tabs.first,
          );
    final wanted = tab?.kind == 'app';
    if (wanted) {
      if (_appTimer != null) {
        return;
      }
      _appTimer = Timer.periodic(
        const Duration(milliseconds: 1500),
        (_) => _refreshAppShot(),
      );
      // 刚切过来：立刻抓一帧，先显出一张真图。
      unawaited(_refreshAppShot());
      return;
    }
    _appTimer?.cancel();
    _appTimer = null;
  }

  void _refresh() {
    final status = _readStatus();
    // CMD-073：`全部文件` 是单层懒加载，2 秒一轮绝不能再去递归扫 2000+ 条 -
    // 根层由 `_dirListing('')` 按需取，轮询只负责状态与当前打开的文件。
    final lazyTree = _treeViewNow == 'all';
    final listing = lazyTree && _listing != null ? _listing : _readListing();
    if (!mounted) {
      return;
    }
    // CMD-070B：工作区换了 ⇒ 单层目录缓存 / 展开集合全部作废（旧相对路径不再成立）。
    final root = status?.path ?? listing?.path ?? '';
    if (root != _dirRootPath) {
      _dirRootPath = root;
      _dirListings.clear();
      _expandedDirs.clear();
    }
    final selected = _selected;
    SandboxFile? file;
    if (selected != null) {
      // 关键：**不再因为文件不在（被 2000 条截断的）全量清单里就把 `_selected`
      // 清掉**。直接读这个文件本身；读不到就保留旧画面，用户不会被踢回工作区。
      final fresh = _readFile(selected);
      if (fresh != null && fresh.ok) {
        file = fresh;
      }
    }
    // 有未保存修改的标签：轮询绝不覆盖编辑缓冲（`_file` 只用于元信息）。
    final dirty = _dirtyTabs.contains(_activeTabId);
    // 2 秒一轮的轮询：状态 / 列表没变就不重建这 2,100 行的面板（P1-3）。
    final changed =
        _status != status ||
        !_sameListing(_listing, listing) ||
        (!dirty && file != null && !_sameFile(_file, file));
    if (!changed) {
      return;
    }
    setState(() {
      _status = status;
      _listing = listing;
      if (!dirty && file != null) {
        _file = file;
      }
    });
  }

  /// 目录列表逐条比对（路径 / 是否目录 / 大小 / 修改时间），含错误行。
  bool _sameListing(SandboxListing? a, SandboxListing? b) {
    if (a == null || b == null) {
      return a == b;
    }
    if (a.error != b.error || a.entries.length != b.entries.length) {
      return false;
    }
    if (a.usedBytes != b.usedBytes ||
        a.readOnly != b.readOnly ||
        a.truncated != b.truncated) {
      return false;
    }
    for (var i = 0; i < a.entries.length; i++) {
      final left = a.entries[i];
      final right = b.entries[i];
      if (left.path != right.path ||
          left.isDir != right.isDir ||
          left.size != right.size ||
          left.modifiedMs != right.modifiedMs) {
        return false;
      }
    }
    return true;
  }

  bool _sameFile(SandboxFile? a, SandboxFile? b) {
    if (a == null || b == null) {
      return a == b;
    }
    return a.path == b.path &&
        a.text == b.text &&
        a.size == b.size &&
        a.truncated == b.truncated &&
        a.error == b.error;
  }

  SandboxStatus? _readStatus() =>
      widget.loadStatus?.call() ?? readSandboxStatus();

  SandboxListing? _readListing() =>
      widget.loadListing?.call() ?? readSandboxListing();

  SandboxFile? _readFile(String path) =>
      widget.loadFile?.call(path) ?? readSandboxFile(path);

  /// 预览标签里的文件：相对路径走沙箱根；绝对路径（AI 产出 / 修改）直接读原文件，
  /// **不复制到沙箱**。仅读前 1 MiB，截断时裁掉不完整的 UTF-8 序列；真二进制如实标 binary。
  SandboxFile? _readPreviewFile(String target) {
    if (!_isAbsolutePath(target)) {
      return _readFile(target);
    }
    return readAbsolutePreviewFile(target);
  }

  void _select(SandboxEntry entry) {
    if (entry.isDir) {
      return;
    }
    _selectPath(entry.path);
  }

  void _clear() {
    if (_busy) {
      return;
    }
    if (_readOnly) {
      setState(() {
        _error = true;
        _message = '项目工作区是只读的：让 AI 通过 Write / Edit 修改，或切回沙箱草稿再清空';
      });
      return;
    }
    if (!_confirmClear) {
      setState(() {
        _confirmClear = true;
        _message = '再点一次「确认清空」：沙箱草稿里的文件会全部删除';
        _error = false;
      });
      _confirmTimer?.cancel();
      _confirmTimer = Timer(const Duration(seconds: 4), () {
        if (!mounted) {
          return;
        }
        setState(() => _confirmClear = false);
      });
      return;
    }
    _confirmTimer?.cancel();
    setState(() {
      _busy = true;
      _confirmClear = false;
      _message = '正在清空…';
      _error = false;
    });
    final result = clearSandbox();
    if (!mounted) {
      return;
    }
    setState(() {
      _busy = false;
      _error = !result.ok;
      _message = result.ok
          ? '已清空（删除 ${result.removed} 项）'
          : '清空未完成（失败 ${result.failed} 项）：${result.error}';
      _selected = null;
      _file = null;
    });
    _refresh();
  }

  String? get _rootPath => _status?.path.isNotEmpty == true
      ? _status!.path
      : _listing?.path.isNotEmpty == true
      ? _listing!.path
      : null;

  @override
  Widget build(BuildContext context) {
    final panel = _buildPanelBody();
    if (widget.onClose == null || widget.embedded) {
      return panel;
    }
    // 独立窗口：面板从粘合线（窗口右缘）向左「拉开」，窗口本身已在最终尺寸。
    //
    // 2026-11-21：原实现每帧改 `SizedBox.width` + `OverflowBox`，等于让整棵预览
    // 面板（文件树 / 终端 / 列表）每帧重新布局一次，打开动画明显卡顿。这里改成
    // `FractionalTranslation`：只做**绘制平移**，子树尺寸不变、不触发布局，
    // 由外层 `ClipRect` 裁掉滑出窗口的部分。
    return ClipRect(
      child: AnimatedBuilder(
        animation: _reveal,
        builder: (context, child) {
          final t = Curves.easeOutCubic.transform(_reveal.value);
          if (t >= 0.999) {
            return child!;
          }
          return FractionalTranslation(
            translation: Offset(1 - t, 0),
            child: child,
          );
        },
        child: panel,
      ),
    );
  }

  Widget _buildPanelBody() {
    return CallbackShortcuts(
      // Ctrl+` 展开 / 收起底部终端（VS Code 同键位）。
      bindings: {
        const SingleActivator(LogicalKeyboardKey.backquote, control: true):
            _toggleTerminal,
      },
      child: Focus(
        autofocus: false,
        child: Container(
          decoration: BoxDecoration(
            color: LunacColors.surface,
            // 内嵌在 AI 窗左侧：干净平面，不再画圆角 / 外框（单窗一体化）。
            border: widget.embedded
                ? null
                : Border.all(color: LunacColors.border),
            borderRadius: widget.embedded ? null : BorderRadius.circular(12),
          ),
          clipBehavior: Clip.antiAlias,
          child: Column(
            children: [
              _buildHeader(),
              Divider(height: 1, color: LunacColors.border),
              Expanded(
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (_explorerWidth > 1) ...[
                      SizedBox(width: _explorerWidth, child: _buildExplorer()),
                      _buildExplorerSplitter(),
                    ] else
                      _buildExplorerRail(),
                    Expanded(
                      child: Column(
                        children: [
                          _buildTabBar(),
                          Divider(height: 1, color: LunacColors.border),
                          Expanded(child: _buildActiveTab()),
                          if (_message != null) _buildMessage(),
                          // 终端：文件显示区下方的常驻面板（用户 2026-11-15）。
                          if (_terminalEverOpened) ...[
                            if (_terminalOpen) _buildTerminalSplitter(),
                            Visibility(
                              visible: _terminalOpen,
                              maintainState: true,
                              child: SizedBox(
                                height: _terminalHeight,
                                child: TerminalView(
                                  key: _terminalKey,
                                  cwd: _rootPath,
                                  initialShell: _terminalShell,
                                  loadPref: _loadLayout,
                                  savePref: (key, value) {
                                    _terminalShell = value == 'cmd'
                                        ? 'cmd'
                                        : 'powershell';
                                    _writeLayoutText(key, value);
                                  },
                                ),
                              ),
                            ),
                          ],
                        ],
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildHeader() {
    final root = _rootPath;
    return Padding(
      key: const ValueKey('preview-action-bar'),
      padding: const EdgeInsets.fromLTRB(10, 4, 12, 4),
      child: Row(
        children: [
          // 内嵌模式才画「关闭」返回键；独立窗的三个窗口键放**右上角**（用户 2026-11-20 口径）。
          // Route A 的内嵌预览不画任何窗口键（整个 AI 窗只有聊天侧右上角那一组）。
          if (!widget.embedded &&
              widget.windowControls == null &&
              widget.onClose != null)
            IconButton(
              tooltip: '关闭（Esc）',
              icon: const Icon(Icons.arrow_back, size: 18),
              color: LunacColors.textDim,
              visualDensity: VisualDensity.compact,
              onPressed: widget.onClose,
            ),
          if (!widget.embedded) ...[
            const SizedBox(width: 2),
            Text(
              '受控工作区',
              style: TextStyle(
                color: LunacColors.text,
                fontSize: 14,
                fontWeight: FontWeight.w600,
              ),
            ),
            if (_readOnly) ...[
              const SizedBox(width: 6),
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
                decoration: BoxDecoration(
                  color: LunacColors.surfaceHover,
                  borderRadius: BorderRadius.circular(4),
                  border: Border.all(color: LunacColors.border),
                ),
                child: Text(
                  '项目 · 只读',
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
              ),
            ],
            const SizedBox(width: 8),
          ],
          // CMD-102：4 个工作区动作按钮从右上角挪到**左上角**，统一走
          // `HoverRevealActionButton`（静默只露图标，悬停从左中点描边展开文字）。
          _previewMenuButton(
            key: 'preview-menu-file',
            lockKey: 'file',
            tooltip: '文件',
            icon: Icons.description_outlined,
            items: const [
              PopupMenuItem(value: 'save', child: Text('保存当前文件（Ctrl+S）')),
              PopupMenuItem(value: 'save-all', child: Text('全部保存')),
              PopupMenuDivider(),
              PopupMenuItem(value: 'new-file', child: Text('新建文件…')),
              PopupMenuItem(value: 'new-dir', child: Text('新建文件夹…')),
              PopupMenuDivider(),
              PopupMenuItem(value: 'find', child: Text('查找（Ctrl+F）')),
              PopupMenuItem(value: 'replace', child: Text('查找并替换（Ctrl+H）')),
              PopupMenuDivider(),
              PopupMenuItem(value: 'refresh', child: Text('刷新工作区')),
              PopupMenuItem(value: 'reveal-workspace', child: Text('在资源管理器中打开工作区')),
            ],
            onSelected: _handleFileMenu,
          ),
          _previewMenuButton(
            key: 'preview-menu-terminal',
            lockKey: 'term',
            tooltip: '终端',
            icon: Icons.terminal,
            items: [
              PopupMenuItem(
                value: 'toggle',
                child: Text(_terminalOpen ? '收起底部终端（Ctrl+`）' : '展开底部终端（Ctrl+`）'),
              ),
              const PopupMenuDivider(),
              const PopupMenuItem(value: 'new-ps', child: Text('新建 PowerShell 终端')),
              const PopupMenuItem(value: 'new-cmd', child: Text('新建 CMD 终端')),
              const PopupMenuItem(value: 'clear', child: Text('清空当前终端')),
              const PopupMenuItem(value: 'close-all', child: Text('关闭全部终端')),
              const PopupMenuDivider(),
              CheckedPopupMenuItem(
                value: 'default-ps',
                checked: _terminalShell == 'powershell',
                child: const Text('默认 Shell：PowerShell'),
              ),
              CheckedPopupMenuItem(
                value: 'default-cmd',
                checked: _terminalShell == 'cmd',
                child: const Text('默认 Shell：CMD'),
              ),
            ],
            onSelected: _handleTerminalMenu,
          ),
          _previewMenuButton(
            key: 'preview-menu-session',
            lockKey: 'session',
            tooltip: '会话',
            icon: Icons.window_outlined,
            items: const [
              PopupMenuItem(
                value: 'new-computer',
                child: Text('新建「计算机 / 浏览器会话」标签页'),
              ),
              PopupMenuItem(value: 'close-computer', child: Text('关闭活跃计算机会话')),
            ],
            onSelected: _handleSessionMenu,
          ),
          HoverRevealActionButton(
            key: const ValueKey('preview-sidebar-toggle'),
            icon: _explorerWidth > 1
                ? Icons.view_sidebar_outlined
                : Icons.view_sidebar,
            label: '侧栏',
            tooltip: _explorerWidth > 1 ? '折叠侧栏' : '展开侧栏',
            // CMD-109：侧栏开关不是下拉菜单，但同样纳入锁定键位台账，
            // 保证同一时刻只有一颗按钮处于展开态。
            lockedExpanded: _openMenuKey == 'sidebar',
            onPressed: () {
              setState(() => _openMenuKey = 'sidebar');
              setState(() {
                _explorerWidth = _explorerWidth > 1 ? 0 : _explorerDefaultWidth;
              });
              _saveExplorerWidth();
              // 折叠 / 展开是一次性动作，不等菜单关闭 —— 下一帧就解锁，
              // 让外观回到悬停驱动的常态。
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (mounted) {
                  setState(() => _openMenuKey = null);
                }
              });
            },
          ),
          // 标题 / 工作区路径吃掉剩余宽度；内嵌预览把宽度全留给右侧「清空」。
          if (!widget.embedded)
            Expanded(
              child: root == null
                  ? const SizedBox.shrink()
                  : Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 8),
                      child: Tooltip(
                        message: root,
                        child: Text(
                          root,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: LunacColors.textMuted,
                            fontSize: 11,
                          ),
                        ),
                      ),
                    ),
            )
          else
            const Spacer(),
          if (!_readOnly)
            LunacButton(
              label: _confirmClear ? '确认清空' : '清空',
              tone: _confirmClear
                  ? LunacButtonTone.danger
                  : LunacButtonTone.secondary,
              compact: true,
              onPressed: _busy ? null : _clear,
            ),
          // 独立窗：置顶 / 最小化 / 关闭 常驻右上角（内嵌预览一律不画）。
          if (widget.windowControls != null && !widget.embedded) ...[
            const SizedBox(width: 2),
            widget.windowControls!,
          ],
        ],
      ),
    );
  }

  Widget _buildUsage() {
    final status = _status;
    final listing = _listing;
    if (status == null && listing == null) {
      return Padding(
        padding: EdgeInsets.symmetric(horizontal: 14, vertical: 10),
        child: Text(
          '不可用（rust 桥接未加载）',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    }
    final used = status?.usedBytes ?? listing?.usedBytes ?? 0;
    final files = status?.fileCount ?? 0;
    final dirs = status?.dirCount ?? 0;
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 6, 14, 6),
      child: Row(
        children: [
          Text(
            _formatBytes(used),
            style: TextStyle(color: LunacColors.textDim, fontSize: 12),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              '$files 个文件 · $dirs 个目录',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          ),
          if (status?.truncated == true)
            Text(
              '条目过多，用量为下限',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
        ],
      ),
    );
  }

  /// 工作区与右侧标签区的分隔条：左右拖动改宽度，拖到最小直接收起。
  Widget _buildExplorerSplitter() {
    return MouseRegion(
      cursor: SystemMouseCursors.resizeLeftRight,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onHorizontalDragUpdate: (details) {
          setState(() {
            _explorerWidth = (_explorerWidth + details.delta.dx).clamp(
              0.0,
              _explorerMaxWidth,
            );
          });
        },
        onHorizontalDragEnd: (_) {
          if (_explorerWidth < _explorerMinWidth * 0.6) {
            setState(() => _explorerWidth = 0);
          }
          _saveExplorerWidth();
        },
        child: Container(
          width: 5,
          alignment: Alignment.center,
          child: Container(width: 1, color: LunacColors.border),
        ),
      ),
    );
  }

  /// 工作区收起后的窄条：最上方就是「工作区」入口，点一下恢复默认宽度。
  Widget _buildExplorerRail() {
    return Container(
      width: 30,
      decoration: BoxDecoration(
        border: Border(right: BorderSide(color: LunacColors.border)),
      ),
      child: Column(
        children: [
          const SizedBox(height: 6),
          Tooltip(
            message: '工作区（点开文件列表）',
            child: InkWell(
              borderRadius: BorderRadius.circular(4),
              onTap: () =>
                  setState(() => _explorerWidth = _explorerDefaultWidth),
              child: Padding(
                padding: const EdgeInsets.all(6),
                child: Icon(
                  Icons.folder_open,
                  size: 16,
                  color: LunacColors.textDim,
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// 左侧资源管理器（VS Code 风格）：目录可折叠、文件点开进右侧标签。
  Widget _buildExplorer() {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // 标题栏：工作区图标 + 路径（中间省略，Tooltip 看全路径）+ 手动更换工作区。
        GestureDetector(
          behavior: HitTestBehavior.opaque,
          onSecondaryTapDown: (details) =>
              _showRootMenu(details.globalPosition),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(6, 4, 0, 4),
            child: Row(
              children: [
                Icon(Icons.folder_open, size: 14, color: LunacColors.textDim),
                const SizedBox(width: 5),
                Text(
                  '工作区',
                  style: TextStyle(
                    color: LunacColors.textDim,
                    fontSize: 11,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(width: 4),
                Expanded(
                  child: Tooltip(
                    message: _sandboxRoot.isEmpty ? '未选择工作区' : _sandboxRoot,
                    child: Text(
                      _middleEllipsis(_sandboxRoot, 28),
                      key: const ValueKey('preview-workspace-path'),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 10,
                      ),
                    ),
                  ),
                ),
                IconButton(
                  key: const ValueKey('preview-workspace-switch'),
                  tooltip: '更换工作区',
                  icon: const Icon(Icons.drive_folder_upload_outlined, size: 14),
                  color: LunacColors.textMuted,
                  visualDensity: VisualDensity.compact,
                  padding: EdgeInsets.zero,
                  constraints: const BoxConstraints(
                    minWidth: 20,
                    minHeight: 22,
                  ),
                  onPressed: _pickWorkspaceFromPreview,
                ),
                IconButton(
                  tooltip: '新建文件 / 文件夹',
                  icon: const Icon(Icons.add, size: 14),
                  color: LunacColors.textMuted,
                  visualDensity: VisualDensity.compact,
                  padding: EdgeInsets.zero,
                  constraints: const BoxConstraints(
                    minWidth: 20,
                    minHeight: 22,
                  ),
                  onPressed: () async {
                    final box =
                        context.findRenderObject() as RenderBox?;
                    final offset = box == null
                        ? Offset.zero
                        : box.localToGlobal(Offset.zero);
                    await _showRootMenu(offset);
                  },
                ),
              ],
            ),
          ),
        ),
        // CMD-070B：两档视图 —— `AI 改动`（只列 AI 动过的文件）与
        // `全部文件`（单层懒加载，展开一层取一层，无 2000 条上限）。
        _buildTreeTabs(),
        Divider(height: 1, color: LunacColors.border),
        Expanded(
          child: _treeViewNow == 'ai'
              ? _buildAiChangesList()
              : (_treeViewNow == 'sessions' ? _buildSessionTree() : _buildLazyTree()),
        ),
      ],
    );
  }

  /// 是否展示 CMD-098 的会话树：内嵌预览 + 有会话数据 / 回调时才有第三档。
  bool get _hasSessionTree =>
      widget.embedded &&
      (widget.sessions.isNotEmpty || widget.onSelectSession != null);

  /// 当前生效的侧栏视图：项目工作区默认 `AI 改动`，草稿区默认 `全部文件`；
  /// 有并行会话时优先 `会话`（Antigravity 风格：先看多会话，再看文件）。
  String get _treeViewNow {
    if (_treeView != null) {
      return _treeView!;
    }
    if (_hasSessionTree) {
      return 'sessions';
    }
    return _readOnly ? 'ai' : 'all';
  }

  Widget _buildTreeTabs() {
    final view = _treeViewNow;
    Widget tab(String id, String label) {
      final active = view == id;
      return Expanded(
        child: InkWell(
          key: ValueKey('preview-tree-tab-$id'),
          borderRadius: BorderRadius.circular(5),
          onTap: () => setState(() => _treeView = id),
          child: Container(
            padding: const EdgeInsets.symmetric(vertical: 4),
            alignment: Alignment.center,
            decoration: BoxDecoration(
              color: active
                  ? LunacColors.surfaceHover
                  : Colors.transparent,
              border: Border.all(
                color: active ? LunacColors.divider : LunacColors.border,
              ),
              borderRadius: BorderRadius.circular(5),
            ),
            child: Text(
              label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                color: active ? LunacColors.text : LunacColors.textMuted,
                fontSize: 10.5,
                fontWeight: active ? FontWeight.w600 : FontWeight.w400,
              ),
            ),
          ),
        ),
      );
    }

    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 2, 8, 6),
      child: Row(
        children: [
          if (_hasSessionTree) ...[
            tab('sessions', '会话'),
            const SizedBox(width: 4),
          ],
          tab('ai', 'AI 改动'),
          const SizedBox(width: 4),
          tab('all', '全部文件'),
        ],
      ),
    );
  }

  /// 会话树（CMD-098）：工作区 -> 并行会话 -> 该会话修改的文件。
  ///
  /// 点文件叶子直接开预览标签（`_selectPath` 支持绝对路径），与「AI 改动」
  /// 列表走同一条 `_applyPreviewRequest` 通路。
  Widget _buildSessionTree() {
    return WorkspaceSessionTree(
      sessions: widget.sessions,
      activeSessionId: widget.activeSessionId,
      runningSessionIds: widget.runningSessionIds,
      sessionActivities: widget.sessionActivities,
      onSelectSession: widget.onSelectSession,
      onNewSession: widget.onNewSession,
      onResumeSession: widget.onResumeSession,
      onDeleteSession: widget.onDeleteSession,
      onOpenFile: (path) => _selectPath(path),
      // 上方已有 `会话 | AI 改动 | 全部文件` 分段条，内层不再重复一行标题。
      showHeader: false,
    );
  }

  /// `AI 改动`：只列 AI 新建 / 修改 / 删除过的文件（工作区相对路径 + 行数徽标）。
  List<_AiChangeRow> get _aiChangeRows {
    final rows = <_AiChangeRow>[];
    final seen = <String>{};
    for (final tab in _artifactTabs) {
      final key = normalizePathKey(tab.target, _rootPath ?? '');
      if (!seen.add(key)) {
        continue;
      }
      final diff = _changeDiffs[tab.id];
      rows.add(
        _AiChangeRow(
          path: tab.target,
          name: tab.title.isEmpty
              ? tab.target.split(RegExp(r'[\\/]')).last
              : tab.title,
          relativePath: _relativeSandboxPath(tab.target),
          added: diff != null && diff.ok ? diff.added : null,
          removed: diff != null && diff.ok ? diff.removed : null,
          modifiedMs: diff?.modifiedMs ?? 0,
          created: diff != null && diff.ok && !diff.existed,
          deleted: diff != null && !diff.ok && diff.existed == false,
        ),
      );
    }
    // CMD-073：最近改动的排最前（`modified_ms` 倒序）；同一毫秒按路径稳定排序。
    rows.sort((a, b) {
      final byTime = b.modifiedMs.compareTo(a.modifiedMs);
      if (byTime != 0) {
        return byTime;
      }
      return a.relativePath.toLowerCase().compareTo(
        b.relativePath.toLowerCase(),
      );
    });
    return rows;
  }

  /// 路径中间省略（保留盘符 / 末尾目录，避免只看到 `C:\...`）。
  String _middleEllipsis(String value, int maxChars) {
    final text = value.trim();
    if (text.length <= maxChars) {
      return text;
    }
    final keep = maxChars - 3;
    final head = (keep / 2).ceil();
    final tail = keep - head;
    return '${text.substring(0, head)}...${text.substring(text.length - tail)}';
  }

  /// 手动「更换工作区」：统一 `folder_picker.dart`，**永远弹确认**（从不自动放行）。
  Future<void> _pickWorkspaceFromPreview() async {
    final picker = widget.pickWorkspace;
    final picked = picker != null
        ? await picker()
        : await pickFolderDialog(
            context,
            title: '更换工作区',
            initialPath: _sandboxRoot,
          );
    if (!mounted || picked == null || picked.trim().isEmpty) {
      return;
    }
    await _applyWorkspacePath(picked.trim());
  }

  /// 应用工作区切换（[path] 为 null = 恢复默认沙箱）。
  Future<void> _applyWorkspacePath(String? path) async {
    final label = path == null || path.isEmpty ? '默认沙箱' : path;
    final ok = await _confirmWorkspace(label);
    if (!ok || !mounted) {
      return;
    }
    final apply = widget.applyWorkspace;
    if (apply == null) {
      _setMessage('当前环境不支持切换工作区', error: true);
      return;
    }
    final error = await apply(path);
    if (!mounted) {
      return;
    }
    if (error != null) {
      _setMessage(error, error: true);
      return;
    }
    // 旧工作区的相对路径标签 / 单层缓存全部作废；绝对路径文件标签仍原地引用。
    setState(() {
      _dirListings.clear();
      _expandedDirs.clear();
      _changeDiffs.clear();
      final doomed = [
        for (final tab in _tabs)
          if (tab.kind == 'file' && !_isAbsolutePath(tab.target)) tab,
      ];
      for (final tab in doomed) {
        _tabs.remove(tab);
        _forgetTab(tab.id);
      }
      if (_tabs.every((tab) => tab.id != _activeTabId)) {
        _activeTabId = _tabs.isEmpty ? 'workspace' : _tabs.first.id;
      }
      _selected = null;
      _file = null;
    });
    _refresh();
    _setMessage(
      widget.aiBusy
          ? '已通知运行中的 AI：当前回合结束后切换工作区（${_middleEllipsis(label, 60)}）'
          : '工作区已切换：${_middleEllipsis(label, 60)}',
    );
  }

  Future<bool> _confirmWorkspace(String label) async {
    final result = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        backgroundColor: LunacColors.background,
        title: Text(
          '更换工作区',
          style: TextStyle(color: LunacColors.text, fontSize: 13.5),
        ),
        content: Text(
          'AI 的读写目录与左侧预览都会切到：\n$label\n\n'
          '${widget.aiBusy ? 'AI 正在运行：切换会在当前回合结束后生效。\n\n' : ''}'
          '已打开的绝对路径文件标签保持不动。',
          style: TextStyle(
            color: LunacColors.textDim,
            fontSize: 12,
            height: 1.5,
          ),
        ),
        actions: [
          LunacButton(
            label: '取消',
            tone: LunacButtonTone.secondary,
            onPressed: () => Navigator.of(ctx).pop(false),
          ),
          LunacButton(
            label: '切换',
            tone: LunacButtonTone.primary,
            onPressed: () => Navigator.of(ctx).pop(true),
          ),
        ],
      ),
    );
    return result == true;
  }

  /// 绝对路径 → 工作区相对路径（不在工作区内就原样返回）。
  String _relativeSandboxPath(String path) {    final root = _sandboxRoot.replaceAll('/', r'\');
    final normalized = path.replaceAll('/', r'\');
    if (root.isEmpty) {
      return path;
    }
    final base = root.replaceFirst(RegExp(r'\\+$'), '');
    if (normalized.toLowerCase().startsWith('${base.toLowerCase()}\\')) {
      return normalized.substring(base.length + 1).replaceAll(r'\', '/');
    }
    return path;
  }

  Widget _buildAiChangesList() {
    final rows = _aiChangeRows;
    if (rows.isEmpty) {
      final hint = Center(
        child: Padding(
          padding: const EdgeInsets.all(12),
          child: Text(
            'AI 还没有改动文件\n通过 Write / Edit / 命令产生的改动会出现在这里',
            textAlign: TextAlign.center,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        ),
      );
      // 老环境 / 单测（注入完整清单但没有单层加载器）：AI 列表为空时仍退回完整
      // 文件树，避免项目工作区看起来「一个文件都没有」。真实运行时 `listSandboxDir`
      // 可用，保持 AI 改动干净、不混入全部文件。
      if (widget.loadListing != null && widget.loadDir == null) {
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: hint,
            ),
            Divider(height: 1, color: LunacColors.border),
            Expanded(child: _buildLazyTree()),
          ],
        );
      }
      return hint;
    }
    return ListView.builder(
      padding: const EdgeInsets.symmetric(vertical: 4),
      itemCount: rows.length,
      itemBuilder: (context, index) {
        final row = rows[index];
        return InkWell(
          key: ValueKey('ai-change-${row.path}'),
          onTap: () => _openChangeTab(row.path),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(10, 5, 8, 5),
            child: Row(
              children: [
                Icon(
                  row.deleted
                      ? Icons.delete_outline
                      : (row.created
                            ? Icons.note_add_outlined
                            : Icons.difference_outlined),
                  size: 13,
                  color: row.deleted
                      ? LunacColors.danger
                      : LunacColors.textMuted,
                ),
                const SizedBox(width: 5),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        row.name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.text,
                          fontSize: 12,
                        ),
                      ),
                      Text(
                        row.relativePath,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 10,
                        ),
                      ),
                    ],
                  ),
                ),
                if (row.added != null) ...[
                  const SizedBox(width: 4),
                  Text(
                    '+${row.added}',
                    style: TextStyle(
                      color: LunacColors.success,
                      fontSize: 10,
                    ),
                  ),
                ],
                if (row.removed != null) ...[
                  const SizedBox(width: 3),
                  Text(
                    '/ -${row.removed}',
                    style: TextStyle(
                      color: LunacColors.danger,
                      fontSize: 10,
                    ),
                  ),
                ],
              ],
            ),
          ),
        );
      },
    );
  }

  /// 单层懒加载：展开过的目录才取下一层；没有任何 2000 条截断。
  Widget _buildLazyTree() {
    final listing = _dirListing('');
    if (listing == null) {
      return Center(
        child: Text(
          '不可用（rust 桥接未加载）',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    }
    if (!listing.ok) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(12),
          child: Text(
            listing.error.isEmpty ? '读取工作区失败' : listing.error,
            textAlign: TextAlign.center,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        ),
      );
    }
    final rows = <SandboxEntry>[];
    void walk(SandboxDirListing dir, int depth) {
      for (final entry in dir.entries) {
        rows.add(entry);
        if (entry.isDir && _expandedDirs.contains(entry.path)) {
          final child = _dirListing(entry.path);
          if (child != null && child.ok) {
            walk(child, depth + 1);
          }
        }
      }
    }

    walk(listing, 0);
    if (rows.isEmpty) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(12),
          child: Text(
            _readOnly
                ? '项目工作区还是空的（或全部被 .gitignore 类重目录排除）'
                : '沙箱草稿还是空的\nAI 在对话里生成的文件会出现在这里',
            textAlign: TextAlign.center,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        ),
      );
    }
    return ListView.builder(
      padding: const EdgeInsets.symmetric(vertical: 4),
      itemCount: rows.length,
      itemBuilder: (context, index) {
        final entry = rows[index];
        final selected = !entry.isDir && entry.path == _selected;
        final expanded = _expandedDirs.contains(entry.path);
        return Material(
          color: selected ? LunacColors.surfaceHover : Colors.transparent,
          child: InkWell(
            onTap: entry.isDir
                ? () => setState(() {
                    if (expanded) {
                      _expandedDirs.remove(entry.path);
                    } else {
                      _expandedDirs.add(entry.path);
                      _dirListing(entry.path);
                    }
                  })
                : () => _select(entry),
            onSecondaryTapDown: (details) =>
                _showEntryMenu(entry, details.globalPosition),
            child: Padding(
              padding: EdgeInsets.only(
                left: 6 + entry.depth * 12.0,
                right: 8,
                top: 5,
                bottom: 5,
              ),
              child: Row(
                children: [
                  if (entry.isDir)
                    Icon(
                      expanded ? Icons.expand_more : Icons.chevron_right,
                      size: 13,
                      color: LunacColors.textMuted,
                    )
                  else
                    const SizedBox(width: 13),
                  Icon(
                    entry.isDir
                        ? Icons.folder_outlined
                        : Icons.description_outlined,
                    size: 14,
                    color: entry.isDir
                        ? LunacColors.textDim
                        : LunacColors.textMuted,
                  ),
                  const SizedBox(width: 5),
                  Expanded(
                    child: Text(
                      entry.name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: entry.isDir
                            ? LunacColors.textDim
                            : LunacColors.text,
                        fontSize: 12,
                      ),
                    ),
                  ),
                  if (!entry.isDir)
                    Text(
                      _formatBytes(entry.size),
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 10,
                      ),
                    ),
                ],
              ),
            ),
          ),
        );
      },
    );
  }

  /// 单层目录：按需调用 `listSandboxDir` 并缓存（空串 = 预览根）。
  SandboxDirListing? _dirListing(String rel) {
    if (_dirListings.containsKey(rel)) {
      return _dirListings[rel];
    }
    var listing = widget.loadDir?.call(rel) ?? listSandboxDir(rel);
    // 没有原生桥（单测 / 老环境）时，根这一层退回完整清单；子目录仍保持「取不到
    // 就不展开」，绝不假装能递归。
    if (listing == null && rel.isEmpty && _listing != null) {
      listing = SandboxDirListing(
        ok: true,
        path: _listing!.path,
        rel: '',
        readOnly: _listing!.readOnly,
        entries: _listing!.entries,
        error: _listing!.error,
      );
    }
    // 只缓存成功结果：原生桥还没就绪 / 清单还没到时的 null 不能把根层永久钉死，
    // 否则 `全部文件` 会一直显示「不可用」。
    if (listing != null) {
      _dirListings[rel] = listing;
    }
    return listing;
  }
  // ── 右键菜单（用户 2026-11-15：预览区做成「小 VSCode」）────────────────
  //
  // 两处入口共用同一套动作：左侧资源管理器的条目、顶部标签。区别只有作用对象
  // （条目 = 它自己；标签 = 它的 target），动作分支完全一致。

  /// 沙箱根绝对路径（复制路径 / 资源管理器 / 附件都要绝对路径）。
  String get _sandboxRoot => _listing?.path ?? _status?.path ?? '';

  String _absOf(String rel) {
    final root = _sandboxRoot;
    if (root.isEmpty || rel.isEmpty) {
      return rel;
    }
    return '$root\\${rel.replaceAll('/', '\\')}';
  }

  String _parentOf(String rel) {
    final index = rel.lastIndexOf('/');
    return index <= 0 ? '' : rel.substring(0, index);
  }

  String _joinRel(String dir, String name) {
    final clean = name.trim().replaceAll('\\', '/');
    return dir.isEmpty ? clean : '$dir/$clean';
  }

  void _setMessage(String? text, {bool error = false}) {
    setState(() {
      _message = text;
      _error = error;
    });
  }

  /// 弹出一组菜单项；返回选中的 value（点外面 / Esc ⇒ null）。
  Future<String?> _popupMenu(
    Offset position,
    List<PopupMenuEntry<String>> items,
  ) async {
    final overlay = Overlay.of(context).context.findRenderObject();
    if (overlay is! RenderBox) {
      return null;
    }
    return showMenu<String>(
      context: context,
      position: RelativeRect.fromRect(
        Rect.fromLTWH(position.dx, position.dy, 1, 1),
        Offset.zero & overlay.size,
      ),
      items: items,
    );
  }

  /// 资源管理器条目的右键菜单（项目工作区同样可写：Rust 侧 CMD-072 已解锁）。
  Future<void> _showEntryMenu(SandboxEntry entry, Offset position) async {
    final isDir = entry.isDir;
    final abs = _absOf(entry.path);
    final absDir = isDir
        ? abs
        : _absOf(_parentOf(entry.path));
    final action = await _popupMenu(position, [
      PopupMenuItem(value: 'open', child: Text(isDir ? '展开 / 收起' : '打开')),
      const PopupMenuDivider(),
      const PopupMenuItem(value: 'new-file', child: Text('新建文件…')),
      const PopupMenuItem(value: 'new-dir', child: Text('新建文件夹…')),
      const PopupMenuItem(value: 'rename', child: Text('重命名…')),
      const PopupMenuItem(value: 'delete', child: Text('删除…')),
      const PopupMenuDivider(),
      const PopupMenuItem(value: 'copy-abs', child: Text('复制绝对路径')),
      const PopupMenuItem(value: 'copy-rel', child: Text('复制相对路径')),
      const PopupMenuItem(value: 'reveal', child: Text('在资源管理器中打开')),
      const PopupMenuItem(value: 'terminal', child: Text('在终端中打开此目录')),
      if (!isDir) ...[
        const PopupMenuDivider(),
        const PopupMenuItem(value: 'attach', child: Text('添加到对话')),
      ],
    ]);
    if (!mounted || action == null) {
      return;
    }
    final dir = isDir ? entry.path : _parentOf(entry.path);
    switch (action) {
      case 'open':
        if (isDir) {
          setState(() {
            if (_expandedDirs.contains(entry.path)) {
              _expandedDirs.remove(entry.path);
            } else {
              _expandedDirs.add(entry.path);
              _dirListing(entry.path);
            }
          });
        } else {
          _select(entry);
        }
      case 'new-file':
        await _promptNewEntry(dir: dir, isDir: false);
      case 'new-dir':
        await _promptNewEntry(dir: dir, isDir: true);
      case 'rename':
        final name = await _promptText(
          title: '重命名「${entry.name}」',
          initial: entry.name,
          hint: '新名字',
        );
        if (name != null && name.isNotEmpty && name != entry.name) {
          await _renameEntry(entry, name);
        }
      case 'delete':
        await _deleteEntry(entry);
      case 'copy-abs':
        await Clipboard.setData(ClipboardData(text: abs));
        _setMessage('已复制绝对路径：$abs');
      case 'copy-rel':
        final rel = _relativeSandboxPath(abs).replaceAll(r'\', '/');
        await Clipboard.setData(ClipboardData(text: rel));
        _setMessage('已复制相对路径：$rel');
      case 'reveal':
        final ok = revealInExplorer(abs);
        _setMessage(ok ? '已在资源管理器中打开' : '打开资源管理器失败', error: !ok);
      case 'terminal':
        _openTerminalAt(absDir);
      case 'attach':
        _attachToChat([abs]);
    }
  }

  /// 在底部终端里打开一个目录（没有终端就先展开并新开一个）。
  void _openTerminalAt(String dir) {
    _ensureTerminalOpen();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) {
        return;
      }
      _terminalKey.currentState?.addTerminal(cwd: dir);
    });
  }

  /// 顶部标签的右键菜单（Cursor 风格：关闭族 + 路径 + 视图切换）。
  Future<void> _showTabMenu(_PreviewTab tab, Offset position) async {
    // `change` 标签的 target 本来就是绝对路径；`file` 是相对沙箱根的路径。
    final abs = switch (tab.kind) {
      'file' => _absOf(tab.target),
      'change' => tab.target,
      _ => '',
    };
    final index = _tabs.indexWhere((item) => item.id == tab.id);
    final rightCount = index < 0 ? 0 : _tabs.length - index - 1;
    final canToggle =
        (tab.kind == 'file' || tab.kind == 'change') &&
        _diffForTab(tab)?.ok == true;
    final action = await _popupMenu(position, [
      const PopupMenuItem(value: 'close', child: Text('关闭')),
      PopupMenuItem(
        value: 'close-others',
        child: Text('关闭其它（${_tabs.length - 1}）'),
      ),
      PopupMenuItem(
        value: 'close-right',
        child: Text('关闭右侧（$rightCount）'),
      ),
      const PopupMenuItem(value: 'close-all', child: Text('关闭全部')),
      if (abs.isNotEmpty) ...[
        const PopupMenuDivider(),
        const PopupMenuItem(value: 'copy-abs', child: Text('复制绝对路径')),
        const PopupMenuItem(value: 'copy-rel', child: Text('复制相对路径')),
        const PopupMenuItem(value: 'reveal', child: Text('在资源管理器中显示')),
      ],
      if (canToggle) ...[
        const PopupMenuDivider(),
        PopupMenuItem(
          value: 'toggle-mode',
          child: Text(_previewModeFor(tab) == 'edit' ? '切换 Diff 对比' : '切换编辑'),
        ),
      ],
    ]);
    if (!mounted || action == null) {
      return;
    }
    switch (action) {
      case 'close':
        await _closeTab(tab);
      case 'close-others':
        setState(() {
          final doomed = [
            for (final item in _tabs)
              if (item.id != tab.id && item.kind != 'workspace') item,
          ];
          for (final item in doomed) {
            _tabs.remove(item);
            _forgetTab(item.id);
          }
          if (_tabs.any((item) => item.id == tab.id)) {
            _activeTabId = tab.id;
          } else if (!_tabs.any((item) => item.id == _activeTabId)) {
            _tabs.add(
              const _PreviewTab(
                id: 'workspace',
                title: '工作区',
                kind: 'workspace',
              ),
            );
            _activeTabId = 'workspace';
          }
        });
        _syncAppTimer();
        _savePreviewState();
      case 'close-right':
        if (index >= 0) {
          setState(() {
            final doomed = _tabs.sublist(index + 1);
            for (final item in doomed) {
              _tabs.remove(item);
              _forgetTab(item.id);
            }
            _activeTabId = tab.id;
          });
          _syncAppTimer();
          _savePreviewState();
        }
      case 'close-all':
        setState(() {
          final doomed = [
            for (final item in _tabs)
              if (item.kind != 'workspace') item,
          ];
          for (final item in doomed) {
            _tabs.remove(item);
            _forgetTab(item.id);
          }
          _activeTabId = 'workspace';
          _selected = null;
          _file = null;
        });
        _savePreviewState();
      case 'copy-abs':
        await Clipboard.setData(ClipboardData(text: abs));
        _setMessage('已复制绝对路径：$abs');
      case 'copy-rel':
        final rel = _relativeSandboxPath(abs).replaceAll(r'\', '/');
        await Clipboard.setData(ClipboardData(text: rel));
        _setMessage('已复制相对路径：$rel');
      case 'reveal':
        final ok = revealInExplorer(abs);
        _setMessage(ok ? '已在资源管理器中定位' : '打开资源管理器失败', error: !ok);
      case 'toggle-mode':
        _setPreviewMode(
          tab,
          _previewModeFor(tab) == 'edit' ? 'split' : 'edit',
        );
    }
  }

  /// 工作区标题上的「新建」菜单（空目录时没有行可右键，需要一个固定入口）。
  Future<void> _showRootMenu(Offset position) async {
    final action = await _popupMenu(position, [
      const PopupMenuItem(value: 'new-file', child: Text('新建文件…')),
      const PopupMenuItem(value: 'new-dir', child: Text('新建文件夹…')),
      const PopupMenuDivider(),
      const PopupMenuItem(value: 'refresh', child: Text('刷新')),
      const PopupMenuItem(value: 'reveal', child: Text('在资源管理器中打开工作区')),
      const PopupMenuItem(value: 'terminal', child: Text('在终端中打开工作区')),
      if (_readOnly) ...[
        const PopupMenuDivider(),
        const PopupMenuItem(
          value: 'default-workspace',
          child: Text('切换回默认沙箱'),
        ),
      ],
    ]);
    if (!mounted || action == null) {
      return;
    }
    switch (action) {
      case 'new-file':
        await _promptNewEntry(dir: '', isDir: false);
      case 'new-dir':
        await _promptNewEntry(dir: '', isDir: true);
      case 'refresh':
        _refresh();
      case 'reveal':
        final ok = revealInExplorer(_sandboxRoot);
        _setMessage(
          ok ? '已在资源管理器中打开工作区目录' : '打开资源管理器失败',
          error: !ok,
        );
      case 'terminal':
        _openTerminalAt(_sandboxRoot);
      case 'default-workspace':
        await _applyWorkspacePath(null);
    }
  }

  Future<String?> _promptText({
    required String title,
    String initial = '',
    String hint = '',
  }) {
    final controller = TextEditingController(text: initial);
    controller.selection = TextSelection(
      baseOffset: 0,
      extentOffset: initial.length,
    );
    return showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        backgroundColor: LunacColors.background,
        title: Text(
          title,
          style: TextStyle(color: LunacColors.text, fontSize: 13.5),
        ),
        content: TextField(
          controller: controller,
          autofocus: true,
          style: TextStyle(color: LunacColors.text, fontSize: 12.5),
          decoration: lunacInputDecoration(hintText: hint),
          onSubmitted: (value) => Navigator.of(ctx).pop(value.trim()),
        ),
        actions: [
          LunacButton(
            label: '取消',
            tone: LunacButtonTone.secondary,
            onPressed: () => Navigator.of(ctx).pop(),
          ),
          LunacButton(
            label: '确定',
            tone: LunacButtonTone.primary,
            onPressed: () => Navigator.of(ctx).pop(controller.text.trim()),
          ),
        ],
      ),
    ).whenComplete(controller.dispose);
  }

  Future<bool> _confirm(String title, String body) async {
    final result = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        backgroundColor: LunacColors.background,
        title: Text(
          title,
          style: TextStyle(color: LunacColors.text, fontSize: 13.5),
        ),
        content: Text(
          body,
          style: TextStyle(
            color: LunacColors.textDim,
            fontSize: 12,
            height: 1.5,
          ),
        ),
        actions: [
          LunacButton(
            label: '取消',
            tone: LunacButtonTone.secondary,
            onPressed: () => Navigator.of(ctx).pop(false),
          ),
          LunacButton(
            label: '删除',
            tone: LunacButtonTone.danger,
            onPressed: () => Navigator.of(ctx).pop(true),
          ),
        ],
      ),
    );
    return result == true;
  }

  Future<void> _createFile(String dir, String name) async {
    final rel = _joinRel(dir, name);
    final result = sandboxWriteFile(rel, '');
    if (!result.ok) {
      _setMessage(result.error, error: true);
      return;
    }
    _refresh();
    _setMessage('已新建 $rel');
    _openFileTab(rel);
  }

  Future<void> _createDir(String dir, String name) async {
    final rel = _joinRel(dir, name);
    final result = sandboxMkdir(rel);
    if (!result.ok) {
      _setMessage(result.error, error: true);
      return;
    }
    setState(() => _expandedDirs.add(dir));
    _refresh();
    _setMessage('已新建文件夹 $rel');
  }

  Future<void> _renameEntry(SandboxEntry entry, String name) async {
    final target = _joinRel(_parentOf(entry.path), name);
    final result = sandboxRename(entry.path, target);
    if (!result.ok) {
      _setMessage(result.error, error: true);
      return;
    }
    // 路径变了 ⇒ 旧标签指向不存在的文件，直接关掉（比改 target 更不容易留错键）。
    final affected = _closeTabsUnder(entry.path);
    _refresh();
    _setMessage('已重命名为 $target${affected > 0 ? '（关闭了 $affected 个相关标签）' : ''}');
  }

  Future<void> _deleteEntry(SandboxEntry entry) async {
    final ok = await _confirm(
      '删除「${entry.name}」',
      entry.isDir ? '只能删除空文件夹；里面还有文件时会被拒绝。此操作不可撤销。' : '文件会直接从工作区删除，此操作不可撤销。',
    );
    if (!ok) {
      return;
    }
    final result = sandboxDelete(entry.path);
    if (!result.ok) {
      _setMessage(result.error, error: true);
      return;
    }
    final affected = _closeTabsUnder(entry.path);
    if (_selected != null &&
        (_selected == entry.path || _selected!.startsWith('${entry.path}/'))) {
      _selected = null;
      _file = null;
    }
    _refresh();
    _setMessage(
      '已删除 ${entry.path}${affected > 0 ? '（关闭了 $affected 个相关标签）' : ''}',
    );
  }

  /// 关掉 target 落在 `rel` 之下（含自身）的文件标签，返回关掉的个数。
  int _closeTabsUnder(String rel) {
    final doomed = [
      for (final tab in _tabs)
        if (tab.kind == 'file' &&
            (tab.target == rel || tab.target.startsWith('$rel/')))
          tab,
    ];
    if (doomed.isEmpty) {
      return 0;
    }
    setState(() {
      for (final tab in doomed) {
        _tabs.remove(tab);
        _forgetTab(tab.id);
      }
      if (_tabs.every((tab) => tab.id != _activeTabId)) {
        _activeTabId = _tabs.isEmpty ? 'workspace' : _tabs.first.id;
      }
      if (_tabs.isEmpty) {
        _tabs.add(
          const _PreviewTab(id: 'workspace', title: '工作区', kind: 'workspace'),
        );
      }
    });
    return doomed.length;
  }

  /// 打开一个文件标签（不切到工作区）。
  void _openFileTab(String rel) {
    _selectPath(rel);
  }

  /// 「添加到对话」：入队，聊天面板 / 主窗 1 秒内取走。
  void _attachToChat(List<String> paths) {
    final reason = pushChatAttachments(paths);
    if (reason != null) {
      _setMessage(reason, error: true);
      return;
    }
    _setMessage('已加入对话附件（${paths.length}）：${paths.first}');
  }

  /// 标签行：只有标签本身（CMD-074：按钮全部上移到顶栏，两行零重复）。
  Widget _buildTabBar() {
    return SizedBox(
      key: const ValueKey('preview-tab-bar'),
      height: 40,
      child: Scrollbar(
        controller: _tabScroll,
        thumbVisibility: true,
        scrollbarOrientation: ScrollbarOrientation.bottom,
        child: Listener(
          onPointerSignal: (event) {
            if (event is! PointerScrollEvent || !_tabScroll.hasClients) {
              return;
            }
            final delta = event.scrollDelta.dy != 0
                ? event.scrollDelta.dy
                : event.scrollDelta.dx;
            if (delta == 0) {
              return;
            }
            final position = _tabScroll.position;
            _tabScroll.jumpTo(
              (position.pixels + delta).clamp(
                0.0,
                position.maxScrollExtent,
              ),
            );
          },
          child: ListView(
            controller: _tabScroll,
            scrollDirection: Axis.horizontal,
            // 底部留 8px 给滚动条，避免它压住标签文字。
            padding: const EdgeInsets.fromLTRB(4, 0, 4, 8),
            children: [
              for (var i = 0; i < _tabs.length; i++)
                _buildDraggableTabChip(_tabs[i], index: i),
            ],
          ),
        ),
      ),
    );
  }

  /// 拖动排序：除常驻「工作区」（固定 index 0）之外的标签都能横向拖。
  ///
  /// 用 `Draggable` + `DragTarget` 而不是 `ReorderableListView`：标签行本身是
  /// 横向 `ListView`（要自己管滚轮 / 滚动条），`ReorderableListView` 会再套一层
  /// 滚动与自动滚动逻辑，等于两套控制器抢同一行。松手时立刻写回
  /// `_savePreviewState()`，下次开窗顺序照旧。
  Widget _buildDraggableTabChip(_PreviewTab tab, {required int index}) {
    final chip = _buildTabChip(tab);
    if (tab.kind == 'workspace') {
      return chip;
    }
    return DragTarget<String>(
      key: ValueKey('preview-tab-target-${tab.id}'),
      onWillAcceptWithDetails: (details) => details.data != tab.id,
      onAcceptWithDetails: (details) => _reorderTab(details.data, index),
      builder: (context, candidate, rejected) {
        final hovering = candidate.isNotEmpty;
        return Container(
          decoration: hovering
              ? BoxDecoration(
                  border: Border(
                    left: BorderSide(color: LunacColors.accent, width: 2),
                  ),
                )
              : null,
          child: Draggable<String>(
            data: tab.id,
            axis: Axis.horizontal,
            feedback: Material(
              color: Colors.transparent,
              child: Opacity(opacity: 0.85, child: chip),
            ),
            childWhenDragging: Opacity(opacity: 0.35, child: chip),
            child: MouseRegion(
              cursor: SystemMouseCursors.grab,
              child: chip,
            ),
          ),
        );
      },
    );
  }

  /// 把 [tabId] 挪到 [to] 位置；「工作区」永远留在 index 0。
  void _reorderTab(String tabId, int to) {
    final from = _tabs.indexWhere((tab) => tab.id == tabId);
    if (from < 0 || to < 0 || from == to) {
      return;
    }
    final target = _tabs[to];
    if (target.kind == 'workspace') {
      return; // 工作区是钉在行首的锚点，不能被别的标签挤走。
    }
    setState(() {
      final moved = _tabs.removeAt(from);
      _tabs.insert(to.clamp(0, _tabs.length), moved);
    });
    _savePreviewState();
  }

  Widget _previewMenuButton({
    required String key,
    required String lockKey,
    required String tooltip,
    required IconData icon,
    required List<PopupMenuEntry<String>> items,
    required void Function(String value) onSelected,
  }) {
    return Builder(
      builder: (buttonContext) => HoverRevealActionButton(
        key: ValueKey(key),
        icon: icon,
        label: tooltip,
        tooltip: tooltip,
        // CMD-109：菜单开着的那颗键锁在展开态（亮描边 + 完整标签）。
        lockedExpanded: _openMenuKey == lockKey,
        onPressed: () =>
            _showPreviewMenu(buttonContext, lockKey, items, onSelected),
      ),
    );
  }

  /// 以按钮为锚点弹出同一份 `PopupMenuEntry` 列表。
  ///
  /// CMD-102：按钮本体已换成 `HoverRevealActionButton`，菜单改由 `showMenu`
  /// 手工锚定；菜单项与回调保持原样，旧测试点 `preview-menu-*` 仍能展开。
  ///
  /// CMD-109：锚点改成「按钮全局矩形 + 左下角起算」——菜单左边缘严格贴合
  /// 按钮左边缘，顶边落在按钮下方 4px（不再按两点居中换算）。
  Future<void> _showPreviewMenu(
    BuildContext buttonContext,
    String menuKey,
    List<PopupMenuEntry<String>> items,
    void Function(String value) onSelected,
  ) async {
    final box = buttonContext.findRenderObject() as RenderBox?;
    final overlay =
        Overlay.of(buttonContext).context.findRenderObject() as RenderBox?;
    final overlaySize = overlay?.size ?? MediaQuery.sizeOf(buttonContext);
    final rect = box != null
        ? box.localToGlobal(Offset.zero, ancestor: overlay) & box.size
        : const Rect.fromLTWH(16, 32, 0, 0);
    // 左上严格对齐：左边缘贴按钮左边，顶边 = 按钮底 + 4px；右 / 下留白只
    // 供 `showMenu` 判断溢出，不影响这条左对齐。
    final position = RelativeRect.fromLTRB(
      rect.left,
      rect.bottom + 4,
      math.max(0.0, overlaySize.width - rect.left),
      0,
    );
    setState(() => _openMenuKey = menuKey);
    final String? value;
    try {
      value = await showMenu<String>(
        context: buttonContext,
        position: position,
        items: items,
        color: LunacColors.surfaceRaised,
      );
    } finally {
      if (mounted) {
        setState(() => _openMenuKey = null);
      } else {
        _openMenuKey = null;
      }
    }
    if (value != null) {
      onSelected(value);
    }
  }

  void _handleFileMenu(String value) {
    switch (value) {
      case 'save':
        final tab = _activeTab;
        if (tab.kind == 'file' || tab.kind == 'change') {
          unawaited(_saveTab(tab));
        }
      case 'save-all':
        for (final tab in List<_PreviewTab>.of(_tabs)) {
          if (_dirtyTabs.contains(tab.id)) {
            unawaited(_saveTab(tab));
          }
        }
      case 'new-file':
        unawaited(_promptNewEntry(dir: '', isDir: false));
      case 'new-dir':
        unawaited(_promptNewEntry(dir: '', isDir: true));
      case 'find':
        _openFindOnActiveFile(replace: false);
      case 'replace':
        _openFindOnActiveFile(replace: true);
      case 'refresh':
        _refresh();
      case 'reveal-workspace':
        final ok = revealInExplorer(_sandboxRoot);
        _setMessage(
          ok ? '已在资源管理器中打开工作区目录' : '打开资源管理器失败',
          error: !ok,
        );
    }
  }

  void _handleTerminalMenu(String value) {
    switch (value) {
      case 'toggle':
        _toggleTerminal();
      case 'new-ps':
        _openTerminalWithShell('powershell', create: true);
      case 'new-cmd':
        _openTerminalWithShell('cmd', create: true);
      case 'clear':
        _ensureTerminalOpen();
        WidgetsBinding.instance.addPostFrameCallback((_) {
          _terminalKey.currentState?.clearActive();
        });
      case 'close-all':
        _terminalKey.currentState?.closeAll();
        setState(() => _terminalOpen = false);
      case 'default-ps':
        _setDefaultTerminalShell('powershell');
      case 'default-cmd':
        _setDefaultTerminalShell('cmd');
    }
  }

  void _handleSessionMenu(String value) {
    switch (value) {
      case 'new-computer':
        _newComputerSessionTab();
      case 'close-computer':
        final tab = _activeTab;
        if (tab.kind == 'computer') {
          if (tab.target.trim().isNotEmpty) {
            closeComputerUse(tab.target);
          }
          unawaited(_closeTab(tab));
        } else {
          _setMessage('当前没有激活的计算机 / 浏览器会话标签');
        }
    }
  }

  Future<void> _promptNewEntry({
    required String dir,
    required bool isDir,
  }) async {
    final name = await _promptText(
      title: isDir ? '新建文件夹' : '新建文件',
      hint: isDir ? '文件夹名' : '文件名（含扩展名）',
    );
    if (name == null || name.isEmpty) {
      return;
    }
    if (isDir) {
      await _createDir(dir, name);
    } else {
      await _createFile(dir, name);
    }
  }

  /// 确保终端展开；第一次展开才起 shell。
  void _ensureTerminalOpen() {
    if (_terminalOpen && _terminalEverOpened) {
      return;
    }
    setState(() {
      _terminalOpen = true;
      _terminalEverOpened = true;
      _terminalHeight = _terminalHeight.clamp(
        _terminalMinHeight,
        _terminalMaxHeight,
      );
    });
  }

  /// 预览空态「打开文件」：走统一文件选择器，选中后直接开预览标签。
  Future<void> _quickOpenFile() async {
    if (!mounted) {
      return;
    }
    final path = await pickFileDialog(
      context,
      title: '打开文件',
      initialPath: _rootPath ?? '',
    );
    if (!mounted || path == null || path.isEmpty) {
      return;
    }
    _openFileTab(path);
  }

  /// 新建终端；[create] = true 时在现有会话之外再新开一个标签。
  void _openTerminalWithShell(String shell, {bool create = false}) {
    final wasOpen = _terminalOpen && _terminalEverOpened;
    if (!wasOpen) {
      setState(() => _terminalShell = shell);
      _writeLayoutText(_terminalShellKey, shell);
      _ensureTerminalOpen();
      return;
    }
    _ensureTerminalOpen();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      final state = _terminalKey.currentState;
      if (!mounted || state == null) {
        return;
      }
      if (create) {
        state.addTerminal(shell: shell);
      } else {
        state.setDefaultShell(shell);
      }
    });
  }

  void _setDefaultTerminalShell(String shell) {
    setState(() => _terminalShell = shell);
    _writeLayoutText(_terminalShellKey, shell);
    _terminalKey.currentState?.setDefaultShell(shell);
  }

  void _openFindOnActiveFile({required bool replace}) {
    final tab = _activeTab;
    if (tab.kind != 'file' && tab.kind != 'change') {
      _setMessage('先在右侧打开一个文件，再使用查找 / 替换', error: true);
      return;
    }
    final mode = _previewModeFor(tab);
    if (mode != 'edit') {
      _setPreviewMode(tab, 'edit');
      WidgetsBinding.instance.addPostFrameCallback((_) {
        _editorKeys[tab.id]?.currentState?.openFind(replace: replace);
      });
      return;
    }
    _editorKeys[tab.id]?.currentState?.openFind(replace: replace);
  }


  /// 展开 / 收起终端面板；第一次展开才起 shell（复用已有进程，不重启）。
  void _toggleTerminal() {
    setState(() {
      _terminalOpen = !_terminalOpen;
      if (_terminalOpen) {
        _terminalEverOpened = true;
        _terminalHeight = _terminalHeight.clamp(
          _terminalMinHeight,
          _terminalMaxHeight,
        );
      }
    });
  }

  /// 终端面板的上边界：上下拖拽改高度（与资源管理器那条竖分隔条同口径）。
  Widget _buildTerminalSplitter() {
    return MouseRegion(
      cursor: SystemMouseCursors.resizeUpDown,
      child: GestureDetector(
        key: const ValueKey('terminal-splitter'),
        behavior: HitTestBehavior.opaque,
        onVerticalDragUpdate: (details) {
          setState(() {
            _terminalHeight = (_terminalHeight - details.delta.dy).clamp(
              _terminalMinHeight,
              _terminalMaxHeight,
            );
          });
        },
        onVerticalDragEnd: (_) => _saveTerminalHeight(),
        child: Container(
          height: 5,
          alignment: Alignment.center,
          child: Container(height: 1, color: LunacColors.border),
        ),
      ),
    );
  }

  /// 新标签加在末尾时把它滚进可见范围（标签很多时不至于「点了没反应」）。
  void _scrollTabsToEnd() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_tabScroll.hasClients) {
        return;
      }
      _tabScroll.animateTo(
        _tabScroll.position.maxScrollExtent,
        duration: const Duration(milliseconds: 160),
        curve: Curves.easeOut,
      );
    });
  }

  Widget _buildTabChip(_PreviewTab tab) {
    final active = tab.id == _activeTabId;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4, horizontal: 2),
      child: Material(
        color: active ? LunacColors.surfaceHover : Colors.transparent,
        borderRadius: BorderRadius.circular(5),
        child: InkWell(
          borderRadius: BorderRadius.circular(5),
          onTap: () => _activateTab(tab),
          // 右键：与左侧条目同一套动作（关闭 / 关闭其他 / 复制路径 / 资源管理器 / 添加到对话）。
          onSecondaryTapDown: (details) =>
              _showTabMenu(tab, details.globalPosition),
          child: Container(
            padding: const EdgeInsets.only(left: 8, right: 4),
            decoration: BoxDecoration(
              border: Border.all(
                color: active ? LunacColors.divider : LunacColors.border,
              ),
              borderRadius: BorderRadius.circular(5),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(
                  _tabIcon(tab.kind),
                  size: 12,
                  color: LunacColors.textMuted,
                ),
                const SizedBox(width: 5),
                ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 160),
                  child: Text(
                    tab.title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: active ? LunacColors.text : LunacColors.textMuted,
                      fontSize: 11,
                    ),
                  ),
                ),
                if (_dirtyTabs.contains(tab.id))
                  Padding(
                    padding: const EdgeInsets.only(left: 4),
                    child: Text(
                      '●',
                      style: TextStyle(
                        color: LunacColors.accent,
                        fontSize: 10,
                      ),
                    ),
                  ),
                // 所有标签都可关闭（含常驻的「工作区」）；关掉最后一个时面板会
                // 自动把「工作区」标签放回来（见 `_closeTab`）。
                InkWell(
                  onTap: () => _closeTab(tab),
                  child: Padding(
                    padding: const EdgeInsets.all(3),
                    child: Icon(
                      Icons.close,
                      size: 11,
                      color: LunacColors.textMuted,
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  IconData _tabIcon(String kind) => switch (kind) {
    'file' => Icons.description_outlined,
    'app' => Icons.apps,
    'url' => Icons.language,
    'change' => Icons.difference_outlined,
    'computer' => Icons.desktop_windows_outlined,
    'side_chat' => Icons.forum_outlined,
    _ => Icons.folder_open,
  };

  Widget _buildActiveTab() {
    final tab = _tabs.firstWhere(
      (t) => t.id == _activeTabId,
      orElse: () => _tabs.first,
    );
    return switch (tab.kind) {
      'workspace' => _buildWorkspaceTab(),
      'file' => _buildPreview(),
      'app' => _buildAppTab(tab),
      'url' => _buildUrlTab(tab),
      'change' => _buildChangeTab(tab),
      'computer' => _buildComputerTab(tab),
      'side_chat' => _buildSideChatTab(),
      _ => _buildWorkspaceTab(),
    };
  }

  /// 「侧对话」标签正文：始终复用 ChatPanel 的同一个 `SideChatController`。
  Widget _buildSideChatTab() {
    final builder = widget.sideChatBuilder;
    if (builder == null) {
      return Center(
        child: Text(
          '侧对话不可用（需要从 AI 对话面板打开）',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    }
    // 预览标签内嵌模式：去掉只读 / 同步 / 清空 / 关闭那一条顶栏（标签自带 ×）。
    return SideChatScope(child: builder());
  }

  /// 打开 / 聚焦「侧对话」标签。
  void _openSideChatTab() {
    if (!mounted) {
      return;
    }
    setState(() {
      if (!_tabs.any((tab) => tab.id == _sideChatTabId)) {
        _tabs.add(
          const _PreviewTab(
            id: _sideChatTabId,
            title: '侧对话',
            kind: 'side_chat',
          ),
        );
      }
      _activeTabId = _sideChatTabId;
    });
    _syncAppTimer();
    _scrollTabsToEnd();
    _savePreviewState();
  }

  /// 新建一个「计算机 / 浏览器会话」标签页（真实会话由 agent 的 ComputerUse 启动）。
  void _newComputerSessionTab() {
    _reopenBackgroundSessions();
    if (_tabs.any((tab) => tab.kind == 'computer')) {
      return;
    }
    const id = 'computer:new';
    setState(() {
      _tabs.add(
        const _PreviewTab(
          id: id,
          title: '计算机 / 浏览器会话',
          kind: 'computer',
        ),
      );
      _activeTabId = id;
    });
    _scrollTabsToEnd();
  }

  /// 当前激活的标签（`_activeTabId` 失效时退回第一个）。
  _PreviewTab get _activeTab => _tabs.firstWhere(
    (tab) => tab.id == _activeTabId,
    orElse: () => _tabs.first,
  );

  /// 关掉一个标签时顺手释放它的编辑缓冲 / 脏标记 / diff 缓存。
  void _forgetTab(String id) {
    _editors.remove(id)?.dispose();
    _editorKeys.remove(id);
    _savedTexts.remove(id);
    _dirtyTabs.remove(id);
    _markdownSourceTabs.remove(id);
    _previewModes.remove(id);
    _hunkIndex.remove(id);
    _changeDiffs.remove(id);
    _changeDiffLoading.remove(id);
    _tabFiles.remove(id);
  }

  /// 后台 ComputerUse 会话标签（CMD-042）：实时画布 + 暂停/接管/销毁。
  ///
  /// 会话是**后台**跑在 agent 的无头浏览器里，本面板只读它落的帧；
  /// 「销毁沙箱」由画布回调这里把标签关掉。
  Widget _buildComputerTab(_PreviewTab tab) {
    if (tab.target.trim().isEmpty) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(
                Icons.desktop_windows_outlined,
                size: 26,
                color: LunacColors.textMuted,
              ),
              const SizedBox(height: 8),
              Text(
                '还没有正在运行的计算机 / 浏览器会话\n'
                '让 AI 使用 ComputerUse 启动后，点右上角刷新按钮接管画面',
                textAlign: TextAlign.center,
                style: TextStyle(
                  color: LunacColors.textMuted,
                  fontSize: 11,
                  height: 1.5,
                ),
              ),
              const SizedBox(height: 10),
              LunacButton(
                label: '查找后台会话',
                tone: LunacButtonTone.secondary,
                compact: true,
                onPressed: _reopenBackgroundSessions,
              ),
            ],
          ),
        ),
      );
    }
    return ComputerUseCanvas(
      sessionId: tab.target,
      onClosed: () => _closeTab(tab),
    );
  }

  /// 工具栏上的「后台会话」入口：把 agent 仍在运行的 ComputerUse 会话拉回成标签。
  ///
  /// 只列**还没有标签**的那些（已在屏幕上的不重复开），并且过滤掉已关闭的会话 ——
  /// 否则重启后会堆一串点了也只是「等待画面…」的死标签。
  void _reopenBackgroundSessions() {
    final live = [
      for (final session in listComputerUseSessions())
        if (session.isLive) session,
    ];
    if (!mounted) {
      return;
    }
    if (live.isEmpty) {
      setState(() => _message = '没有正在运行的后台计算机使用会话');
      return;
    }
    final missing = [
      for (final session in live)
        if (!_tabs.any((t) => t.id == 'computer:${session.sessionId}'))
          session,
    ];
    if (missing.isEmpty) {
      // 全都有标签了：把第一个切到前台，省得用户自己去标签栏找。
      setState(() => _activeTabId = 'computer:${live.first.sessionId}');
      return;
    }
    setState(() {
      _message = null;
      for (final session in missing) {
        final id = 'computer:${session.sessionId}';
        _tabs.add(
          _PreviewTab(
            id: id,
            title: session.title.isNotEmpty ? session.title : session.url,
            kind: 'computer',
            target: session.sessionId,
          ),
        );
        _activeTabId = id;
      }
    });
    _scrollTabsToEnd();
  }

  /// 工作区标签：用量 / 只读提示。AI 改过的文件**不在这里**（用户 2026-11-14 要求），
  /// 它们只在对话面板输入框上方的「改动文件」页里。
  Widget _buildWorkspaceTab() {
    final artifacts = _artifactTabs;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _buildUsage(),
        Divider(height: 1, color: LunacColors.border),
        if (artifacts.isEmpty)
          Expanded(
            child: Center(
              child: Padding(
                padding: const EdgeInsets.all(16),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(
                      'AI 的产出物和修改文件会自动出现在这里。\n'
                      '不会移动或复制源文件；每一条都指向它原来的绝对路径。',
                      textAlign: TextAlign.center,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 11,
                      ),
                    ),
                    const SizedBox(height: 12),
                    // CMD-102：空画布给两个干净的快速动作，不必再翻右上角菜单。
                    Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        LunacButton(
                          key: const ValueKey('preview-empty-open-file'),
                          label: '打开文件',
                          icon: Icons.description_outlined,
                          tooltip: '打开文件',
                          compact: true,
                          tone: LunacButtonTone.secondary,
                          onPressed: _quickOpenFile,
                        ),
                        const SizedBox(width: 8),
                        LunacButton(
                          key: const ValueKey('preview-empty-open-terminal'),
                          label: '打开终端',
                          icon: Icons.terminal,
                          tooltip: '打开终端',
                          compact: true,
                          tone: LunacButtonTone.secondary,
                          onPressed: _ensureTerminalOpen,
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ),
          )
        else ...[
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
            child: Text(
              'AI 产出与修改（${artifacts.length}）',
              style: TextStyle(
                color: LunacColors.textDim,
                fontSize: 11,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
          Expanded(
            child: ListView.builder(
              padding: const EdgeInsets.only(bottom: 8),
              itemCount: artifacts.length,
              itemBuilder: (context, index) {
                final tab = artifacts[index];
                final name = tab.title.isEmpty
                    ? tab.target.split(RegExp(r'[\\/]')).last
                    : tab.title;
                return InkWell(
                  onTap: () => _activateTab(tab),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 12,
                      vertical: 5,
                    ),
                    child: Row(
                      children: [
                        Icon(
                          tab.kind == 'change'
                              ? Icons.difference_outlined
                              : Icons.description_outlined,
                          size: 14,
                          color: LunacColors.textMuted,
                        ),
                        const SizedBox(width: 6),
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Text(
                                name,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  color: LunacColors.text,
                                  fontSize: 12,
                                ),
                              ),
                              Text(
                                tab.target,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  color: LunacColors.textMuted,
                                  fontSize: 10,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ],
                    ),
                  ),
                );
              },
            ),
          ),
        ],
      ],
    );
  }

  /// AI 产出 / 修改的绝对路径标签；不受「当前工作区」限制。
  List<_PreviewTab> get _artifactTabs => [
    for (final tab in _tabs)
      if ((tab.kind == 'change' || tab.kind == 'file') &&
          _isAbsolutePath(tab.target))
        tab,
  ];

  bool _isAbsolutePath(String path) {
    final p = path.trim();
    return RegExp(r'^[A-Za-z]:[\\/]').hasMatch(p) || p.startsWith(r'\\');
  }

  /// 应用标签（用户 2026-11-14：两档）。
  ///
  /// 一档「缩略图」= 原生抓帧（只读，1.5 秒一帧）；二档「接管」= 把真实窗口
  /// 停靠到下面这块区域（owner = 预览窗，不重父化），可正常点击输入。
  /// 两种都拿不到时如实说明原因，不假装渲染成功。
  Widget _buildAppTab(_PreviewTab tab) {
    final shot = _appShot;
    final title = shot != null && shot.title.isNotEmpty
        ? shot.title
        : tab.target;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 6, 6, 4),
          child: Row(
            children: [
              Expanded(
                child: Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(color: LunacColors.text, fontSize: 12),
                ),
              ),
              if (shot != null && shot.width > 0)
                Text(
                  '${shot.width}×${shot.height}',
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
              LunacButton(
                label: '刷新',
                tone: LunacButtonTone.ghost,
                compact: true,
                onPressed: () => unawaited(_refreshAppShot()),
              ),
              LunacButton(
                label: _appDocked ? '还回' : '接管',
                tone: _appDocked
                    ? LunacButtonTone.danger
                    : LunacButtonTone.primary,
                compact: true,
                onPressed: () => unawaited(_toggleDock(tab)),
              ),
              LunacButton(
                label: '打开应用',
                tone: LunacButtonTone.ghost,
                compact: true,
                onPressed: () => openPath(tab.target),
              ),
            ],
          ),
        ),
        Divider(height: 1, color: LunacColors.border),
        Expanded(
          child: Container(
            key: _appBodyKey,
            color: LunacColors.background,
            child: _buildAppBody(tab),
          ),
        ),
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 4, 12, 6),
          child: Text(
            _appDocked
                ? '已接管：这是应用的**真实窗口**，停靠在这块区域；切标签 / 点「还回」恢复原位置。'
                : '缩略图是只读画面（每 1.5 秒抓一帧）；要点击输入请点「接管」。'
                      '部分 GPU 合成应用或受保护窗口会抓到黑屏，这是 Windows 的边界。',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
          ),
        ),
      ],
    );
  }

  Widget _buildAppBody(_PreviewTab tab) {
    if (_appDocked) {
      // 这块区域此刻被真实应用窗口盖住；下面只留一行说明（还回后能看见）。
      return Center(
        child: Text(
          '应用窗口已停靠在上面这块区域',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
        ),
      );
    }
    final bytes = _appBytes;
    if (bytes != null && bytes.isNotEmpty) {
      return Padding(
        padding: const EdgeInsets.all(8),
        child: Image.memory(
          bytes,
          fit: BoxFit.contain,
          gaplessPlayback: true,
          filterQuality: FilterQuality.medium,
          errorBuilder: (context, error, stack) => Center(
            child: Text(
              '画面解码失败',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          ),
        ),
      );
    }
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Text(
          _appError ??
              '还没有画面：应用没在运行，或预览桥接不可用。\n'
                  '原生应用不能直接嵌进 Flutter，这里用的是抓帧 / 停靠两档。',
          textAlign: TextAlign.center,
          style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
        ),
      ),
    );
  }

  /// 抓一帧当前应用标签的画面（非应用标签时顺带把停靠还回）。
  ///
  /// 三条 P1-3 约束：
  ///  · 读 PNG 走异步 `readAsBytes()`，不再在 UI 线程同步读盘；
  ///  · 帧内容没变就不 `setState`（缩略图静止时每 1.5 秒重建整块面板毫无意义）；
  ///  · 抓帧代号比对，晚到的旧帧不能覆盖新帧。
  Future<void> _refreshAppShot() async {
    if (!mounted) {
      return;
    }
    final tab = _tabs.firstWhere(
      (t) => t.id == _activeTabId,
      orElse: () => _tabs.first,
    );
    if (tab.kind != 'app') {
      // 不在应用标签上 ⇒ 本轮不抓帧，也不碰缩略图状态（切回来时还能显示上一帧）。
      if (_appDocked) {
        setState(() => _appDocked = false);
        unawaited(undockAppWindow());
      }
      return;
    }
    final gen = ++_appGen;
    final shot = await captureAppWindow(tab.target);
    if (!mounted || gen != _appGen) {
      return;
    }
    Uint8List? bytes;
    if (shot != null && shot.ok && shot.path.isNotEmpty) {
      try {
        bytes = await File(shot.path).readAsBytes();
      } catch (e) {
        hostLogWarn('[sandbox] 缩略图读取失败: $e');
        bytes = null;
      }
      if (!mounted || gen != _appGen) {
        return;
      }
    }
    final error = shot == null
        ? '预览桥接不可用'
        : (!shot.ok ? (shot.error.isEmpty ? '抓不到画面' : shot.error) : null);
    // 签名（路径 + 尺寸 + 标题 + 成败 + 错误）没变 ⇒ 画面和上一帧一样，重建没有意义。
    final signature = [
      shot?.path ?? '',
      shot?.title ?? '',
      '${shot?.width}x${shot?.height}',
      '${shot?.ok}',
      error ?? '',
    ].join('|');
    _appShot = shot;
    _appBytes = bytes;
    _appError = error;
    if (signature == _appFrameSignature) {
      return;
    }
    _appFrameSignature = signature;
    setState(() {});
  }

  /// 「接管 / 还回」：把真实窗口停靠到应用标签的正文区域（屏幕物理像素）。
  Future<void> _toggleDock(_PreviewTab tab) async {
    if (_appDocked) {
      final ok = await undockAppWindow();
      if (!mounted) {
        return;
      }
      setState(() {
        _appDocked = false;
        _appError = ok ? null : '还回失败（应用可能已退出）';
      });
      return;
    }
    final rect = _appBodyPhysicalRect();
    if (rect == null) {
      setState(() => _appError = '拿不到面板位置，无法接管');
      return;
    }
    final error = await dockAppWindow(tab.target, rect);
    if (!mounted) {
      return;
    }
    setState(() {
      _appDocked = error == null;
      _appError = error;
    });
  }

  /// 离开应用标签 / 关闭它时把停靠还回，避免把别人的窗口留在面板位置。
  void _undockIfNeeded() {
    if (!_appDocked) {
      return;
    }
    _appDocked = false;
    unawaited(undockAppWindow());
  }

  Rect? _appBodyPhysicalRect() {
    final box = _appBodyKey.currentContext?.findRenderObject() as RenderBox?;
    if (box == null || !box.hasSize) {
      return null;
    }
    final topLeft = box.localToGlobal(Offset.zero);
    final ratio = MediaQuery.of(context).devicePixelRatio;
    return Rect.fromLTWH(
      topLeft.dx * ratio,
      topLeft.dy * ratio,
      box.size.width * ratio,
      box.size.height * ratio,
    );
  }

  Widget _buildUrlTab(_PreviewTab tab) {
    return Center(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(Icons.language, size: 26, color: LunacColors.textMuted),
          const SizedBox(height: 8),
          Text(
            tab.title,
            style: TextStyle(color: LunacColors.text, fontSize: 13),
          ),
          const SizedBox(height: 4),
          Text(
            tab.target,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
          ),
          const SizedBox(height: 10),
          LunacButton(
            label: '用浏览器打开',
            tone: LunacButtonTone.primary,
            compact: true,
            onPressed: () => openExternalUrl(tab.target),
          ),
        ],
      ),
    );
  }

  /// 改动文件标签：文件名下给「变更已完成 · 是否应用？」+ 全部应用 / 撤销，
  /// 正文默认红绿 Diff；Trae 风格审阅条可在「编辑 / Diff 对比」间切换（CMD-066）。
  Widget _buildChangeTab(_PreviewTab tab) {
    final diff = _diffForTab(tab);
    final mode = _previewModeFor(tab);
    final dirty = _dirtyTabs.contains(tab.id);
    final name = tab.target.split(RegExp(r'[\\/]')).last;
    // 真机上 diff 还在后台算：显示轻量加载态，不把 UI 线程卡住。
    if (diff == null &&
        _changeDiffLoading.contains(tab.id) &&
        widget.loadChangeDiff == null) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 8, 6),
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    name.isEmpty ? tab.title : name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(color: LunacColors.text, fontSize: 12.5),
                  ),
                ),
                _buildOpenButton(tab.target),
              ],
            ),
          ),
          Divider(height: 1, color: LunacColors.border),
          const Expanded(child: _ChangeDiffLoading()),
        ],
      );
    }
    if (diff == null || !diff.ok) {
      // 文件还在盘上、只是快照不可用（历史会话 / 已清理）：不再谎称「不是 AI 改的」，
      // 给一条中性说明 + 正常的文件视图。
      final file = _tabFiles[tab.id] ?? _readPreviewFile(tab.target);
      final hasFile = file != null && file.ok;
      // 只要文件还在盘上就渲染文件视图 + 一条非阻断横幅。
      // 旧写法多挂了 `(diff == null || diff.error.isEmpty)`，恰恰把「有 error 文案」
      // 这种最常见的情况挡在门外 —— 于是 Preview 直接变成一屏报错，而不是让用户看到文件。
      if (hasFile) {
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 8, 6),
              child: Row(
                children: [
                  Expanded(
                    child: Text(
                      name.isEmpty ? tab.title : name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(color: LunacColors.text, fontSize: 12.5),
                    ),
                  ),
                  if (mode == 'edit' || dirty) ...[
                    _buildSaveButton(tab, enabled: dirty),
                    _buildDiscardButton(tab),
                    const SizedBox(width: 4),
                  ],
                  _buildOpenButton(tab.target),
                ],
              ),
            ),
            Container(
              key: const ValueKey('change-snapshot-missing'),
              width: double.infinity,
              padding: const EdgeInsets.fromLTRB(12, 5, 12, 6),
              decoration: BoxDecoration(
                color: LunacColors.surfaceHover.withValues(alpha: 0.35),
                border: Border(
                  top: BorderSide(color: LunacColors.border),
                  bottom: BorderSide(color: LunacColors.border),
                ),
              ),
              child: Text(
                '该文件的改动快照已不可用（历史会话或已清理），当前以文件视图展示',
                style: TextStyle(color: LunacColors.textDim, fontSize: 11),
              ),
            ),
            Expanded(child: _buildPreviewBody(tab, file)),
          ],
        );
      }
      if (mode == 'edit') {
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 8, 6),
              child: Row(
                children: [
                  Expanded(
                    child: Text(
                      name.isEmpty ? tab.title : name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(color: LunacColors.text, fontSize: 12.5),
                    ),
                  ),
                  _buildSaveButton(tab, enabled: dirty),
                  _buildDiscardButton(tab),
                  const SizedBox(width: 4),
                  _buildOpenButton(tab.target),
                ],
              ),
            ),
            Divider(height: 1, color: LunacColors.border),
            Expanded(child: _buildEditorBody(tab)),
          ],
        );
      }
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Text(
            diff == null
                ? '读不到改动内容（预览桥接不可用）'
                : (diff.error.isEmpty ? '没有改动快照' : diff.error),
            textAlign: TextAlign.center,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
          ),
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 8, 6),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Text(
                      name.isEmpty ? tab.title : name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(color: LunacColors.text, fontSize: 12.5),
                    ),
                  ),
                  Text(
                    '+${diff.added} −${diff.removed}',
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10.5,
                    ),
                  ),
                  const SizedBox(width: 6),
                  if (mode == 'edit' || dirty) ...[
                    _buildSaveButton(tab, enabled: dirty),
                    _buildDiscardButton(tab),
                    const SizedBox(width: 4),
                  ],
                  _buildOpenButton(tab.target),
                ],
              ),
              const SizedBox(height: 4),
              Row(
                children: [
                  Expanded(
                    child: Text(
                      '变更已完成 · 是否应用？',
                      style: TextStyle(
                        color: LunacColors.textDim,
                        fontSize: 11,
                      ),
                    ),
                  ),
                  LunacButton(
                    label: '全部应用',
                    tone: LunacButtonTone.primary,
                    compact: true,
                    onPressed: _acceptAllChanges,
                  ),
                  const SizedBox(width: 4),
                  LunacButton(
                    label: '撤销',
                    tone: LunacButtonTone.danger,
                    compact: true,
                    onPressed: _revertAllChanges,
                  ),
                ],
              ),
            ],
          ),
        ),
        _buildReviewBar(tab, diff),
        Divider(height: 1, color: LunacColors.border),
        Expanded(
          child: switch (mode) {
            'split' => _buildSplitDiff(tab, diff),
            'diff' => _buildDiffBody(diff, path: tab.target),
            _ => _buildEditorBody(tab),
          },
        ),
      ],
    );
  }

  /// Trae 风格的改动审阅条：`AI 改动 N 处（+X / -Y）` + 改动跳转 + 视图切换 + 单文件撤销/接受。
  Widget _buildReviewBar(_PreviewTab tab, ChangeDiff diff) {
    final hunks = _hunkStarts(diff);
    final total = hunks.length;
    final current = total == 0
        ? 0
        : (_hunkIndex[tab.id] ?? 0).clamp(0, total - 1).toInt();
    final mode = _previewModeFor(tab);
    return Container(
      key: const ValueKey('trae-review-bar'),
      width: double.infinity,
      padding: const EdgeInsets.fromLTRB(12, 4, 8, 4),
      decoration: BoxDecoration(
        color: LunacColors.surfaceHover.withValues(alpha: 0.35),
        border: Border(
          top: BorderSide(color: LunacColors.border),
          bottom: BorderSide(color: LunacColors.border),
        ),
      ),
      child: Wrap(
        spacing: 6,
        runSpacing: 4,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(
            'AI 改动 $total 处（+${diff.added} / -${diff.removed}）',
            style: TextStyle(
              color: LunacColors.textDim,
              fontSize: 11,
              fontWeight: FontWeight.w600,
            ),
          ),
          IconButton(
            tooltip: '上一处改动',
            icon: const Icon(Icons.keyboard_arrow_up, size: 16),
            color: LunacColors.textDim,
            visualDensity: VisualDensity.compact,
            padding: EdgeInsets.zero,
            constraints: const BoxConstraints(minWidth: 24, minHeight: 24),
            onPressed: total == 0 ? null : () => _goHunk(tab, diff, -1),
          ),
          Text(
            '${total == 0 ? 0 : current + 1} / $total',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
          ),
          IconButton(
            tooltip: '下一处改动',
            icon: const Icon(Icons.keyboard_arrow_down, size: 16),
            color: LunacColors.textDim,
            visualDensity: VisualDensity.compact,
            padding: EdgeInsets.zero,
            constraints: const BoxConstraints(minWidth: 24, minHeight: 24),
            onPressed: total == 0 ? null : () => _goHunk(tab, diff, 1),
          ),
          LunacButton(
            key: const ValueKey('preview-mode-split'),
            label: '并排',
            tone: mode == 'split'
                ? LunacButtonTone.primary
                : LunacButtonTone.secondary,
            compact: true,
            onPressed: () => _setPreviewMode(tab, 'split'),
          ),
          LunacButton(
            key: const ValueKey('preview-mode-diff'),
            label: '统一',
            tone: mode == 'diff'
                ? LunacButtonTone.primary
                : LunacButtonTone.secondary,
            compact: true,
            onPressed: () => _setPreviewMode(tab, 'diff'),
          ),
          LunacButton(
            key: const ValueKey('preview-mode-edit'),
            label: '编辑',
            tone: mode == 'edit'
                ? LunacButtonTone.primary
                : LunacButtonTone.secondary,
            compact: true,
            onPressed: () => _setPreviewMode(tab, 'edit'),
          ),
          LunacButton(
            key: const ValueKey('trae-revert-btn'),
            label: '撤销还原',
            tone: LunacButtonTone.danger,
            compact: true,
            onPressed: () => _revertFile(tab),
          ),
          LunacButton(
            key: const ValueKey('trae-accept-btn'),
            label: '接受',
            tone: LunacButtonTone.primary,
            compact: true,
            onPressed: () => _acceptFile(tab),
          ),
        ],
      ),
    );
  }

  /// 标签生效中的预览形态：`change` 默认看并排 Diff，`file` 默认可编辑。
  String _previewModeFor(_PreviewTab tab) =>
      _previewModes[tab.id] ??
      (tab.kind == 'change'
          ? (widget.embedded ? 'split' : 'diff')
          : 'edit');

  void _setPreviewMode(_PreviewTab tab, String mode) {
    if (mode == 'edit') {
      _editorForTab(tab);
    }
    setState(() {
      _previewModes[tab.id] = mode;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _diffScroll.hasClients) {
        _diffScroll.jumpTo(0);
      }
    });
  }

  /// 连续的非 `same` 行各算一处改动，返回每处的起始行号。
  List<int> _hunkStarts(ChangeDiff diff) {
    final starts = <int>[];
    var inHunk = false;
    for (var i = 0; i < diff.lines.length; i++) {
      final changed = diff.lines[i].kind != 'same';
      if (changed && !inHunk) {
        starts.add(i);
      }
      inHunk = changed;
    }
    return starts;
  }

  /// 跳到上一处 / 下一处改动：索引更新 + Diff 正文按行比例滚过去。
  void _goHunk(_PreviewTab tab, ChangeDiff diff, int delta) {
    final starts = _hunkStarts(diff);
    if (starts.isEmpty) {
      return;
    }
    final current = (_hunkIndex[tab.id] ?? 0)
        .clamp(0, starts.length - 1)
        .toInt();
    final next = (current + delta).clamp(0, starts.length - 1).toInt();
    setState(() {
      _hunkIndex[tab.id] = next;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_diffScroll.hasClients) {
        return;
      }
      final max = _diffScroll.position.maxScrollExtent;
      final fraction = starts[next] / math.max(1, diff.lines.length);
      _diffScroll.jumpTo((max * fraction).clamp(0.0, max));
    });
  }

  /// 撤销这一个文件的 AI 改动（有 `revertChangeFile` 注入就优先用它）。
  Future<void> _revertFile(_PreviewTab tab) async {
    var ok = false;
    var error = '';
    if (widget.revertChangeFile != null) {
      ok = widget.revertChangeFile!(tab.target);
    } else {
      final result = revertChanges(path: tab.target);
      ok = result.ok;
      error = result.error;
    }
    if (!mounted) {
      return;
    }
    if (!ok) {
      _setMessage(error.isEmpty ? '撤销失败（详情见日志）' : error, error: true);
      return;
    }
    final file = _readPreviewFile(tab.target);
    final editor = _editors[tab.id];
    if (file != null && file.ok && file.kind == 'text') {
      editor?.text = file.text;
      _savedTexts[tab.id] = file.text;
      _tabFiles[tab.id] = file;
      if (tab.id == _activeTabId) {
        _file = file;
      }
    }
    _changeDiffs[tab.id] = null;
    setState(() {
      _dirtyTabs.remove(tab.id);
      _previewModes[tab.id] = 'edit';
      _hunkIndex.remove(tab.id);
      _error = false;
      _message = '已撤销还原：${tab.target}';
    });
  }

  /// 接受这一个文件的改动（只删除快照，文件本身保留）。
  void _acceptFile(_PreviewTab tab) {
    final ok = acceptChanges(path: tab.target);
    if (!mounted) {
      return;
    }
    _changeDiffs[tab.id] = null;
    setState(() {
      _hunkIndex.remove(tab.id);
      _previewModes[tab.id] = 'edit';
      _error = false;
      _message = ok ? '已接受：${tab.target}' : '接受失败（详情见日志）';
    });
  }

  ChangeDiff? _diffForTab(_PreviewTab tab) {
    if (tab.kind != 'file' && tab.kind != 'change') {
      return null;
    }
    if (_changeDiffs.containsKey(tab.id)) {
      return _changeDiffs[tab.id];
    }
    // 测试注入：保持原来的同步口径（快、确定）。
    if (widget.loadChangeDiff != null) {
      final diff = _readChangeDiff(tab.target);
      _changeDiffs[tab.id] = diff;
      return diff;
    }
    // 真机：绝不在 build 里跑阻塞 FFI。先返回 null（界面显示加载态），
    // 后台算完再 setState 一次。
    if (!_changeDiffLoading.contains(tab.id)) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) {
          unawaited(_loadChangeDiffFor(tab));
        }
      });
    }
    return null;
  }

  ChangeDiff? _readChangeDiff(String path) =>
      widget.loadChangeDiff?.call(path) ?? readChangeDiff(path);

  /// 读 diff 的**非阻塞**入口：真机（Rust FFI）走隔离线程，测试注入直接调。
  ///
  /// 大文件算 diff 要扫快照仓 + 逐行对比，在 UI isolate 上会整窗冻结；
  /// `lib/search/` 不许自己建 `Isolate.run` 闭包（见 `isolate_jobs.dart` 头注释），
  /// 一律走那边的顶层 helper。算完回到 UI 线程再 `setState` 一次。
  Future<ChangeDiff?> _readChangeDiffAsync(String path) async {
    final injected = widget.loadChangeDiff;
    if (injected != null) {
      return injected(path);
    }
    return readChangeDiffInBackground(path);
  }

  /// 后台算某个标签的 diff；期间 `_changeDiffLoading` 里有它，界面显示加载态。
  Future<void> _loadChangeDiffFor(_PreviewTab tab) async {
    if (_changeDiffLoading.contains(tab.id)) {
      return;
    }
    if (widget.loadChangeDiff != null) {
      // 测试注入：同步拿结果（快、确定），行为与旧版一致。
      _changeDiffs[tab.id] = _readChangeDiff(tab.target);
      return;
    }
    setState(() => _changeDiffLoading.add(tab.id));
    ChangeDiff? diff;
    try {
      diff = await _readChangeDiffAsync(tab.target);
    } catch (e) {
      hostLogWarn('[sandbox] 读改动失败：$e');
      diff = null;
    }
    if (!mounted) {
      return;
    }
    setState(() {
      _changeDiffLoading.remove(tab.id);
      _changeDiffs[tab.id] = diff;
    });
  }

  Widget _buildDiffBody(ChangeDiff diff, {String path = ''}) {
    if (diff.binary) {
      if (path.isNotEmpty) {
        return _buildUnsupportedFile(path, _readPreviewFile(path));
      }
      return Center(
        child: Text(
          '二进制文件，无法按行比较',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    }
    if (diff.lines.isEmpty) {
      return Center(
        child: Text(
          '内容没有变化',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    }
    return ListView.builder(
      controller: _diffScroll,
      padding: const EdgeInsets.symmetric(vertical: 4),
      itemCount: diff.lines.length + (diff.truncated ? 1 : 0),
      itemBuilder: (context, index) {
        if (index == diff.lines.length) {
          return Padding(
            padding: const EdgeInsets.all(8),
            child: Text(
              '差异过大，已截断显示',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            ),
          );
        }
        final line = diff.lines[index];
        final isAdd = line.kind == 'add';
        final isDel = line.kind == 'del';
        return Container(
          // 新增 / 删除行：语义绿 / 红按低透明度叠底（主题换色后跟随）。
          color: isAdd
              ? LunacColors.codeDiffAddBg
              : isDel
              ? LunacColors.codeDiffDelBg
              : null,
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 1),
          child: Text(
            '${isAdd
                ? '+'
                : isDel
                ? '−'
                : ' '}${line.text}',
            style: TextStyle(
              color: isAdd
                  ? LunacColors.success
                  : isDel
                  ? LunacColors.danger
                  : LunacColors.textDim,
              fontSize: 11.5,
              height: 1.45,
              fontFamily: 'Consolas',
            ),
          ),
        );
      },
    );
  }

  /// 并排 Diff：左 = 原文件、右 = 现文件，行号与修改块成对对齐；单一 ListView 天然同步滚动。
  Widget _buildSplitDiff(_PreviewTab tab, ChangeDiff diff) {
    if (diff.binary) {
      return _buildUnsupportedFile(tab.target, _readPreviewFile(tab.target));
    }
    if (diff.lines.isEmpty) {
      return Center(
        child: Text(
          '内容没有变化',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    }
    final rows = _pairDiffLines(diff);
    return Container(
      key: const ValueKey('diff-split-view'),
      color: LunacColors.background,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _buildSplitHeader(),
          Divider(height: 1, color: LunacColors.border),
          Expanded(
            child: ListView.builder(
              controller: _diffScroll,
              padding: const EdgeInsets.symmetric(vertical: 2),
              itemCount: rows.length + (diff.truncated ? 1 : 0),
              itemBuilder: (context, index) {
                if (index == rows.length) {
                  return Padding(
                    padding: const EdgeInsets.all(8),
                    child: Text(
                      '差异过大，已截断显示',
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 10.5,
                      ),
                    ),
                  );
                }
                final row = rows[index];
                return Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Expanded(child: _buildSplitCell(row.left, left: true)),
                    Container(width: 1, color: LunacColors.border),
                    Expanded(child: _buildSplitCell(row.right, left: false)),
                  ],
                );
              },
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildSplitHeader() {
    Widget title(String text) => Expanded(
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
        child: Text(
          text,
          style: TextStyle(
            color: LunacColors.textDim,
            fontSize: 10.5,
            fontWeight: FontWeight.w600,
          ),
        ),
      ),
    );
    return Row(
      children: [
        title('原文件'),
        Container(width: 1, color: LunacColors.border),
        title('现文件'),
      ],
    );
  }

  Widget _buildSplitCell(ChangeDiffLine? line, {required bool left}) {
    final kind = line?.kind ?? 'blank';
    final background = kind == 'add'
        ? LunacColors.codeDiffAddBg
        : kind == 'del'
        ? LunacColors.codeDiffDelBg
        : null;
    final number = left ? line?.oldLine : line?.newLine;
    final color = kind == 'add'
        ? LunacColors.success
        : kind == 'del'
        ? LunacColors.danger
        : LunacColors.textDim;
    return Container(
      color: background,
      padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 1),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: 30,
            child: Text(
              number == null ? '' : '$number',
              textAlign: TextAlign.right,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              line?.text ?? '',
              style: TextStyle(
                color: line == null ? LunacColors.textMuted : color,
                fontSize: 11.5,
                height: 1.45,
                fontFamily: 'Consolas',
                fontFamilyFallback: const ['Courier New', 'monospace'],
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// 把 unified diff 配成左右两栏：连续删除行与紧随的新增行同排对齐。
  List<_SideBySideRow> _pairDiffLines(ChangeDiff diff) {
    final rows = <_SideBySideRow>[];
    final deletes = <ChangeDiffLine>[];
    var oldNo = 1;
    var newNo = 1;

    void flushDeletes() {
      for (final line in deletes) {
        rows.add(_SideBySideRow(left: line, right: null));
      }
      deletes.clear();
    }

    for (final line in diff.lines) {
      switch (line.kind) {
        case 'del':
          deletes.add(line);
          oldNo = (line.oldLine ?? oldNo) + 1;
        case 'add':
          final paired = deletes.isEmpty ? null : deletes.removeAt(0);
          rows.add(_SideBySideRow(left: paired, right: line));
          newNo = (line.newLine ?? newNo) + 1;
        default:
          flushDeletes();
          rows.add(_SideBySideRow(left: line, right: line));
          oldNo = (line.oldLine ?? oldNo) + 1;
          newNo = (line.newLine ?? newNo) + 1;
      }
    }
    flushDeletes();
    return rows;
  }

  /// 二进制 / 不支持预览的文件：元信息 + 「用默认应用打开」/「在资源管理器中显示」。
  Widget _buildUnsupportedFile(String target, SandboxFile? file) {
    final name = file?.name.isNotEmpty == true
        ? file!.name
        : target.split(RegExp(r'[\\/]')).last;
    final size = file?.size ?? 0;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(20),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              Icons.insert_drive_file_outlined,
              size: 30,
              color: LunacColors.textMuted,
            ),
            const SizedBox(height: 8),
            Text(
              name.isEmpty ? target : name,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              textAlign: TextAlign.center,
              style: TextStyle(color: LunacColors.text, fontSize: 12.5),
            ),
            const SizedBox(height: 4),
            Text(
              size > 0 ? _formatBytes(size) : '二进制 / 不支持内嵌预览',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            ),
            const SizedBox(height: 10),
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                LunacButton(
                  key: const ValueKey('preview-default-app-btn'),
                  label: '用默认应用打开',
                  tone: LunacButtonTone.primary,
                  compact: true,
                  onPressed: target.isEmpty ? null : () => openPath(target),
                ),
                const SizedBox(width: 8),
                LunacButton(
                  key: const ValueKey('preview-reveal-btn'),
                  label: '在资源管理器中显示',
                  tone: LunacButtonTone.secondary,
                  compact: true,
                  onPressed: target.isEmpty
                      ? null
                      : () => revealInExplorer(target),
                ),
              ],
            ),
            const SizedBox(height: 6),
            Text(
              target,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              textAlign: TextAlign.center,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 9.5),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildSaveButton(_PreviewTab tab, {required bool enabled}) {
    return LunacButton(
      key: const ValueKey('preview-save-btn'),
      label: '保存',
      tone: enabled ? LunacButtonTone.primary : LunacButtonTone.secondary,
      compact: true,
      tooltip: '保存（Ctrl+S）',
      onPressed: enabled ? () => unawaited(_saveTab(tab)) : null,
    );
  }

  /// 有未保存修改时紧挨「保存」出现的「放弃修改」。
  Widget _buildDiscardButton(_PreviewTab tab) {
    if (!_dirtyTabs.contains(tab.id)) {
      return const SizedBox.shrink();
    }
    return Padding(
      padding: const EdgeInsets.only(left: 4),
      child: LunacButton(
        key: const ValueKey('preview-discard-btn'),
        label: '放弃修改',
        tone: LunacButtonTone.secondary,
        compact: true,
        tooltip: '放弃未保存的修改',
        onPressed: () => _discardTab(tab),
      ),
    );
  }

  /// 放弃修改：编辑缓冲回退到保存基线。
  void _discardTab(_PreviewTab tab) {
    final editor = _editors[tab.id];
    if (editor == null) {
      return;
    }
    final baseline = _savedTexts[tab.id] ?? '';
    editor.value = TextEditingValue(
      text: baseline,
      selection: const TextSelection.collapsed(offset: 0),
    );
    setState(() => _dirtyTabs.remove(tab.id));
  }

  Widget _buildOpenButton(String path) {
    return LunacButton(
      label: '打开',
      tone: LunacButtonTone.primary,
      compact: true,
      onPressed: path.isEmpty ? null : () => openPath(path),
    );
  }

  /// 全部应用：删掉所有快照，文件本身保留（用户确认改动）。
  void _acceptAllChanges() {
    final ok = acceptChanges();
    if (!mounted) {
      return;
    }
    setState(() {
      _changeDiffs.clear();
      _closeChangeTabs();
      _error = !ok;
      _message = ok ? '已全部应用（改动保留）' : '应用失败（详情见日志）';
    });
  }

  /// 撤销：把所有 AI 改动写回原文（新建的文件删除）。
  void _revertAllChanges() {
    final result = revertChanges();
    if (!mounted) {
      return;
    }
    setState(() {
      _changeDiffs.clear();
      _closeChangeTabs();
      _error = !result.ok;
      _message = result.ok
          ? '已撤销：还原 ${result.restored} 项，删除 ${result.deleted} 项'
          : '撤销失败：${result.error}';
    });
  }

  void _closeChangeTabs() {
    final doomed = [for (final tab in _tabs) if (tab.kind == 'change') tab];
    _tabs.removeWhere((tab) => tab.kind == 'change');
    for (final tab in doomed) {
      _forgetTab(tab.id);
    }
    if (_tabs.every((tab) => tab.id != _activeTabId)) {
      _activeTabId = 'workspace';
    }
  }

  /// 预览区的「上次状态」（标签 + 当前标签）落盘键。
  static const String _previewStateId = 'sandbox';
  static const String _previewStateKey = 'preview-state';
  static const String _artifactsStateKey = 'artifact-state';

  /// CMD-070B：预览布局（侧栏宽度 / 底部终端高度）落盘键，命名空间 `ai`。
  static const String _layoutStateId = 'ai';
  static const String _explorerWidthKey = 'preview-explorer-width';
  static const String _terminalHeightKey = 'terminal-height';
  static const String _terminalShellKey = 'terminal-shell';

  /// 恢复上次拖出的侧栏宽度 / 终端高度（夹到安全区间；窗口边界由 build 再夹）。
  void _restoreLayoutState() {
    final width = _loadLayout(_explorerWidthKey);
    if (width != null) {
      final value = _doubleOf(width);
      if (value != null) {
        _explorerWidth = value <= 1
            ? 0
            : value.clamp(_explorerMinWidth, _explorerMaxWidth);
      }
    }
    final height = _loadLayout(_terminalHeightKey);
    if (height != null) {
      final value = _doubleOf(height);
      if (value != null) {
        _terminalHeight = value.clamp(_terminalMinHeight, _terminalMaxHeight);
      }
    }
    final shell = _loadLayout(_terminalShellKey);
    if (shell == 'cmd' || shell == 'powershell') {
      _terminalShell = shell!;
    }
  }

  String? _loadLayout(String key) {
    final injected = widget.loadLayout?.call(key);
    if (injected != null) {
      return injected;
    }
    final stored = readPluginKv(_layoutStateId, key);
    if (stored.ok && stored.found) {
      final value = stored.value;
      return value is String ? value : (value is num ? '$value' : null);
    }
    return null;
  }

  void _writeLayout(String key, double value) {
    _writeLayoutText(key, '${value.round()}');
  }

  void _writeLayoutText(String key, String text) {
    final injected = widget.saveLayout;
    if (injected != null) {
      injected(key, text);
      return;
    }
    writePluginKv(id: _layoutStateId, key: key, value: text);
  }

  double? _doubleOf(Object? value) {
    if (value is num && value.isFinite) {
      return value.toDouble();
    }
    if (value is String) {
      return double.tryParse(value);
    }
    return null;
  }

  void _saveExplorerWidth() {
    _writeLayout(_explorerWidthKey, _explorerWidth);
  }

  void _saveTerminalHeight() {
    _writeLayout(_terminalHeightKey, _terminalHeight);
  }

  /// 恢复上次打开的标签与当前标签（只恢复可重建的 kind；`change` 是瞬时 diff）。
  void _restorePreviewState() {
    final stored = readPluginKv(_previewStateId, _previewStateKey);
    if (stored.ok && stored.found) {
      final restored = decodePreviewState(stored.value);
      if (restored.tabs.isNotEmpty) {
        _tabs
          ..clear()
          ..addAll([
            for (final tab in restored.tabs)
              _PreviewTab(
                id: _tabIdFor(tab.kind, tab.target),
                title: tab.title,
                kind: tab.kind,
                target: tab.target,
              ),
          ]);
        _activeTabId = restored.active;
        final activeTab = restored.tabs.firstWhere(
          (tab) => tab.id == restored.active,
          orElse: () => restored.tabs.first,
        );
        if (activeTab.kind == 'file') {
          final file = _readPreviewFile(activeTab.target);
          _tabFiles[activeTab.id] = file;
          _file = file;
          _selected = _isAbsolutePath(activeTab.target) ? null : activeTab.target;
        }
      }
    }
    // AI 产出 / 修改的绝对路径单独存一份：`change` 标签本身是瞬时 diff，
    // 但“哪些文件被 AI 动过”不该因为关窗或重启就丢掉（源文件始终原地引用）。
    final storedArtifacts = readPluginKv(_previewStateId, _artifactsStateKey);
    if (storedArtifacts.ok && storedArtifacts.found) {
      final saved = decodePreviewState(storedArtifacts.value);
      for (final tab in saved.tabs) {
        if (tab.kind != 'file') {
          continue; // 只恢复文件；`change` 不再落盘（防止死标签）
        }
        final id = _tabIdFor(tab.kind, tab.target);
        if (_tabs.any((t) => t.id == id)) {
          continue;
        }
        _tabs.add(
          _PreviewTab(
            id: id,
            title: tab.title,
            kind: tab.kind,
            target: tab.target,
          ),
        );
      }
    }
  }

  /// 记下当前标签与当前标签。失败静默（只是「记住上次状态」，不该影响预览）。
  void _savePreviewState() {
    final value = encodePreviewState([
      for (final tab in _tabs)
        // `change`（瞬时 diff）与 `computer`（后台会话，生命周期归 agent）都不恢复：
        // 重启后它们要么过期、要么已经结束，恢复出来只是死标签。
        if (tab.kind != 'change' &&
            tab.kind != 'computer' &&
            tab.kind != 'side_chat')
          SavedPreviewTab(
            id: tab.id,
            title: tab.title,
            kind: tab.kind,
            target: tab.target,
          ),
    ], _activeTabId);
    writePluginKv(
      id: _previewStateId,
      key: _previewStateKey,
      value: value,
    );
    final artifacts = encodePreviewState([
      for (final tab in _artifactTabs.take(200))
        // `change` 是瞬时 diff：重启后快照可能已经确认 / 撤销，恢复出来只是死标签。
        if (tab.kind == 'file')
          SavedPreviewTab(
            id: tab.id,
            title: tab.title,
            kind: tab.kind,
            target: tab.target,
          ),
    ], 'workspace');
    writePluginKv(
      id: _previewStateId,
      key: _artifactsStateKey,
      value: artifacts,
    );
  }

  /// 标签 id：同一文件（大小写 / 斜杠不同）永远落到同一个 id。
  String _tabIdFor(String kind, String target) =>
      kind == 'workspace' ? 'workspace' : '$kind:${normalizePathKey(target)}';

  /// 打开 / 切换一条预览标签；返回是否新增了标签。
  ///
  /// 去重口径：`file` / `change` 按 **normalizePathKey** 合并（同一个文件不同写法
  /// 不会开第二个标签）；其它 kind 按同 kind + 同 target。
  bool _applyPreviewRequest(PreviewTabRequest request) {
    if (!mounted) {
      return false;
    }
    if (request.kind == 'workspace') {
      setState(() => _activeTabId = 'workspace');
      return false;
    }
    // 标签匹配也带上工作区根：AI 给绝对路径、浏览树给相对路径时必须命中同一个标签。
    final workspaceRoot = _rootPath ?? '';
    final targetKey = normalizePathKey(request.target, workspaceRoot);
    var added = false;
    setState(() {
      _PreviewTab? existing;
      for (final tab in _tabs) {
        final targetMatches =
            normalizePathKey(tab.target, workspaceRoot) == targetKey;
        if (!targetMatches) {
          continue;
        }
        final match = request.kind == 'file'
            // 打开「内容」时，同文件已有 diff 标签就复用它（不再开第二个）。
            ? tab.kind == 'file' || tab.kind == 'change'
            // 打开 diff 时只认 diff 标签；同文件的普通内容标签让位（升级成 diff）。
            : tab.kind == request.kind;
        if (match) {
          existing = tab;
          break;
        }
      }
      if (existing == null && request.kind == 'change') {
        // 同一文件已经有 file 标签：删掉它，换成 diff 标签（仍只有一个标签）。
        _tabs.removeWhere(
          (tab) =>
              tab.kind == 'file' &&
              normalizePathKey(tab.target, workspaceRoot) == targetKey,
        );
      }
      if (existing != null) {
        _activeTabId = existing.id;
        // 重新打开 / AI 又改了它：缓存作废重读（预览区只读，没有「未保存编辑」）。
        if (existing.kind == 'file') {
          final file = _readPreviewFile(existing.target);
          _tabFiles[existing.id] = file;
          _file = file;
          _selected = _isAbsolutePath(existing.target) ? null : existing.target;
        } else if (existing.kind == 'change') {
          // 重新打开 / AI 又改了它：缓存作废。真机走后台算（见 `_diffForTab`）。
          if (widget.loadChangeDiff != null) {
            _changeDiffs[existing.id] = _readChangeDiff(existing.target);
          } else {
            _changeDiffs.remove(existing.id);
          }
        }
        return;
      }
      final id = _tabIdFor(request.kind, request.target);
      final title = request.title.trim().isEmpty
          ? (request.target.split(RegExp(r'[\\/]')).last)
          : request.title;
      _tabs.add(
        _PreviewTab(
          id: id,
          // 用户要求的形态是「预览: <应用名>」；模型有时只给应用名，这里补齐。
          title: request.kind == 'app' && !title.startsWith('预览')
              ? '预览: $title'
              : title,
          kind: request.kind,
          target: request.target,
        ),
      );
      _activeTabId = id;
      if (request.kind == 'file') {
        final file = _readPreviewFile(request.target);
        _tabFiles[id] = file;
        _file = file;
        _selected = _isAbsolutePath(request.target) ? null : request.target;
      } else if (request.kind == 'change') {
        // 快照 diff 放到后台算（大文件会阻塞 Rust FFI）；先显示轻量加载态。
        if (widget.loadChangeDiff != null) {
          _changeDiffs[id] = _readChangeDiff(request.target);
        }
      }
      added = true;
    });
    if (added) {
      _scrollTabsToEnd();
    }
    // 预览请求可能把激活标签切到 `app`（或切走它）：定时器跟着走（P1-3）。
    _syncAppTimer();
    _savePreviewState();
    if (added && request.kind == 'change') {
      unawaited(_loadChangeDiffFor(_activeTab));
    }
    return added;
  }

  /// 打开某个文件的 diff 标签（AI 改动卡 / 抽屉一行）。
  void _openChangeTab(String path) {
    final target = path.trim();
    if (target.isEmpty) {
      return;
    }
    _undockIfNeeded();
    _applyPreviewRequest(
      PreviewTabRequest(
        title: target.split(RegExp(r'[\\/]')).last,
        kind: 'change',
        target: target,
      ),
    );
  }

  /// 打开某个文件的只读内容标签（绝对 / 相对路径都认）。
  void _openPathTab(String path) {
    final target = path.trim();
    if (target.isEmpty) {
      return;
    }
    _undockIfNeeded();
    _applyPreviewRequest(
      PreviewTabRequest(
        title: target.split(RegExp(r'[\\/]')).last,
        kind: 'file',
        target: target,
      ),
    );
  }

  /// 打开一条 URL 标签。
  void _openUrlTab(String url) {
    final target = url.trim();
    if (target.isEmpty) {
      return;
    }
    final uri = Uri.tryParse(target);
    final title = uri == null
        ? '预览: URL'
        : (uri.path.isEmpty
              ? '预览: ${uri.host}'
              : '预览: ${uri.host}${uri.path}');
    _undockIfNeeded();
    _applyPreviewRequest(
      PreviewTabRequest(title: title, kind: 'url', target: target),
    );
  }

  void _selectPath(String path, {String? title}) {
    final target = path.trim();
    if (target.isEmpty) {
      return;
    }
    _applyPreviewRequest(
      PreviewTabRequest(
        title: title ?? target.split(RegExp(r'[\\/]')).last,
        kind: 'file',
        target: target,
      ),
    );
  }

  void _activateTab(_PreviewTab tab) {
    _undockIfNeeded();
    setState(() {
      _activeTabId = tab.id;
      if (tab.kind == 'file') {
        final cached = _tabFiles[tab.id];
        final file = _isAbsolutePath(tab.target)
            ? _readPreviewFile(tab.target)
            : (cached ?? _readPreviewFile(tab.target));
        _tabFiles[tab.id] = file;
        _file = file;
        _selected = _isAbsolutePath(tab.target) ? null : tab.target;
      } else if (tab.kind == 'change') {
        // 缓存里没有（或上次只拿到空结果）就走后台加载，绝不冻住 UI 线程。
        if (!_changeDiffs.containsKey(tab.id) &&
            !_changeDiffLoading.contains(tab.id)) {
          unawaited(_loadChangeDiffFor(tab));
        }
      }
    });
    _savePreviewState();
    // 切到应用标签就抓帧，切走就把定时器停掉（P1-3）。
    _syncAppTimer();
  }

  Future<void> _closeTab(_PreviewTab tab) async {
    if (_dirtyTabs.contains(tab.id)) {
      final ok = await _confirmCloseDirty(tab);
      if (!ok || !mounted) {
        return;
      }
    }
    _undockIfNeeded();
    setState(() {
      _tabs.removeWhere((t) => t.id == tab.id);
      _forgetTab(tab.id);
      if (_tabs.isEmpty) {
        // 用户 2026-11-14：标签可以关到空，但空的时候自动把「工作区」放回来。
        _tabs.add(
          const _PreviewTab(id: 'workspace', title: '工作区', kind: 'workspace'),
        );
        _activeTabId = 'workspace';
        _selected = null;
        _file = null;
        return;
      }
      if (_activeTabId == tab.id) {
        final next = _tabs.last;
        _activeTabId = next.id;
        _selected = null;
        _file = null;
      }
    });
    _syncAppTimer();
    _savePreviewState();
  }

  Future<bool> _confirmCloseDirty(_PreviewTab tab) async {
    final result = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        backgroundColor: LunacColors.background,
        title: Text(
          '关闭「${tab.title}」',
          style: TextStyle(color: LunacColors.text, fontSize: 13.5),
        ),
        content: Text(
          '这个文件还有未保存的修改。关闭会丢弃这些修改。',
          style: TextStyle(
            color: LunacColors.textDim,
            fontSize: 12,
            height: 1.5,
          ),
        ),
        actions: [
          LunacButton(
            label: '取消',
            tone: LunacButtonTone.secondary,
            onPressed: () => Navigator.of(ctx).pop(false),
          ),
          LunacButton(
            label: '放弃并关闭',
            tone: LunacButtonTone.danger,
            onPressed: () => Navigator.of(ctx).pop(true),
          ),
        ],
      ),
    );
    return result == true;
  }

  /// 取走 agent 通过 Rust 队列转交过来的预览标签（独立窗 / 老桥的 1 秒轮询兜底）。
  void _pullPreviewTabs() {
    final requests = widget.pullTabs?.call() ?? takePreviewTabs();
    if (requests.isEmpty || !mounted) {
      return;
    }
    for (final request in requests) {
      _applyPreviewRequest(request);
    }
  }

  Widget _buildPreview() {
    final tab = _activeTab;
    final file = _file;
    if (file == null) {
      return Center(
        child: Text(
          '选一个文件查看内容',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    }
    final diff = _diffForTab(tab);
    final hasReview =
        diff != null && diff.ok && !diff.binary && diff.lines.isNotEmpty;
    final mode = _previewModeFor(tab);
    final showSplit = hasReview && mode == 'split';
    final showUnified = hasReview && mode == 'diff';
    final dirty = _dirtyTabs.contains(tab.id);
    final editable = !file.truncated;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 8, 6),
          child: Row(
            children: [
              Expanded(
                child: Text(
                  file.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(color: LunacColors.text, fontSize: 12),
                ),
              ),
              Text(
                _formatBytes(file.size),
                style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
              ),
              if (_isMarkdownPath(tab.target)) ...[
                const SizedBox(width: 6),
                _buildMarkdownModeToggle(tab),
              ],
              const SizedBox(width: 6),
              // 「保存」永远紧贴在「打开」左边（用户 2026-12-02 口径）。
              _buildSaveButton(tab, enabled: dirty && editable),
              _buildDiscardButton(tab),
              const SizedBox(width: 4),
              _buildOpenButton(file.path),
            ],
          ),
        ),
        if (hasReview) _buildReviewBar(tab, diff),
        Divider(height: 1, color: LunacColors.border),
        Expanded(
          child: showSplit
              ? _buildSplitDiff(tab, diff)
              : showUnified
              ? _buildDiffBody(diff, path: tab.target)
              : _buildPreviewBody(tab, file),
        ),
      ],
    );
  }

  Widget _buildPreviewBody(_PreviewTab tab, SandboxFile file) {
    if (!file.ok) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Text(
            file.error.isEmpty ? '读不了这个文件' : file.error,
            textAlign: TextAlign.center,
            style: TextStyle(color: LunacColors.danger, fontSize: 12),
          ),
        ),
      );
    }
    switch (file.kind) {
      case 'image':
        return Center(
          child: Padding(
            padding: const EdgeInsets.all(10),
            child: Image.file(
              File(file.path),
              fit: BoxFit.contain,
              errorBuilder: (context, error, stack) => Text(
                '图片无法显示',
                style: TextStyle(color: LunacColors.danger, fontSize: 12),
              ),
            ),
          ),
        );
      case 'text':
        // CMD-118：`.md` 默认渲染成 Markdown 预览（点顶栏「源码」切回编辑器）。
        if (_isMarkdownPath(tab.target) &&
            !_markdownSourceTabs.contains(tab.id)) {
          return _buildMarkdownPreview(tab, file);
        }
        return _buildEditorBody(tab);
      default:
        return _buildUnsupportedFile(file.path, file);
    }
  }

  /// 是不是 Markdown 文件（决定默认「渲染预览」还是「源码」）。
  bool _isMarkdownPath(String path) {
    final lower = path.toLowerCase();
    return lower.endsWith('.md') || lower.endsWith('.markdown');
  }

  /// 顶栏的「源码 / 预览」切换（只出现在 Markdown 文件上）。
  Widget _buildMarkdownModeToggle(_PreviewTab tab) {
    final rendering = !_markdownSourceTabs.contains(tab.id);
    return LunacButton(
      key: const ValueKey('preview-markdown-mode-btn'),
      label: rendering ? '源码' : '预览',
      icon: rendering ? Icons.code : Icons.visibility_outlined,
      tone: LunacButtonTone.ghost,
      compact: true,
      tooltip: rendering ? '切换到 Markdown 源码' : '切换到 Markdown 渲染预览',
      onPressed: () => setState(() {
        if (rendering) {
          _markdownSourceTabs.add(tab.id);
        } else {
          _markdownSourceTabs.remove(tab.id);
        }
      }),
    );
  }

  /// Markdown 渲染预览：正文取编辑缓冲（未保存的改动也照原样显示）。
  ///
  /// 链接 / 复选框回写都只改**这个标签**的编辑缓冲，脏态交给 [ _onEditorChanged ]，
  /// 保存仍走顶栏「保存」（不偷偷落盘）。
  Widget _buildMarkdownPreview(_PreviewTab tab, SandboxFile file) {
    final editor = _editorForTab(tab);
    final text = editor?.text ?? file.text;
    final truncated = (_tabFiles[tab.id] ?? file).truncated;
    final editable = editor != null && !truncated;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (truncated)
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 6, 12, 0),
            child: Text(
              '文件较大，只显示前 256 KiB（只读）',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
          ),
        Expanded(
          child: MarkdownPreviewView(
            key: ValueKey('markdown-preview-${tab.id}'),
            text: text,
            onTapLink: _openMarkdownLink,
            onToggleCheckbox: editable ? _toggleMarkdownCheckbox(tab) : null,
          ),
        ),
      ],
    );
  }

  /// 点 Markdown 里的链接：外部地址交给系统浏览器，相对 `.md`（以及其它相对
  /// 路径）按当前文件父目录解析后开成新的预览标签。
  void _openMarkdownLink(String target) {
    final link = target.trim();
    if (link.isEmpty) {
      return;
    }
    final lower = link.toLowerCase();
    if (lower.startsWith('http://') ||
        lower.startsWith('https://') ||
        lower.startsWith('mailto:')) {
      openPath(link);
      return;
    }
    final tab = _activeTab;
    final base = _dirOfPath(tab.target);
    final resolved = _resolveRelativePath(base, link.split('#').first);
    if (resolved.isEmpty) {
      return;
    }
    _undockIfNeeded();
    _openPathTab(resolved);
  }

  /// 复选框回写：把源文第 [lineIndex] 行的 `- [ ]` / `- [x]` 翻面。
  void Function(int lineIndex, bool checked) _toggleMarkdownCheckbox(
    _PreviewTab tab,
  ) {
    return (lineIndex, checked) {
      final editor = _editors[tab.id];
      if (editor == null) {
        return;
      }
      final text = editor.text;
      final lines = text.split('\n');
      if (lineIndex < 0 || lineIndex >= lines.length) {
        return;
      }
      final pattern = RegExp(r'^(\s*[-*]\s+\[)([ xX])(\])');
      final match = pattern.firstMatch(lines[lineIndex]);
      if (match == null) {
        return;
      }
      final flag = checked ? 'x' : ' ';
      if (match.group(2) == flag) {
        return;
      }
      lines[lineIndex] =
          '${match.group(1)}$flag${match.group(3)}'
          '${lines[lineIndex].substring(match.end)}';
      final updated = lines.join('\n');
      final selection = editor.selection;
      editor.value = TextEditingValue(
        text: updated,
        selection: TextSelection.collapsed(
          offset: selection.baseOffset.clamp(0, updated.length),
        ),
      );
    };
  }

  /// 路径所在目录（保留原书写风格：绝对路径用 `\`，相对路径用 `/`）。
  String _dirOfPath(String path) {
    if (path.isEmpty) {
      return '';
    }
    final slash = math.max(path.lastIndexOf('/'), path.lastIndexOf(r'\'));
    if (slash < 0) {
      return '';
    }
    // `C:\a.md` 的目录是 `C:`，不要退化成空串。
    return path.substring(0, slash);
  }

  /// 相对路径解析：`..` 回退一级，`.` 原样跳过。
  String _resolveRelativePath(String base, String relative) {
    final rel = relative.trim().replaceAll('\\', '/');
    if (_isAbsolutePath(rel)) {
      return rel;
    }
    final absoluteBase = _isAbsolutePath(base);
    final parts = <String>[
      for (final part in base.replaceAll('\\', '/').split('/'))
        if (part.isNotEmpty) part,
    ];
    for (final part in rel.split('/')) {
      if (part.isEmpty || part == '.') {
        continue;
      }
      if (part == '..') {
        if (parts.isNotEmpty) {
          parts.removeLast();
        }
        continue;
      }
      parts.add(part);
    }
    if (parts.isEmpty) {
      return '';
    }
    final separator = absoluteBase ? r'\' : '/';
    return parts.join(separator);
  }

  /// 可编辑代码区（截断的大文件走只读兜底）。
  Widget _buildEditorBody(_PreviewTab tab) {
    final editor = _editorForTab(tab);
    if (editor == null) {
      return Center(
        child: Text(
          '读不了这个文件',
          style: TextStyle(color: LunacColors.danger, fontSize: 12),
        ),
      );
    }
    final file = _tabFiles[tab.id] ?? (tab.id == _activeTabId ? _file : null);
    final truncated = file?.truncated == true;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (truncated)
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 6, 12, 0),
            child: Text(
              '文件较大，只显示前 256 KiB（只读）',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
          ),
        Expanded(
          child: LunacCodeEditor(
            key: _editorKeys.putIfAbsent(
              tab.id,
              () => GlobalKey<LunacCodeEditorState>(),
            ),
            controller: editor,
            filePath: tab.target,
            readOnly: truncated,
            onSave: truncated ? null : () => unawaited(_saveTab(tab)),
          ),
        ),
      ],
    );
  }

  /// 按需给标签建一个语法高亮控制器（同一个标签复用同一份缓冲）。
  CodeSyntaxController? _editorForTab(_PreviewTab tab) {
    final existing = _editors[tab.id];
    if (existing != null) {
      return existing;
    }
    final cached = _tabFiles[tab.id];
    final file = cached != null && cached.ok && cached.kind == 'text'
        ? cached
        : _readPreviewFile(tab.target);
    if (file == null || !file.ok || file.kind != 'text') {
      return null;
    }
    _tabFiles[tab.id] = file;
    final controller = CodeSyntaxController(
      text: file.text,
      filePath: tab.target,
    );
    controller.addListener(() => _onEditorChanged(tab.id));
    _editors[tab.id] = controller;
    _savedTexts[tab.id] = file.text;
    return controller;
  }

  void _onEditorChanged(String tabId) {
    final editor = _editors[tabId];
    if (editor == null) {
      return;
    }
    final dirty = editor.text != (_savedTexts[tabId] ?? '');
    if (dirty == _dirtyTabs.contains(tabId)) {
      return;
    }
    setState(() {
      if (dirty) {
        _dirtyTabs.add(tabId);
      } else {
        _dirtyTabs.remove(tabId);
      }
    });
  }

  /// 保存当前标签：绝对路径直写，相对路径走沙箱桥（只新建不覆盖时退回直写）。
  Future<void> _saveTab(_PreviewTab tab) async {
    final editor = _editors[tab.id];
    if (editor == null || !_dirtyTabs.contains(tab.id)) {
      return;
    }
    final content = editor.text;
    var ok = false;
    var error = '';
    if (widget.saveFile != null) {
      ok = widget.saveFile!(tab.target, content);
    } else if (_isAbsolutePath(tab.target)) {
      try {
        await File(tab.target).writeAsString(content);
        ok = true;
      } catch (e) {
        hostLogWarn('[sandbox] 保存失败：$e');
        error = '保存失败，详情见日志';
      }
    } else {
      final result = sandboxWriteFile(tab.target, content);
      if (result.ok) {
        ok = true;
      } else {
        // `sandboxWriteFile` 只新建不覆盖：已存在的草稿文件按绝对路径直写。
        try {
          await File(_absOf(tab.target)).writeAsString(content);
          ok = true;
        } catch (e) {
          hostLogWarn('[sandbox] 保存失败：$e');
          error = '保存失败，详情见日志';
        }
      }
    }
    if (!mounted) {
      return;
    }
    if (!ok) {
      _setMessage(error.isEmpty ? '保存失败（详情见日志）' : error, error: true);
      return;
    }
    final file = _readPreviewFile(tab.target);
    _savedTexts[tab.id] = content;
    _changeDiffs[tab.id] = _readChangeDiff(tab.target);
    setState(() {
      _dirtyTabs.remove(tab.id);
      if (file != null && file.ok) {
        _tabFiles[tab.id] = file;
        if (tab.id == _activeTabId) {
          _file = file;
        }
      }
      _error = false;
      _message = '已保存：${tab.target}';
    });
  }

  Widget _buildMessage() {
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.fromLTRB(14, 6, 14, 8),
      child: Text(
        _message!,
        style: TextStyle(
          color: _error ? LunacColors.danger : LunacColors.textMuted,
          fontSize: 11,
        ),
      ),
    );
  }
}

/// 字节数 → 人话（面板内共用 [formatByteSize]，`forbidden.md` §62）。
String _formatBytes(int bytes) =>
    formatByteSize(bytes, placeholder: byteSizePlaceholder);

/// diff 后台计算中的轻量加载态（只有一枚 16px 转圈 + 一行说明，不铺满视口）。
class _ChangeDiffLoading extends StatelessWidget {
  const _ChangeDiffLoading();

  @override
  Widget build(BuildContext context) {
    return Center(
      key: const ValueKey('change-diff-loading'),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          SizedBox(
            width: 16,
            height: 16,
            child: CircularProgressIndicator(
              strokeWidth: 1.6,
              color: LunacColors.accent,
            ),
          ),
          const SizedBox(height: 8),
          Text(
            '正在读取改动…',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        ],
      ),
    );
  }
}

/// `AI 改动` 树的一行（只列 AI 新建 / 修改 / 删除过的文件）。
class _AiChangeRow {
  const _AiChangeRow({
    required this.path,
    required this.name,
    required this.relativePath,
    this.added,
    this.removed,
    this.modifiedMs = 0,
    this.created = false,
    this.deleted = false,
  });

  final String path;
  final String name;
  final String relativePath;
  final int? added;
  final int? removed;
  final int modifiedMs;

  /// AI 新建（快照不存在旧文件）。
  final bool created;

  /// 原文件已被删除（有快照但当前不存在）。
  final bool deleted;
}

/// 并排 Diff 的一行：左右各自可能为空（纯删除 / 纯新增）。
class _SideBySideRow {
  const _SideBySideRow({this.left, this.right});

  final ChangeDiffLine? left;
  final ChangeDiffLine? right;
}

/// 预览窗里的一个标签（VS Code 风格的标签页）。
class _PreviewTab {  const _PreviewTab({    required this.id,
    required this.title,
    required this.kind,
    this.target = '',
  });

  final String id;
  final String title;

  /// `workspace` / `file` / `app` / `url`
  final String kind;
  final String target;
}

/// 当前标签数量（测试用：验证 Windows 路径去重不会开出第二个标签）。
@visibleForTesting
int sandboxTabCount(SandboxController controller) =>
    controller._panel?._tabs.length ?? 0;

/// 单层目录缓存里的条目数（测试用：验证「全部文件」不再有 2000 条上限）。
@visibleForTesting
int? sandboxDirEntryCount(SandboxController controller, String rel) =>
    controller._panel?._dirListings[rel]?.entries.length;

/// 当前终端面板高度（测试用：验证拖动后的高度被恢复 / 落盘）。
@visibleForTesting
double? sandboxTerminalHeight(SandboxController controller) =>
    controller._panel?._terminalHeight;
