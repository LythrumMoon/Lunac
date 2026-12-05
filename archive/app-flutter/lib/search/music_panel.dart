// 音乐面板（v1 `music` 插件「本地音乐」那一页的原生等价物）。
//
// 信息架构对齐 v1 当前最终效果（`app/src/plugins/builtin/music.ts` 的本地页）：
//   · 左栏（`renderLocalSide`）：本地音乐标题 + 「全部曲目」+ 每个曲库目录（带曲目数），
//     点一行 = 把主区过滤到那个目录；
//   · 主区（`renderLocalMain`）：筛选框 + 扫描 + 曲目表（序号 / 封面 / 标题 / 歌手·专辑 / 时长）；
//   · 底部播放条（`#music-lnowbar`）：顶部 2px 进度 + 正在播放 + 模式 / 上一首 / 播放暂停 /
//     下一首 / 停止 + 时间 / 音量；
//   · 播放界面（`#music-v-player`）：点「正在播放」进入，封面 + 歌名 + 滚动歌词 + 进度 / 控制，
//     返回歌单退出（Esc 也先回歌单）。
//
// 与 v1 的差异（如实降级，不放假按钮）：
//   · **Spotify 在线库已接入**（`music_spotify.rs`）：标题栏那颗按钮打开指挥台弹窗，
//     含 OAuth PKCE 授权 / 断开 / 正在播放 / 播放控制 / 设备接管 / 歌单 / 搜索；
//     未连接时可展开「使用自己的 Client ID」填 Client ID + 回调端口（与 v1 同一条路）；
//     **本机播放（librespot）按用户 2026-11-19 的裁决移除**，不启动子进程、不接本机 PCM；
//   · **歌词已接在线**（LRCLIB → LRCLIB 搜索 → 网易云兜底，与 v1 三级口径一致）；
//   · v1 左栏的「自定义队列」与 `.m3u/.m3u8/.pls` 导入：v2 落
//     `config/music-queues.json`（多条歌单），左栏在曲库目录之后列出，点一行只看该队列；
//   · v1 本地曲目没有歌词（`music.ts:1778-1780`），v2 按本次需求补上同名 `.lrc`；
//   · v1 关面板会停掉本地播放（`stopMusicPolling` 里的 `player_stop`），本面板
//     `dispose` 同样停止播放。
import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart' show ScrollDirection;
import 'package:flutter/services.dart';

import '../platform/music.dart';
import '../platform/host_log.dart';
import '../platform/plugin_kv.dart';
import '../platform/plugin_teardown.dart';
import '../platform/plugin_window_self.dart';
import '../platform/text_match.dart';
import '../theme.dart';
import '../widgets/lunac_controls.dart';
import 'folder_picker.dart';
import 'tuning_page.dart';

part 'music/spotify_sheet.dart';

/// 本地播放模式（v1 `localMode`；循环顺序 off → shuffle → repeat_all → repeat_one）。
enum _PlayMode { off, shuffle, repeatAll, repeatOne }

const double _lyricLineExtent = 32;

/// 底部播放条高度。播放队列浮层的下沿就贴在这个高度上（严格贴住播放条顶边）。
const double _nowBarHeight = 62;

/// 「打开播放界面」组合按钮的设计宽度（用户 2026-11-24：540 → 240）。
const double _nowLeftWidth = 240.0;

/// 播放状态在插件存储里的键（`config/plugin-data/music/kv/…`）。
const String _playbackStateKey = 'playback_state';

/// 播放状态落盘的默认读法（测试可注入替代实现，见 [MusicPanel.loadPlaybackState]）。
Map<String, dynamic>? _readPlaybackStateFromHost() {
  final reply = readPluginKv('music', _playbackStateKey);
  final value = reply.value;
  if (!reply.ok || !reply.found || value is! Map) {
    return null;
  }
  return Map<String, dynamic>.from(value);
}

/// 播放状态落盘的默认写法。
void _writePlaybackStateToHost(Map<String, dynamic> value) {
  writePluginKv(id: 'music', key: _playbackStateKey, value: value);
}

class MusicPanel extends StatefulWidget {
  const MusicPanel({
    super.key,
    required this.onClose,
    this.createEngine,
    this.loadLibrary,
    this.loadQueues,
    this.saveQueues,
    this.onMiniMode,
    this.loadPlaybackState,
    this.savePlaybackState,
    this.autoPlayFirst = false,
    this.autoCloseAfter,
    this.smokeMiniSeconds = 0,
    this.windowControls,
  });

  /// 关闭面板（Esc / 返回按钮）。
  final VoidCallback onClose;

  /// 独立窗的「置顶 / 最小化 / 关闭」（由 `plugin_window_main` 注入）。
  /// 非 null ⇒ 替换标题栏里的「返回」；null ⇒ 内嵌模式，保留返回。
  final Widget? windowControls;

  /// 测试注入用；null = 真实的 Rust 播放引擎（`rust/src/player.rs`）。
  final MusicAudioEngine Function()? createEngine;

  /// 测试注入用；null = 真实的 Rust 曲库读取。
  final Future<MusicLibrary?> Function()? loadLibrary;

  /// 测试注入用；null = 真实的 `config/music-queues.json` 读取。
  final List<MusicQueue>? Function()? loadQueues;

  /// 测试注入用；null = 真实的写盘（成功返回 null，失败返回一句人话）。
  final String? Function(List<MusicQueue> queues)? saveQueues;

  /// 测试注入用；null = 原生窗口小窗模式（`plugin_window_self.dart`）。
  final Future<void> Function(bool mini)? onMiniMode;

  /// 测试注入用；null = 真实的 `readPluginKv('music', 'playback_state')`。
  final Map<String, dynamic>? Function()? loadPlaybackState;

  /// 测试注入用；null = 真实的 `writePluginKv` 写盘。
  final void Function(Map<String, dynamic> state)? savePlaybackState;

  /// 运行时冒烟（`--dart-define=LUNAC_SMOKE`）：载入曲库后自动播放第一首。
  final bool autoPlayFirst;

  /// 运行时冒烟：播放后多久走正常关窗协议（null = 不自动关）。
  final Duration? autoCloseAfter;

  /// 运行时冒烟：播放后第几秒进入小窗、再过几秒退出（0 = 不测）。
  final int smokeMiniSeconds;

  @override
  State<MusicPanel> createState() => _MusicPanelState();
}

class _MusicPanelState extends State<MusicPanel> {
  late final FocusNode _panelFocus = FocusNode(
    debugLabel: 'music-panel',
    onKeyEvent: _onKey,
  );

  final TextEditingController _filter = TextEditingController();
  final ScrollController _trackScroll = ScrollController();
  final ScrollController _lyricsScroll = ScrollController();

  /// 播放队列浮层的滚动控制器（CMD-056）：只用来把正在播放的那一行带进视野。
  final ScrollController _queueScroll = ScrollController();

  /// 一次性的「滚到这首」请求（CMD-056，v1 M2-21 ③ 的 `localScrollToPath`）。
  ///
  /// 曲目表还没建 / 曲目不在当前筛选结果里时先记下来，下一帧列表就绪后再消费。
  String? _pendingScrollPath;

  MusicLibrary? _library;
  List<MusicTrack> _tracks = const [];

  /// 曲库目录（v1 形态：SQLite 的 `roots` 表，带曲目数 / 目录是否还在）。
  List<MediaRoot> _mediaRoots = const [];

  /// 命中总数（可能大于已加载的 `_tracks.length`；被截断时界面要如实说明）。
  int _totalTracks = 0;

  /// 扫描进度（后台线程 + 500ms 轮询）。
  MediaScanStatus _scan = MediaScanStatus.idle;
  Timer? _scanPoll;

  /// 冒烟用的自动关窗计时器（只在 `autoCloseAfter` 注入时存在）。
  Timer? _autoCloseTimer;

  /// 当前正在浏览的播放列表（v1 `mediaList`：它**不是**一根目录，不进 `roots`）。
  String? _playlistName;
  String? _playlistPath;
  List<MusicTrack> _queue = const [];
  bool _loading = true;
  bool _unavailable = false;
  String? _loadError;

  MusicTrack? _currentTrack;
  String? _currentPath;

  /// 打开序号的令牌：快速连点两首时，后一次打开会作废前一次的回调。
  int _openSeq = 0;

  MusicAudioEngine? _engine;
  final List<StreamSubscription<dynamic>> _subscriptions = [];

  Duration _position = Duration.zero;

  /// 高频播放态（P1-4）：位置 / 拖动预览 / 当前歌词行。
  ///
  /// 播放时引擎每 250ms 报一次位置。以前这个 `setState` 会重建整块 4,700 行的
  /// `MusicPanel`（曲库表 + 队列 + 左栏全部重排）。现在只有进度条与歌词区挂
  /// `ValueListenableBuilder`，其余部件一帧都不重建。
  ///
  /// 这三个值仍然保留在字段里（[_position] 等）：测试要能同步读到当前状态，
  /// 引擎侧的业务判断（`_position >= duration` 之类）也不该依赖监听器。
  /// 写入口统一经过 [_setPosition] / [_setDragMs] / [_setActiveLine]。
  final ValueNotifier<double> _positionMsListenable = ValueNotifier<double>(0);
  final ValueNotifier<double?> _dragMsListenable = ValueNotifier<double?>(null);
  final ValueNotifier<int> _activeLineListenable = ValueNotifier<int>(-1);

  Duration? _duration;
  bool _playing = false;
  double _volume = 0.8;
  _PlayMode _mode = _PlayMode.off;

  MusicLyrics? _lyrics;
  bool _lyricsLoading = false;
  int _activeLine = -1;
  bool _followSuspended = false;
  Timer? _followTimer;

  String? _notice;
  String? _playError;
  final List<int> _shuffleHistory = [];

  /// 曲库目录（v1 本地音乐「修改列表」的编辑态）与它的错误行。
  bool _managingRoots = false;
  String? _rootError;

  /// 左栏当前选中的目录（空串 = 「全部曲目」，与 v1 `mediaRootSel` 同口径）。
  String _selectedRoot = '';

  /// 自定义队列（v1 `localQueues` 的多条版）。null = 桥接不可用（左栏不画这一段）。
  List<MusicQueue>? _queues;

  /// 左栏当前选中的队列 id（null = 看媒体库；与目录选中互斥）。
  String? _activeQueueId;

  /// 「修改列表」编辑态里已点过一次、等第二下确认的队列 id。
  String? _queueArmedId;
  Timer? _queueArmTimer;
  String? _queueError;

  /// 左栏队列段下方的成功提示（v1 `music.local_queue_created` 那句话）。
  String? _queueNotice;

  /// v1 `#music-queue-dlg`「添加队列」小窗（名字 + 添加文件 + 已选清单 + 确定/取消）。
  bool _queueDialogOpen = false;
  final TextEditingController _queueName = TextEditingController();
  final List<String> _queueDraftFiles = [];
  String? _queueDialogError;

  /// v1 `queueEditOn`：自定义队列的「勾选歌曲 → 添加到队列」编辑态。
  bool _queuePickMode = false;

  /// 编辑态里勾中的曲目路径（小写，Windows 路径大小写不敏感）。
  final Set<String> _pickedPaths = {};

  /// Shift 连选的锚点（上一次单击的行号；-1 = 还没有）。
  int _pickAnchor = -1;

  /// 播放界面（v1 `#music-v-player`）：点播放条左侧「正在播放」进入，返回歌单退出。
  bool _playerView = false;

  /// 小窗播放模式（用户 2026-11-22）：停止键右侧的按钮把**窗口本身**缩成
  /// 360×148，退出时恢复原矩形（原生 `miniOn/miniOff`）。
  bool _miniPlayer = false;

  /// 调音页（v1 `#music-v-tuning`）：标题栏那颗「调音」进入，Esc / ← 回本地音乐。
  bool _tuningOpen = false;

  /// 播放队列浮层（v1 `#music-lq-dd`）的开关。
  /// 用状态位而不是 `MenuAnchor`：浮层要严格贴住播放条顶边，不能被系统菜单
  /// 的 `alignmentOffset` 顶到半空中（用户 2026-11-24 的第 13 条）。
  bool _playQueueOpen = false;

  /// 曲目表里被单击选中的行（高亮用；双击才播放）。
  String? _selectedTrackPath;

  /// 已经交给引擎 `open()` 的曲目路径（CMD-058）。
  ///
  /// 重开面板时只会**恢复**「上次放到哪首 / 放到哪」，不会自动出声；用户按播放时
  /// 才能靠这个判据知道「引擎里还没有这一首」，先 open + 定位再 play。
  String? _openedPath;

  /// 恢复出来、等曲库载入后再匹配的那首（`_afterLibraryLoaded` 消费）。
  String? _pendingRestorePath;
  int _pendingRestorePositionMs = 0;

  /// 音量拖动过程中的落盘节流（松手那一刻会立刻再存一次）。
  Timer? _volumeSaveTimer;

  /// 上一次单击的行与时间：350ms 内的第二击才算双击（用户 2026-11-25）。
  ///
  /// 不用 `InkWell.onDoubleTap`：只要挂了双击识别器，手势竞技场会为**每次**
  /// 单击等满 300ms 才判负，高亮因此肉眼可见地迟钝。这里自己记时间戳，
  /// 单击立刻高亮，第二击落在 350ms 内就直接播放。
  String? _lastTrackTapPath;
  DateTime? _lastTrackTapAt;

  List<String> get _roots => _library?.roots ?? const [];

  @override
  void initState() {
    super.initState();
    // 播放状态先铺一遍再读库（CMD-058）：左栏选中项 / 模式 / 音量都是界面立刻
    // 就画的东西；曲目那一半要等 `_afterLibraryLoaded` 才能对上号。
    _restorePlaybackState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _panelFocus.requestFocus();
      }
    });
    unawaited(_loadLibrary());
    _loadQueues();
  }

  /// ── 播放状态持久化（CMD-058）─────────────────────────────────
  ///
  /// Schema：`{"mode", "volume", "currentPath", "positionMs", "selectedRoot",
  /// "activeQueueId", "tuningOpen"}`。读 / 写都走注入回调，默认落
  /// `readPluginKv('music', 'playback_state')`（那座 DLL 在测试进程里没有）。
  Map<String, dynamic>? _loadPlaybackStateFromHost() {
    final injected = widget.loadPlaybackState;
    try {
      return injected != null
          ? injected()
          : _readPlaybackStateFromHost();
    } catch (_) {
      // 桥接不可用 / 存的值不是 JSON：当成「没存过」，界面照旧能用。
      return null;
    }
  }

  void _savePlaybackStateToHost(Map<String, dynamic> state) {
    final injected = widget.savePlaybackState;
    try {
      if (injected != null) {
        injected(state);
      } else {
        _writePlaybackStateToHost(state);
      }
    } catch (_) {
      // 同上：存不下去不能把界面带崩。
    }
  }

  /// 当前状态快照（与 [_restorePlaybackState] 的 schema 对称）。
  Map<String, dynamic> _playbackStateSnapshot() => {
    'mode': _mode.name,
    'volume': _volume,
    'currentPath': _currentPath,
    'positionMs': _position.inMilliseconds,
    'selectedRoot': _selectedRoot,
    'activeQueueId': _activeQueueId,
    'tuningOpen': _tuningOpen,
  };

  /// 存一次（每次状态变化都调；值很小，不做差异判断之外的功夫）。
  ///
  /// `dispose()` 里也要调：字段还在，正是最后一份真值。
  void _savePlaybackState() {
    _savePlaybackStateToHost(_playbackStateSnapshot());
  }

  /// 把存下来的状态铺到字段上。曲目那半先记进
  /// [_pendingRestorePath]，等曲库读完了再匹配（见 `_afterLibraryLoaded`）。
  void _restorePlaybackState() {
    final saved = _loadPlaybackStateFromHost();
    if (saved == null) {
      return;
    }
    final mode = saved['mode'];
    if (mode is String) {
      for (final candidate in _PlayMode.values) {
        if (candidate.name == mode) {
          _mode = candidate;
          break;
        }
      }
    }
    final volume = saved['volume'];
    if (volume is num) {
      _volume = volume.toDouble().clamp(0.0, 1.0);
    }
    final root = saved['selectedRoot'];
    if (root is String) {
      _selectedRoot = root;
    }
    final queueId = saved['activeQueueId'];
    _activeQueueId = queueId is String && queueId.isNotEmpty ? queueId : null;
    _tuningOpen = saved['tuningOpen'] == true;
    final path = saved['currentPath'];
    if (path is String && path.isNotEmpty) {
      _pendingRestorePath = path;
    }
    final positionMs = saved['positionMs'];
    if (positionMs is num && positionMs > 0) {
      _pendingRestorePositionMs = positionMs.toInt();
    }
  }

  /// 读自定义队列（`config/music-queues.json`）；桥接缺失时左栏不画这一段。
  void _loadQueues() {
    final queues = (widget.loadQueues ?? readMusicQueues)();
    if (!mounted) {
      return;
    }
    setState(() {
      _queues = queues;
      if (_activeQueueId != null &&
          !(queues?.any((queue) => queue.id == _activeQueueId) ?? false)) {
        _activeQueueId = null;
      }
    });
  }

  /// 写自定义队列（测试可注入；成功返回 null）。
  String? _saveQueues(List<MusicQueue> queues) {
    final injected = widget.saveQueues;
    return injected != null ? injected(queues) : saveMusicQueues(queues);
  }

  @override
  void dispose() {
    _followTimer?.cancel();
    _queueArmTimer?.cancel();
    _scanPoll?.cancel();
    _autoCloseTimer?.cancel();
    _volumeSaveTimer?.cancel();
    // 最后一次落盘：字段此刻还在，是整份状态里最完整的一份。
    _savePlaybackState();
    _queueName.dispose();
    for (final subscription in _subscriptions) {
      unawaited(subscription.cancel());
    }
    final engine = _engine;
    if (engine != null) {
      // v1 关面板 = 停掉本地播放（`stopMusicPolling` → `player_stop`）。
      // 停止 / 释放都吞掉异常：面板已经在拆，没有地方显示错误。
      final teardown = () async {
        try {
          await engine.stop();
        } catch (_) {
          // 没有会话 / 设备已释放都算正常。
        }
        try {
          await engine.dispose();
        } catch (_) {
          // 同上。
        }
      }();
      // 关窗要等它：引擎 dispose 会 await 在跑的 `Isolate.run`（解码 / 抽音轨），
      // 原生拆引擎时还有 isolate 在跑就是闪退（见 platform/plugin_teardown.dart）。
      registerPluginTeardown(teardown);
      unawaited(teardown);
    }
    _filter.dispose();
    _trackScroll.dispose();
    _queueScroll.dispose();
    _lyricsScroll.dispose();
    _panelFocus.dispose();
    _positionMsListenable.dispose();
    _dragMsListenable.dispose();
    _activeLineListenable.dispose();
    super.dispose();
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    // 自定义队列勾选态：Ctrl+A 全选 / 取消全选（用户 2026-11-22）。
    if (event is KeyDownEvent &&
        _queuePickMode &&
        HardwareKeyboard.instance.isControlPressed &&        event.logicalKey == LogicalKeyboardKey.keyA) {
      _togglePickAll();
      return KeyEventResult.handled;
    }
    if (event is KeyDownEvent &&
        event.logicalKey == LogicalKeyboardKey.escape) {
      // v1：小窗开着时 Esc 先关小窗，不退出插件（`music.ts:2189`）。
      if (_queueDialogOpen) {
        _closeQueueDialog();
        return KeyEventResult.handled;
      }
      // 小窗模式：Esc 先回完整窗口，不直接关插件。
      if (_miniPlayer) {
        _toggleMiniMode();
        return KeyEventResult.handled;
      }
      // 播放界面里 Esc 先回歌单（v1 用标题栏的 ← 退出播放态）。
      if (_playerView) {
        setState(() => _playerView = false);
        return KeyEventResult.handled;
      }
      // 调音页同理：Esc 先回本地音乐（v1 调音页是插件窗里的一页）。
      if (_tuningOpen) {
        setState(() => _tuningOpen = false);
        _savePlaybackState();
        return KeyEventResult.handled;
      }
      widget.onClose();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  Future<void> _loadLibrary() async {
    setState(() {
      _loading = true;
      _loadError = null;
      // 重新读曲库 ⇒ 主区回到「曲库视图」（播放列表只是借主区显示一次）。
      _playlistName = null;
      _playlistPath = null;
    });
    // 测试注入（单测）优先：那条路不看宿主库。
    if (widget.loadLibrary != null) {
      final library = await widget.loadLibrary!();
      if (!mounted) {
        return;
      }
      setState(() {
        _loading = false;
        _unavailable = library == null;
        _library = library;
        _tracks = library?.tracks ?? const [];
        _totalTracks = _tracks.length;
        _mediaRoots = const [];
        _loadError = library?.error;
        _shuffleHistory.clear();
      });
      _afterLibraryLoaded();
      return;
    }
    // v1 形态：打开面板**只查库**（不重新解析几千个文件的标签）。
    final rootsReply = readMediaRoots();
    final page = readMediaTracks(limit: 2000);
    if (page.ok) {
      if (!mounted) {
        return;
      }
      final roots = rootsReply.roots ?? const <MediaRoot>[];
      setState(() {
        _loading = false;
        _unavailable = false;
        _mediaRoots = roots;
        _library = MusicLibrary(
          tracks: page.items ?? const [],
          roots: [for (final root in roots) root.path],
          error: null,
        );
        _tracks = page.items ?? const [];
        _totalTracks = page.total;
        _loadError = rootsReply.ok ? null : rootsReply.error;
        _shuffleHistory.clear();
      });
      _afterLibraryLoaded();
      return;
    }
    // 桥接不可用（或库打不开）⇒ 退回同步全量扫描，界面照旧能用。
    final library = await loadMusicLibrary();
    if (!mounted) {
      return;
    }
    setState(() {
      _loading = false;
      _unavailable = library == null;
      _library = library;
      _tracks = library?.tracks ?? const [];
      _totalTracks = _tracks.length;
      _mediaRoots = const [];
      _loadError = library?.error;
      _shuffleHistory.clear();
    });
    _afterLibraryLoaded();
  }

  /// 曲库载入完成后的冒烟动作（默认什么都不做）。
  void _afterLibraryLoaded() {
    if (!mounted) {
      return;
    }
    _restoreLastTrack();
    if (widget.autoPlayFirst && _tracks.isNotEmpty) {
      _queue = List<MusicTrack>.of(_tracks);
      hostLogInfo('[music-smoke] auto-play ${_tracks.first.path}');
      unawaited(_playTrack(_tracks.first));
    }
    final closeAfter = widget.autoCloseAfter;
    if (closeAfter != null) {
      _autoCloseTimer?.cancel();
      _autoCloseTimer = Timer(closeAfter, () {
        if (mounted) {
          hostLogInfo('[music-smoke] auto-close after $closeAfter');
          widget.onClose();
        }
      });
    }
    if (widget.smokeMiniSeconds > 0) {
      Timer(const Duration(seconds: 2), () {
        if (!mounted) {
          return;
        }
        hostLogInfo('[music-smoke] mini-on');
        _toggleMiniMode();
      });
      Timer(Duration(seconds: 2 + widget.smokeMiniSeconds), () {
        if (!mounted || !_miniPlayer) {
          return;
        }
        hostLogInfo('[music-smoke] mini-off');
        _toggleMiniMode();
      });
    }
  }

  /// 把上次那首「放到哪」摆回界面上（CMD-058）。
  ///
  /// 只摆界面：**不出声**。引擎里此时还没有这一首，`_openedPath` 保持 null，
  /// 用户按播放时 [_togglePlay] 会先 open + seek 再 play。
  /// 曲库还没好 / 曲目已经被删 / 不是热键唤出后的首次载入 ⇒ 什么都不做。
  void _restoreLastTrack() {
    final path = _pendingRestorePath;
    if (path == null || path.isEmpty || widget.autoPlayFirst) {
      return;
    }
    final needle = path.toLowerCase();
    MusicTrack? match;
    for (final track in _tracks) {
      if (track.path.toLowerCase() == needle) {
        match = track;
        break;
      }
    }
    if (match == null) {
      // 曲目已经不在了（文件被删 / 换了目录）：清掉挂起的还原请求。
      _pendingRestorePath = null;
      _pendingRestorePositionMs = 0;
      return;
    }
    final track = match;
    _pendingRestorePath = null;
    final positionMs = _pendingRestorePositionMs;
    _pendingRestorePositionMs = 0;
    final durationMs = track.durationMs;
    final clampedMs = positionMs < 0
        ? 0
        : (durationMs > 0 && positionMs > durationMs ? durationMs : positionMs);
    setState(() {
      _currentTrack = track;
      _currentPath = track.path;
      _selectedTrackPath = track.path;
      _duration = track.durationMs > 0
          ? Duration(milliseconds: track.durationMs)
          : null;
      _position = Duration(milliseconds: clampedMs);
      _queue = List<MusicTrack>.of(_filteredTracks);
      _playing = false;
    });
    _positionMsListenable.value = clampedMs.toDouble();
    _dragMsListenable.value = null;
    _activeLineListenable.value = -1;
    unawaited(_loadLyricsFor(track));
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) {
        return;
      }
      _scrollToTrackPath(track.path);
    });
  }

  /// v1「扫描」：起后台线程，界面 500ms 轮询进度。
  void _startScan() {
    final reply = startMediaScan(_selectedRoot);
    if (!reply.ok) {
      setState(() => _rootError = reply.error);
      return;
    }
    setState(() {
      _rootError = null;
      _notice = null;
      _scan = reply.status ?? MediaScanStatus.idle;
    });
    _scanPoll?.cancel();
    _scanPoll = Timer.periodic(
      const Duration(milliseconds: 500),
      (_) => _pollScan(),
    );
  }

  void _pollScan() {
    final status = mediaScanStatus();
    if (!mounted) {
      return;
    }
    setState(() => _scan = status);
    if (status.running) {
      return;
    }
    _scanPoll?.cancel();
    _scanPoll = null;
    if (status.error.isNotEmpty) {
      setState(() => _rootError = status.error);
    } else {
      setState(
        () => _notice =
            '扫描完成：新增 ${status.added} · 更新 ${status.updated} · '
            '移除 ${status.removed} · 未变 ${status.unchanged}',
      );
    }
    unawaited(_loadLibrary());
  }

  /// v1 `#music-local-add`：选一个音乐目录 → 写 `roots` 表。
  ///
  /// 2026-11-19：目录选择改成应用内 Flutter 目录浏览器（盘符 / 逐级 / 可手输 UNC），
  /// 添加成功后**自动扫描** —— 此前只写 roots，用户看到空列表找不到「扫描」入口
  /// （空状态那颗按钮还错接成了「重读库」），表现就是「本地音乐识别不出来」。
  Future<void> _addRoot() async {
    final dir = await pickFolderDialog(
      context,
      title: '选择音乐目录',
      initialPath: _roots.isNotEmpty ? _roots.last : '',
    );
    if (dir == null || dir.trim().isEmpty || !mounted) {
      return;
    }
    final reply = addMediaRoot(dir);
    if (!reply.ok) {
      setState(() => _rootError = reply.error);
      return;
    }
    setState(() {
      _rootError = null;
      _managingRoots = false;
      // 新目录 = 扫全库，别让左栏残留的目录选择把范围缩成一处。
      _selectedRoot = '';
      _activeQueueId = null;
      _notice = '目录已添加，正在扫描…';
    });
    await _loadLibrary();
    if (mounted) {
      _startScan();
    }
  }

  /// v1 编辑态的「移出列表」：删 `roots` 表里那一行（**连同它的曲目**）。
  Future<void> _removeRoot(String path) async {
    final reply = removeMediaRoot(path);
    if (!reply.ok) {
      setState(() => _rootError = reply.error);
      return;
    }
    setState(() => _rootError = null);
    await _loadLibrary();
  }

  /// v1 `openMediaPlaylist`：打开一份 `.m3u/.m3u8/.pls`，主区直接显示它的曲目。
  ///
  /// **它不动媒体库**：只读那个文件（可能指向没添加过的目录），不入库；
  /// 也不写进左栏 —— 播放列表不是一根目录，进了 `roots` 会把「扫描」的语义搅乱。
  Future<void> _openPlaylist() async {
    final path = await pickFileDialog(
      context,
      title: '选择播放列表',
      initialPath: _playlistPath ?? (_roots.isNotEmpty ? _roots.last : ''),
      filters: const [playlistFileFilter],
    );
    if (path == null || path.isEmpty || !mounted) {
      return;
    }
    final reply = readMediaPlaylist(path);
    if (!mounted) {
      return;
    }
    if (!reply.ok) {
      setState(() {
        _rootError = reply.error == 'ERR_NOT_PLAYLIST'
            ? '这不是一份播放列表（只认 .m3u / .m3u8 / .pls）'
            : reply.error;
        _playlistName = null;
        _playlistPath = null;
      });
      return;
    }
    setState(() {
      _rootError = null;
      _playlistPath = path;
      _playlistName = reply.name;
      _tracks = reply.items ?? const [];
      _totalTracks = reply.total;
      // 左栏的选中态要退回去：主区现在显示的不是它了。
      _selectedRoot = '';
      _activeQueueId = null;
      _queuePickMode = false;
      _pickedPaths.clear();
    });
  }

  /// 从磁盘删除一首（v1 `media_delete_file`：文件 + 索引 + 封面缓存一起删）。
  Future<void> _deleteTrack(MusicTrack track) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('从磁盘删除', style: TextStyle(fontSize: 14)),
        content: Text(
          '会把文件删除，同时清掉曲库索引与封面缓存：\n${track.path}',
          style: const TextStyle(fontSize: 12),
        ),
        actions: [
          LunacButton(
            label: '取消',
            tone: LunacButtonTone.secondary,
            onPressed: () => Navigator.of(context).pop(false),
          ),
          const SizedBox(width: 6),
          LunacButton(
            label: '删除',
            tone: LunacButtonTone.danger,
            onPressed: () => Navigator.of(context).pop(true),
          ),
        ],
      ),
    );
    if (ok != true) {
      return;
    }
    final reply = deleteMediaFile(track.path);
    if (!mounted) {
      return;
    }
    setState(() {
      _rootError = reply.ok ? null : reply.error;
      _notice = reply.ok ? '已删除「${track.title}」' : null;
    });
    if (reply.ok) {
      if (_currentPath == track.path) {
        unawaited(_stopPlayback());
        setState(() {
          _currentTrack = null;
          _currentPath = null;
        });
        _openedPath = null;
        _position = Duration.zero;
        _positionMsListenable.value = 0;
        // 歌没了 ⇒ 存盘里的 `currentPath` 也必须跟着清掉，否则下次重开会去找一首
        // 已经不存在的文件（CMD-058：清 `_currentPath` 是明确的落盘节点）。
        _savePlaybackState();
      }
      await _loadLibrary();
    }
  }

  // ── 自定义队列 ─────────────────────────────────────────────────

  /// 当前选中的队列（null = 看媒体库）。
  MusicQueue? get _activeQueue {
    final queues = _queues;
    final id = _activeQueueId;
    if (queues == null || id == null) {
      return null;
    }
    for (final queue in queues) {
      if (queue.id == id) {
        return queue;
      }
    }
    return null;
  }

  /// 左栏点队列：与点目录互斥（v1 `activeQueueId` / `mediaRootSel` 两套状态互斥）。
  void _selectQueue(MusicQueue queue) {
    setState(() {
      _activeQueueId = queue.id;
      _selectedRoot = '';
      _playlistName = null;
      _playlistPath = null;
      _queueArmedId = null;
      _queuePickMode = false;
      _pickedPaths.clear();
    });
    _savePlaybackState();
  }

  /// v1 `#music-queue-dlg`：居中「添加队列」小窗（名字 + 添加文件 + 已选清单 + 确定/取消）。
  ///
  /// [seed] = 编辑态里勾中的曲目（v1 `openQueueDialog(root, seedFiles)` 的同一条路）。
  void _openQueueDialog({List<String> seed = const []}) {
    final seen = <String>{};
    final draft = <String>[];
    for (final path in seed) {
      if (path.isEmpty || !seen.add(path.toLowerCase())) {
        continue;
      }
      draft.add(path);
    }
    setState(() {
      _queueDialogOpen = true;
      _queueDialogError = null;
      _queueDraftFiles
        ..clear()
        ..addAll(draft);
      _queueName.clear();
      _queueNotice = null;
    });
  }

  /// 勾选 / 取消勾选一首（按路径小写比较；存的是原始路径，落盘不走样）。
  ///
  /// [index] 是这一行在**当前可见列表**里的下标：按住 Shift 时按范围勾选
  /// （用户 2026-11-22：创建自定义队列要支持 Shift+左键连选）。
  void _togglePick(MusicTrack track, {int? index}) {
    final key = track.path.toLowerCase();
    final tracks = _filteredTracks;
    final shift = HardwareKeyboard.instance.isShiftPressed;
    setState(() {
      if (shift && index != null && _pickAnchor >= 0 && _pickAnchor < tracks.length) {
        final lo = math.min(_pickAnchor, index);
        final hi = math.max(_pickAnchor, index);
        for (var i = lo; i <= hi; i++) {
          _pickedPaths.add(tracks[i].path);
        }
        return;
      }
      if (_pickedPaths.any((path) => path.toLowerCase() == key)) {
        _pickedPaths.removeWhere((path) => path.toLowerCase() == key);
      } else {
        _pickedPaths.add(track.path);
      }
      if (index != null) {
        _pickAnchor = index;
      }
    });
  }

  /// Ctrl+A：勾选当前列表里的全部曲目（再按一次取消全选）。
  void _togglePickAll() {
    final tracks = _filteredTracks;
    setState(() {
      final all = tracks.isNotEmpty &&
          tracks.every((track) => _isPicked(track.path));
      _pickedPaths.clear();
      if (!all) {
        _pickedPaths.addAll(tracks.map((track) => track.path));
      }
      _pickAnchor = all || tracks.isEmpty ? -1 : 0;
    });
  }

  bool _isPicked(String path) {
    final key = path.toLowerCase();
    return _pickedPaths.any((item) => item.toLowerCase() == key);
  }

  /// v1 本地页工具栏那枚列表按钮：进入 / 退出「自定义队列」勾选态。
  void _toggleQueuePickMode() {
    setState(() {
      _queuePickMode = !_queuePickMode;
      _pickAnchor = -1;
      if (!_queuePickMode) {
        _pickedPaths.clear();
      }
    });
  }

  void _closeQueueDialog() {
    setState(() {
      _queueDialogOpen = false;
      _queueDialogError = null;
    });
  }

  /// 小窗里「添加文件…」：多选音频；已选过的按路径小写去重（v1 同口径）。
  Future<void> _pickQueueFiles() async {
    final picked = await pickFilesDialog(
      context,
      title: '添加音乐文件',
      initialPath: _roots.isNotEmpty ? _roots.last : '',
      filters: const [audioFileFilter],
    );
    if (!mounted || picked == null || picked.isEmpty) {
      return;
    }
    final seen = {for (final path in _queueDraftFiles) path.toLowerCase()};
    setState(() {
      for (final path in picked) {
        if (seen.add(path.toLowerCase())) {
          _queueDraftFiles.add(path);
        }
      }
      _queueDialogError = null;
    });
  }

  /// 小窗「确定」：至少一个文件才放行（v1 `music.local_queue_need_files`）。
  Future<void> _submitQueueDialog() async {
    if (_queueDraftFiles.isEmpty) {
      setState(() => _queueDialogError = '请先添加至少一个文件');
      return;
    }
    final name = _queueName.text.trim();
    final label = name.isEmpty ? '未命名队列' : name;
    final ok = await _appendQueue(name: label, paths: [..._queueDraftFiles]);
    if (!mounted) {
      return;
    }
    if (!ok) {
      setState(() => _queueDialogError = '保存队列失败');
      return;
    }
    setState(() {
      _queueDialogOpen = false;
      _queueDialogError = null;
      _queueNotice = '已创建队列「$label」';
      // v1：创建完就退出勾选态。
      _queuePickMode = false;
      _pickedPaths.clear();
    });
  }

  /// 导入 `.m3u/.m3u8/.pls` 为一条新队列（v1 左栏的播放列表导入）。
  Future<void> _importQueuePlaylist() async {
    final path = await pickFileDialog(
      context,
      title: '导入播放列表',
      initialPath: _roots.isNotEmpty ? _roots.last : '',
      filters: const [playlistFileFilter],
    );
    if (path == null || path.isEmpty || !mounted) {
      return;
    }
    final imported = importMusicPlaylistFrom(path);
    if (!mounted) {
      return;
    }
    if (imported == null) {
      setState(() => _queueError = '不可用（rust 桥接未加载）');
      return;
    }
    if (imported.canceled) {
      return;
    }
    if (!imported.ok) {
      setState(() {
        _queueError = imported.error.isEmpty ? '导入播放列表失败' : imported.error;
      });
      return;
    }
    await _appendQueue(name: imported.name, paths: imported.paths);
  }

  /// 落盘一条新队列；返回是否成功（失败时 `_queueError` 已写好人话）。
  Future<bool> _appendQueue({
    required String name,
    required List<String> paths,
  }) async {
    final queues = _queues;
    if (queues == null) {
      setState(() => _queueError = '不可用（rust 桥接未加载）');
      return false;
    }
    final id = 'queue-${DateTime.now().millisecondsSinceEpoch}';
    final label = name.trim().isEmpty ? '未命名队列' : name.trim();
    final error = _saveQueues([
      ...queues,
      MusicQueue(id: id, name: label, paths: paths),
    ]);
    if (!mounted) {
      return false;
    }
    if (error != null) {
      setState(() => _queueError = error);
      return false;
    }
    setState(() {
      _queueError = null;
      _activeQueueId = id;
      _selectedRoot = '';
    });
    _loadQueues();
    return true;
  }

  /// 删除一条队列：两段式确认（与 v1 的编辑态口径一致，不弹原生确认框）。
  void _removeQueue(MusicQueue queue) {
    final queues = _queues;
    if (queues == null) {
      return;
    }
    if (_queueArmedId != queue.id) {
      _queueArmTimer?.cancel();
      setState(() => _queueArmedId = queue.id);
      _queueArmTimer = Timer(const Duration(seconds: 3), () {
        if (mounted) {
          setState(() => _queueArmedId = null);
        }
      });
      return;
    }
    _queueArmTimer?.cancel();
    final error = _saveQueues([
      for (final item in queues)
        if (item.id != queue.id) item,
    ]);
    if (!mounted) {
      return;
    }
    if (error != null) {
      setState(() {
        _queueError = error;
        _queueArmedId = null;
      });
      return;
    }
    setState(() {
      _queueError = null;
      _queueArmedId = null;
      if (_activeQueueId == queue.id) {
        _activeQueueId = null;
      }
    });
    _loadQueues();
  }

  MusicAudioEngine _ensureEngine() {
    final existing = _engine;
    if (existing != null) {
      return existing;
    }
    final engine = (widget.createEngine ?? () => RustMusicEngine())();
    _engine = engine;
    _subscriptions.add(
      engine.positionStream.listen((position) => _onPosition(position)),
    );
    _subscriptions.add(
      engine.playingStream.listen((playing) {
        if (mounted) {
          setState(() => _playing = playing);
        }
      }),
    );
    _subscriptions.add(
      engine.durationStream.listen((duration) {
        if (mounted && duration != null && duration > Duration.zero) {
          setState(() => _duration = duration);
        }
      }),
    );
    _subscriptions.add(engine.completedStream.listen((_) => _onCompleted()));
    return engine;
  }

  void _onPosition(Duration position) {
    if (!mounted) {
      return;
    }
    final index = _lyricIndexAt(position.inMilliseconds);
    final lineChanged = index != _activeLine;
    // 高频路径：只推通知器，不动 `setState`（进度条 / 歌词区自己重建）。
    _position = position;
    _positionMsListenable.value = position.inMilliseconds.toDouble();
    if (lineChanged) {
      _activeLine = index;
      _activeLineListenable.value = index;
    }
    if (lineChanged) {
      _scrollToActiveLine();
    }
  }

  // ── 播放 ───────────────────────────────────────────────────────

  void _playFromList(MusicTrack track) {
    // 队列 = 点播那一刻屏幕上的曲目（v1 `localQueue` 同口径）。
    _queue = List<MusicTrack>.of(_filteredTracks);
    _shuffleHistory.clear();
    unawaited(_playTrack(track));
  }

  Future<void> _playTrack(MusicTrack track) async {
    final engine = _ensureEngine();
    final seq = ++_openSeq;
    setState(() {
      _currentTrack = track;
      _currentPath = track.path;
      // CMD-056：选中高亮要跟着歌走（手动上一首 / 下一首、自动续播、队列点击、
      // 曲目表双击都是这一个入口），否则高亮永远停在用户上一次单击的那一行。
      _selectedTrackPath = track.path;
      _position = Duration.zero;
      _duration = track.durationMs > 0
          ? Duration(milliseconds: track.durationMs)
          : null;
      _notice = null;
      _playError = null;
      _lyrics = null;
      _lyricsLoading = true;
      _activeLine = -1;
    });
    _positionMsListenable.value = 0;
    _dragMsListenable.value = null;
    _activeLineListenable.value = -1;
    // CMD-058：把「要放哪首 / 放到哪」立刻存下来（窗口被关掉 / 崩掉也丢不了）。
    _savePlaybackState();
    // 曲目表与播放队列都要立刻切到新歌（v1 M2-21 ③：列表跟着当前曲目走）。
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) {
        return;
      }
      _scrollToTrackPath(track.path);
      _scrollQueueToCurrent();
    });
    unawaited(_loadLyricsFor(track));
    try {
      final duration = await engine.open(track.path);
      if (!mounted || seq != _openSeq || _currentPath != track.path) {
        return;
      }
      // open 成功 ⇒ 引擎里现在确实是这一首（[_openedPath] 是「重开面板后按播放」
      // 那条路的分支判据）。
      _openedPath = track.path;
      if (duration != null && duration > Duration.zero) {
        setState(() => _duration = duration);
      }
      await engine.setVolume(_volume);
      if (!mounted || seq != _openSeq || _currentPath != track.path) {
        return;
      }
      await engine.play();
      if (widget.autoPlayFirst) {
        hostLogInfo('[music-smoke] playing ${track.path}');
      }
    } catch (e) {
      if (!mounted || seq != _openSeq || _currentPath != track.path) {
        return;
      }
      setState(() {
        _lyricsLoading = false;
        _playError = _playErrorText(e);
      });
    }
  }

  Future<void> _togglePlay() async {
    final track = _currentTrack;
    if (track == null) {
      return;
    }
    final engine = _ensureEngine();
    try {
      if (_playing) {
        await engine.pause();
        return;
      }
      // CMD-058：重开面板后恢复出来的那首还没进过引擎（`_openedPath` 是 null）。
      // 直接 `play()` 会放上一轮那份会话 / 什么都放不出来 —— 先 open + 定位。
      if (_openedPath != track.path) {
        final seq = ++_openSeq;
        final duration = await engine.open(track.path);
        if (!mounted || seq != _openSeq || _currentPath != track.path) {
          return;
        }
        _openedPath = track.path;
        if (duration != null && duration > Duration.zero) {
          setState(() => _duration = duration);
        }
        await engine.setVolume(_volume);
        if (!mounted || seq != _openSeq || _currentPath != track.path) {
          return;
        }
        if (_position > Duration.zero) {
          await engine.seek(_position);
          if (!mounted || seq != _openSeq || _currentPath != track.path) {
            return;
          }
        }
      }
      // 放完了 / 停在末尾 ⇒ 从头重放这一首（v1 `toggleLocalPause` 同语义）。
      final duration = _duration;
      if (duration != null &&
          duration > Duration.zero &&
          _position >= duration) {
        await engine.seek(Duration.zero);
      }
      await engine.play();
    } catch (e) {
      if (mounted) {
        setState(() => _playError = _playErrorText(e));
      }
    }
  }

  Future<void> _stopPlayback() async {
    // Invalidate an in-flight open: it must not autoplay after Stop returns.
    final seq = ++_openSeq;
    final engine = _engine;
    if (engine == null) {
      return;
    }
    try {
      await engine.pause();
      if (!mounted || seq != _openSeq) {
        return;
      }
      await engine.seek(Duration.zero);
    } catch (e) {
      if (!mounted || seq != _openSeq) {
        return;
      }
      setState(() => _playError = _playErrorText(e));
    }
    if (!mounted || seq != _openSeq) {
      return;
    }
    setState(() {
      _position = Duration.zero;
      _playing = false;
    });
    // 停止 = 会话结束：下次按播放走「先 open 再 play」那条路（CMD-058）。
    _openedPath = null;
    _positionMsListenable.value = 0;
    _dragMsListenable.value = null;
    _savePlaybackState();
  }

  void _onCompleted() {
    unawaited(_advance(step: 1, auto: true));
  }

  /// 曲目行的固定行高（`ListView.builder` 的 `itemExtent`，居中换算要用）。
  static const double _trackRowExtent = 44.0;

  /// 把曲目表滚到 [path] 那一行（CMD-056，移植 v1 M2-21 ③ 的 `localScrollToPath`）。
  ///
  /// 目标行不在当前列表里（被筛选掉了 / 列表还没建）时记进 [_pendingScrollPath]，
  /// 等下一次 post-frame 再试 —— 直接 return 会让「切歌 + 同时清空筛选」
  /// 这类组合永远滚不过去。
  void _scrollToTrackPath(String path, {bool animate = true}) {
    final index = _filteredTracks.indexWhere((track) => track.path == path);
    if (index < 0 || !_trackScroll.hasClients) {
      _pendingScrollPath = path;
      return;
    }
    final position = _trackScroll.position;
    final target = (index * _trackRowExtent -
            (position.viewportDimension - _trackRowExtent) / 2)
        .clamp(0.0, position.maxScrollExtent);
    _pendingScrollPath = null;
    if (animate) {
      unawaited(
        _trackScroll.animateTo(
          target,
          duration: const Duration(milliseconds: 220),
          curve: Curves.easeOutCubic,
        ),
      );
    } else {
      _trackScroll.jumpTo(target);
    }
  }

  /// 消费挂起的滚动词（列表重建后就绪的那一帧调用）。
  void _consumePendingScroll() {
    final path = _pendingScrollPath;
    if (path == null || !_trackScroll.hasClients) {
      return;
    }
    _scrollToTrackPath(path);
  }

  /// 播放队列浮层滚到正在播放的那一行（CMD-056）。
  ///
  /// 浮层是 `SingleChildScrollView` + 每行约 30 逻辑像素高；没有客户端
  /// （浮层没开）时静默返回，下一次打开时 [_buildPlayQueuePopup] 会自己再叫一次。
  void _scrollQueueToCurrent() {
    final path = _currentPath;
    if (path == null || !_queueScroll.hasClients) {
      return;
    }
    final index = _queue.indexWhere((track) => track.path == path);
    if (index < 0) {
      return;
    }
    final position = _queueScroll.position;
    final target = (index * _queueRowExtent -
            (position.viewportDimension - _queueRowExtent) / 2)
        .clamp(0.0, position.maxScrollExtent);
    position.jumpTo(target);
  }

  /// 播放队列浮层里一行的估算高度（序号 12px 图标 + 上下各 5px 内边距）。
  static const double _queueRowExtent = 30.0;

  /// 上一首 / 下一首 / 自动续播（v1 `advanceLocal` 的规则逐条照搬）。
  Future<void> _advance({required int step, required bool auto}) async {
    final queue = _queue.isNotEmpty ? _queue : _tracks;
    if (queue.isEmpty) {
      return;
    }
    var index = _currentPath == null
        ? -1
        : queue.indexWhere((track) => track.path == _currentPath);
    if (index < 0) {
      if (!auto) {
        await _playTrack(queue.first);
      }
      return;
    }
    final n = queue.length;
    int next;
    if (auto && _mode == _PlayMode.repeatOne) {
      next = index;
    } else if (_mode == _PlayMode.shuffle && n > 1) {
      if (step < 0 && _shuffleHistory.isNotEmpty) {
        next = _shuffleHistory.removeLast();
      } else {
        final random = math.Random();
        do {
          next = random.nextInt(n);
        } while (next == index);
        _shuffleHistory.add(index);
      }
    } else {
      next = index + step;
    }
    if (_mode == _PlayMode.repeatAll || _mode == _PlayMode.shuffle) {
      next = ((next % n) + n) % n;
    } else if (next < 0 || next >= n) {
      if (!auto) {
        setState(() => _notice = '已经是这一批的最后一首了');
      } else {
        await _engine?.pause();
      }
      return;
    }
    await _playTrack(queue[next]);
  }

  Future<void> _seekTo(int milliseconds) async {
    final engine = _engine;
    if (engine == null || _currentTrack == null) {
      return;
    }
    final position = Duration(milliseconds: math.max(0, milliseconds));
    try {
      await engine.seek(position);
    } catch (e) {
      if (mounted) {
        setState(() => _playError = _playErrorText(e));
      }
      return;
    }
    if (!mounted) {
      return;
    }
    _onPosition(position);
  }

  Future<void> _loadLyricsFor(MusicTrack track) async {
    final local = await loadMusicLyrics(track.path);
    if (!mounted || _currentPath != track.path) {
      return;
    }
    // 本地没有同名 .lrc（且不是读盘失败）⇒ 走在线三级取词（LRCLIB → 搜索 → 网易云）。
    if (local.isEmpty && local.error == null && track.title.trim().isNotEmpty) {
      setState(() {
        _lyrics = null;
        _lyricsLoading = true;
      });
      final online = await loadOnlineMusicLyrics(
        title: track.title,
        artist: track.artist,
        album: track.album,
        duration: track.durationMs / 1000.0,
      );
      if (!mounted || _currentPath != track.path) {
        return;
      }
      setState(() {
        _lyricsLoading = false;
        _lyrics = online;
        _activeLine = _lyricIndexAt(_position.inMilliseconds);
      });
      _activeLineListenable.value = _activeLine;
      return;
    }
    setState(() {
      _lyricsLoading = false;
      _lyrics = local;
      _activeLine = _lyricIndexAt(_position.inMilliseconds);
    });
    _activeLineListenable.value = _activeLine;
  }

  /// 手动重试在线取词（本地没有 .lrc 时的兜底入口）。
  Future<void> _retryOnlineLyrics() async {
    final track = _currentTrack;
    if (track == null || _lyricsLoading) {
      return;
    }
    setState(() {
      _lyrics = null;
      _lyricsLoading = true;
    });
    final online = await loadOnlineMusicLyrics(
      title: track.title,
      artist: track.artist,
      album: track.album,
      duration: track.durationMs / 1000.0,
    );
    if (!mounted || _currentPath != track.path) {
      return;
    }
    setState(() {
      _lyricsLoading = false;
      _lyrics = online;
      _activeLine = _lyricIndexAt(_position.inMilliseconds);
    });
    _activeLineListenable.value = _activeLine;
  }

  /// 打开 Spotify 在线库弹层（连接 / 播放控制 / 歌单 / 搜索 / 设备）。
  Future<void> _openSpotifySheet() async {
    await showDialog<void>(
      context: context,
      barrierColor: LunacColors.scrim,
      builder: (context) => const _SpotifySheet(),
    );
  }

  int _lyricIndexAt(int milliseconds) {
    final lines = _lyrics?.lines ?? const <MusicLyricLine>[];
    var index = -1;
    for (var i = 0; i < lines.length; i++) {
      if (lines[i].timeMs <= milliseconds) {
        index = i;
      } else {
        break;
      }
    }
    return index;
  }

  void _scrollToActiveLine() {
    if (_followSuspended || _activeLine < 0) {
      return;
    }
    if (!_lyricsScroll.hasClients) {
      return;
    }
    final target = (_activeLine * _lyricLineExtent - _lyricLineExtent * 2)
        .clamp(0.0, _lyricsScroll.position.maxScrollExtent);
    _lyricsScroll.animateTo(
      target,
      duration: const Duration(milliseconds: 320),
      curve: Curves.easeOutCubic,
    );
  }

  /// 用户手动翻歌词时暂停跟随，3 秒后回到当前行（v1 `suspendFollow`）。
  bool _onLyricsScroll(ScrollNotification notification) {
    if (notification is UserScrollNotification &&
        notification.direction != ScrollDirection.idle) {
      _followSuspended = true;
      _followTimer?.cancel();
      _followTimer = Timer(const Duration(seconds: 3), () {
        if (!mounted) {
          return;
        }
        _followSuspended = false;
        _activeLine = _lyricIndexAt(_position.inMilliseconds);
        _activeLineListenable.value = _activeLine;
        _scrollToActiveLine();
      });
    }
    return false;
  }

  void _cycleMode() {
    const order = [
      _PlayMode.off,
      _PlayMode.shuffle,
      _PlayMode.repeatAll,
      _PlayMode.repeatOne,
    ];
    final next = order[(order.indexOf(_mode) + 1) % order.length];
    setState(() => _mode = next);
    _savePlaybackState();
  }

  /// 音量拖动（CMD-058）：连续拖动按 200ms 节流落盘，松手那一刻立刻再存一次。
  void _setVolume(double value) {
    final clamped = value.clamp(0.0, 1.0);
    setState(() => _volume = clamped);
    unawaited(_engine?.setVolume(clamped) ?? Future<void>.value());
    _volumeSaveTimer?.cancel();
    _volumeSaveTimer = Timer(
      const Duration(milliseconds: 200),
      _savePlaybackState,
    );
  }

  void _commitVolume(double value) {
    _setVolume(value);
    _volumeSaveTimer?.cancel();
    _savePlaybackState();
  }

  String get _modeTitle => switch (_mode) {
    _PlayMode.off => '随机播放：关',
    _PlayMode.shuffle => '随机播放：开',
    _PlayMode.repeatAll => '循环列表',
    _PlayMode.repeatOne => '单曲循环',
  };

  IconData get _modeIcon => switch (_mode) {
    _PlayMode.off => Icons.shuffle,
    _PlayMode.shuffle => Icons.shuffle,
    _PlayMode.repeatAll => Icons.repeat,
    _PlayMode.repeatOne => Icons.repeat_one,
  };

  // ── 界面 ───────────────────────────────────────────────────────

  List<MusicTrack> get _filteredTracks {
    final needle = _filter.text.trim().toLowerCase();
    final root = _selectedRoot.toLowerCase();
    final queuePaths = _activeQueue == null
        ? null
        : {for (final path in _activeQueue!.paths) path.toLowerCase()};
    return _tracks.where((track) {
      // 左栏选了某条自定义队列 ⇒ 只看它里面的曲目（v1 `activeQueueId`）。
      if (queuePaths != null) {
        if (!queuePaths.contains(track.path.toLowerCase())) {
          return false;
        }
      } else if (root.isNotEmpty &&
          !track.path.toLowerCase().startsWith(root)) {
        // 左栏选了某个目录 ⇒ 只看它下面的曲目（v1 `mediaRootSel`）。
        return false;
      }
      if (needle.isEmpty) {
        return true;
      }
      // 拼音 + 英文模糊（用户 2026-11-22）：歌名 / 歌手 / 专辑任一命中即可。
      // 合成一次调用（避免每首歌 3 次跨 FFI）：换行是分词边界，拼音按连续汉字段匹配。
      return textMatches('${track.title}\n${track.artist}\n${track.album}', needle);
    }).toList();
  }

  /// 某个目录下的曲目数（左栏行尾的「N 首」）。
  ///
  /// 优先用库里的计数（`roots.tracks`）—— 面板只加载前 2000 首，
  /// 按已加载的曲目数前缀统计会在超大曲库上少报。
  int _rootCount(String root) {
    for (final entry in _mediaRoots) {
      if (entry.path == root) {
        return entry.tracks;
      }
    }
    final prefix = root.toLowerCase();
    return _tracks
        .where((track) => track.path.toLowerCase().startsWith(prefix))
        .length;
  }

  /// 目录名（v1 左栏显示 `r.name || r.path`；v2 只取最后一段）。
  String _rootName(String root) {
    final trimmed = root.replaceAll(RegExp(r'[\\/]+$'), '');
    final cut = trimmed.lastIndexOf(RegExp(r'[\\/]'));
    return cut >= 0 ? trimmed.substring(cut + 1) : trimmed;
  }

  /// 这个目录现在还在不在（库里标了 `missing`）。
  bool _rootMissing(String root) {
    for (final entry in _mediaRoots) {
      if (entry.path == root) {
        return entry.missing;
      }
    }
    return false;
  }

  @override
  Widget build(BuildContext context) {
    return Focus(
      focusNode: _panelFocus,
      autofocus: true,
      onKeyEvent: _onKey,
      child: Stack(
        fit: StackFit.expand,
        children: [
          Container(
            decoration: BoxDecoration(
              color: LunacColors.surface,
              border: Border.all(color: LunacColors.border),
              borderRadius: const BorderRadius.vertical(
                bottom: Radius.circular(12),
              ),
            ),
            foregroundDecoration: BoxDecoration(
              border: Border(top: BorderSide(color: LunacColors.divider)),
            ),
            clipBehavior: Clip.antiAlias,
            child: _miniPlayer && _currentTrack != null
                ? _buildMiniWindow()
                : _tuningOpen
                ? TuningPage(
                    onClose: () {
                      setState(() => _tuningOpen = false);
                      _savePlaybackState();
                    },
                  )
                : Column(
                    children: [
                      _buildHeader(),
                      Expanded(
                        // 播放队列浮层挂在「播放条正上方」这一块 Stack 里：
                        // `bottom: 0` 就是播放条的顶边，0 / 1 / 2 / 20 首都不会飘。
                        child: Stack(
                          children: [
                            Row(
                              crossAxisAlignment: CrossAxisAlignment.stretch,
                              children: [
                                SizedBox(width: 236, child: _buildSidebar()),
                                Container(width: 1, color: LunacColors.border),
                                // v1 本地页 = 左栏 + 曲目表 + 底部播放条；
                                // 点播放条进入播放界面。
                                Expanded(
                                  child: _playerView
                                      ? _buildPlayerView()
                                      : _buildListMain(),
                                ),
                              ],
                            ),
                            if (_playQueueOpen) _buildPlayQueuePopup(),
                          ],
                        ),
                      ),
                      if (!_playerView && _currentTrack != null) _buildNowBar(),
                    ],
                  ),
          ),
          if (_queueDialogOpen) _buildQueueDialog(),
        ],
      ),
    );
  }

  /// v1 `.music-dlg-mask` + `.music-dlg`：页面正中的「添加队列」小窗。
  Widget _buildQueueDialog() {
    return Positioned.fill(
      child: Container(
        color: LunacColors.scrim,
        alignment: Alignment.center,
        child: Container(
          width: 380,
          padding: const EdgeInsets.fromLTRB(16, 14, 16, 10),
          decoration: BoxDecoration(
            color: LunacColors.surface,
            border: Border.all(color: LunacColors.border),
            borderRadius: BorderRadius.circular(10),
          ),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text(
                '添加队列',
                style: TextStyle(
                  color: LunacColors.text,
                  fontSize: 13.5,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(height: 10),
              Text(
                '队列名称',
                style: TextStyle(color: LunacColors.textDim, fontSize: 11),
              ),
              const SizedBox(height: 4),
              SizedBox(
                height: 30,
                child: TextField(
                  controller: _queueName,
                  style: TextStyle(color: LunacColors.text, fontSize: 12),
                  cursorColor: LunacColors.accent,
                  decoration: lunacInputDecoration(
                    hintText: '给这个队列起个名字',
                    contentPadding: const EdgeInsets.symmetric(
                      horizontal: 8,
                      vertical: 7,
                    ),
                  ),
                ),
              ),
              const SizedBox(height: 10),
              Row(
                children: [
                  LunacButton(
                    label: '添加文件…',
                    icon: Icons.add,
                    tone: LunacButtonTone.ghost,
                    compact: true,
                    onPressed: _pickQueueFiles,
                  ),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Text(
                      '可跨不同文件夹多选，重复的自动去重',
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 10,
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 6),
              Container(
                height: 140,
                decoration: BoxDecoration(
                  color: LunacColors.background,
                  border: Border.all(color: LunacColors.border),
                  borderRadius: BorderRadius.circular(6),
                ),
                child: _buildQueueDraftList(),
              ),
              const SizedBox(height: 6),
              if (_queueDialogError != null)
                Align(
                  alignment: Alignment.centerRight,
                  child: Text(
                    _queueDialogError!,
                    style: TextStyle(color: LunacColors.danger, fontSize: 10.5),
                  ),
                ),
              const SizedBox(height: 4),
              Row(
                mainAxisAlignment: MainAxisAlignment.end,
                children: [
                  LunacButton(
                    label: '取消',
                    tone: LunacButtonTone.secondary,
                    onPressed: _closeQueueDialog,
                  ),
                  const SizedBox(width: 6),
                  LunacButton(
                    label: '确定',
                    tone: LunacButtonTone.primary,
                    onPressed: () => unawaited(_submitQueueDialog()),
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }

  /// 小窗里的「已选文件」清单（逐条可移除）。
  Widget _buildQueueDraftList() {
    if (_queueDraftFiles.isEmpty) {
      return Center(
        child: Text(
          '还没有选择文件',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
        ),
      );
    }
    return ListView.builder(
      padding: const EdgeInsets.symmetric(vertical: 4),
      itemCount: _queueDraftFiles.length + 1,
      itemBuilder: (context, index) {
        if (index == 0) {
          // v1 `music.local_queue_files_n`：清单顶部那一行「已选 N 个文件」。
          return Padding(
            padding: const EdgeInsets.fromLTRB(10, 2, 8, 4),
            child: Text(
              '已选 ${_queueDraftFiles.length} 个文件',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            ),
          );
        }
        final path = _queueDraftFiles[index - 1];
        return Padding(
          padding: const EdgeInsets.fromLTRB(10, 1, 2, 1),
          child: Row(
            children: [
              Icon(Icons.music_note, size: 13, color: LunacColors.textMuted),
              const SizedBox(width: 6),
              Expanded(
                child: Tooltip(
                  message: path,
                  child: Text(
                    _pathName(path),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.textDim,
                      fontSize: 11.5,
                    ),
                  ),
                ),
              ),
              IconButton(
                tooltip: '移除',
                icon: const Icon(Icons.close, size: 12),
                color: LunacColors.textMuted,
                visualDensity: VisualDensity.compact,
                constraints: const BoxConstraints.tightFor(
                  width: 22,
                  height: 22,
                ),
                padding: EdgeInsets.zero,
                onPressed: () =>
                    setState(() => _queueDraftFiles.removeAt(index)),
              ),
            ],
          ),
        );
      },
    );
  }

  /// 路径最后一段（小窗清单只显示文件名，完整路径放 tooltip）。
  String _pathName(String path) {
    final cut = path.lastIndexOf(RegExp(r'[\\/]'));
    return cut >= 0 ? path.substring(cut + 1) : path;
  }

  Widget _buildHeader() {
    return Padding(
      key: const ValueKey('music-header'),
      padding: const EdgeInsets.fromLTRB(10, 8, 12, 6),
      child: Row(
        children: [
          // 内嵌模式才画「返回」；独立窗的三个窗口键放**右上角**（用户 2026-11-20 口径）。
          if (widget.windowControls == null) ...[
            IconButton(
              tooltip: '返回（Esc）',
              icon: const Icon(Icons.arrow_back, size: 18),
              color: LunacColors.textDim,
              visualDensity: VisualDensity.compact,
              onPressed: widget.onClose,
            ),
            const SizedBox(width: 2),
          ],
          Text(
            '音乐',
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 14,
              fontWeight: FontWeight.w600,
            ),
          ),
          const Spacer(),
          // v1 标题栏三段切换的第三段就是调音页（`#music-v-tuning`）。
          LunacButton(
            label: '调音',
            icon: Icons.graphic_eq,
            tone: LunacButtonTone.ghost,
            compact: true,
            onPressed: () {
              setState(() => _tuningOpen = true);
              _savePlaybackState();
            },
          ),
          const SizedBox(width: 4),
          // v1 顶部是 Spotify 搜索框；v2 把在线库收进一个弹层（连接 / 歌单 / 搜索 / 设备）。
          LunacButton(
            label: 'Spotify',
            icon: Icons.cloud_outlined,
            tone: LunacButtonTone.ghost,
            compact: true,
            onPressed: _openSpotifySheet,
          ),
          // 独立窗：置顶 / 最小化 / 关闭 常驻右上角。
          if (widget.windowControls != null) ...[
            const SizedBox(width: 6),
            widget.windowControls!,
          ],
        ],
      ),
    );
  }

  /// 左栏（v1 `renderLocalSide`）：标题 + 「全部曲目」+ 每个曲库目录。
  Widget _buildSidebar() {
    final roots = _roots;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // v1 `.music-local-head`：标题 + 「+ 添加音乐目录」+ 「修改列表」。
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 2, 6, 2),
          child: Row(
            children: [
              Text(
                '本地音乐',
                style: TextStyle(
                  color: LunacColors.text,
                  fontSize: 12,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const Spacer(),
              IconButton(
                tooltip: '添加音乐目录',
                icon: const Icon(Icons.add, size: 15),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                constraints: const BoxConstraints.tightFor(
                  width: 28,
                  height: 26,
                ),
                padding: EdgeInsets.zero,
                onPressed: _addRoot,
              ),
              IconButton(
                tooltip: _managingRoots ? '退出并保存' : '修改列表',
                icon: Icon(
                  _managingRoots ? Icons.check : Icons.edit_outlined,
                  size: 14,
                ),
                color: _managingRoots
                    ? LunacColors.accent
                    : LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                constraints: const BoxConstraints.tightFor(
                  width: 28,
                  height: 26,
                ),
                padding: EdgeInsets.zero,
                onPressed: () =>
                    setState(() => _managingRoots = !_managingRoots),
              ),
            ],
          ),
        ),
        if (_managingRoots) _buildRootEditor(),
        if (_scan.running)
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 0, 12, 4),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                LinearProgressIndicator(
                  value: _scan.total > 0 ? _scan.progress : null,
                  minHeight: 3,
                ),
                const SizedBox(height: 2),
                Text(
                  _scan.total > 0
                      ? '扫描中 ${_scan.scanned}/${_scan.total}'
                      : '正在统计文件…',
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
              ],
            ),
          ),
        if (_rootError != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 0, 12, 4),
            child: Text(
              _rootError!,
              style: TextStyle(color: LunacColors.danger, fontSize: 10),
            ),
          ),
        Expanded(
          child: ListView(
            padding: const EdgeInsets.fromLTRB(6, 2, 6, 8),
            children: [
              _buildSideRow(
                selected: _selectedRoot.isEmpty && _activeQueueId == null,
                icon: Icons.library_music_outlined,
                name: '全部曲目',
                count: _totalTracks > 0 ? _totalTracks : _tracks.length,
                onTap: () {
                  setState(() {
                    _selectedRoot = '';
                    _activeQueueId = null;
                    _playlistName = null;
                    _playlistPath = null;
                    _queuePickMode = false;
                    _pickedPaths.clear();
                  });
                  _savePlaybackState();
                },
              ),
              if (!_loading && !_unavailable && roots.isEmpty)
                Padding(
                  padding: EdgeInsets.fromLTRB(10, 8, 10, 0),
                  child: Text(
                    '还没有添加目录',
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10.5,
                    ),
                  ),
                ),
              for (final root in roots)
                _buildSideRow(
                  selected: _activeQueueId == null && _selectedRoot == root,
                  icon: Icons.folder_outlined,
                  // 被删 / 拔盘的根要能看出来（v1 `MediaRootDto.missing`）。
                  name:
                      '${_rootName(root)}${_rootMissing(root) ? '（目录不存在）' : ''}',
                  detail: root,
                  count: _rootCount(root),
                  onTap: () {
                    setState(() {
                      _selectedRoot = root;
                      _activeQueueId = null;
                      _playlistName = null;
                      _playlistPath = null;
                      _queuePickMode = false;
                      _pickedPaths.clear();
                    });
                    _savePlaybackState();
                  },
                ),
              if (_queues != null) _buildQueueSection(),
            ],
          ),
        ),
      ],
    );
  }

  /// 左栏「自定义队列」段（v1 `renderLocalQueues`：标题 + 若干行，空表不画提示）。
  Widget _buildQueueSection() {
    final queues = _queues ?? const <MusicQueue>[];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(10, 10, 4, 2),
          child: Row(
            children: [
              Text(
                '自定义队列',
                style: TextStyle(
                  color: LunacColors.textDim,
                  fontSize: 11,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const Spacer(),
              IconButton(
                tooltip: '导入播放列表（.m3u / .m3u8 / .pls）',
                icon: const Icon(Icons.playlist_add, size: 15),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                constraints: const BoxConstraints.tightFor(
                  width: 26,
                  height: 24,
                ),
                padding: EdgeInsets.zero,
                onPressed: _importQueuePlaylist,
              ),
              IconButton(
                tooltip: '添加队列（名字 + 选文件）',
                icon: const Icon(Icons.add, size: 15),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                constraints: const BoxConstraints.tightFor(
                  width: 26,
                  height: 24,
                ),
                padding: EdgeInsets.zero,
                onPressed: _openQueueDialog,
              ),
            ],
          ),
        ),
        if (_queueError != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(10, 0, 8, 4),
            child: Text(
              _queueError!,
              style: TextStyle(color: LunacColors.danger, fontSize: 10),
            ),
          ),
        if (_queueNotice != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(10, 0, 8, 4),
            child: Text(
              _queueNotice!,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
          ),
        for (final queue in queues)
          _buildSideRow(
            selected: _activeQueueId == queue.id,
            icon: Icons.queue_music,
            name: queue.name.isEmpty ? '未命名队列' : queue.name,
            count: queue.paths.length,
            onTap: () => _selectQueue(queue),
            trailing: _managingRoots
                ? IconButton(
                    tooltip: _queueArmedId == queue.id ? '再点一次删除' : '删除队列',
                    icon: Icon(
                      _queueArmedId == queue.id ? Icons.delete : Icons.close,
                      size: 13,
                    ),
                    color: _queueArmedId == queue.id
                        ? LunacColors.danger
                        : LunacColors.textMuted,
                    visualDensity: VisualDensity.compact,
                    constraints: const BoxConstraints.tightFor(
                      width: 22,
                      height: 22,
                    ),
                    padding: EdgeInsets.zero,
                    onPressed: () => _removeQueue(queue),
                  )
                : null,
          ),
      ],
    );
  }

  /// 左栏一行（v1 `.music-pl`：封面位 + 名称 / 说明 + 曲目数）。
  Widget _buildSideRow({
    required bool selected,
    required IconData icon,
    required String name,
    String? detail,
    required int count,
    required VoidCallback onTap,
    Widget? trailing,
  }) {
    return InkWell(
      borderRadius: BorderRadius.circular(6),
      onTap: onTap,
      child: Container(
        margin: const EdgeInsets.only(bottom: 2),
        padding: const EdgeInsets.fromLTRB(8, 5, 8, 5),
        decoration: BoxDecoration(
          color: selected ? LunacColors.surfaceHover : null,
          borderRadius: BorderRadius.circular(6),
        ),
        child: Row(
          children: [
            Container(
              width: 24,
              height: 24,
              decoration: BoxDecoration(
                color: LunacColors.background,
                borderRadius: BorderRadius.circular(5),
              ),
              child: Icon(
                icon,
                size: 13,
                color: selected ? LunacColors.accent : LunacColors.textMuted,
              ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: selected ? LunacColors.text : LunacColors.textDim,
                      fontSize: 12,
                    ),
                  ),
                  if (detail != null)
                    Text(
                      detail,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 9.5,
                      ),
                    ),
                ],
              ),
            ),
            const SizedBox(width: 6),
            Text(
              '$count 首',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
            if (trailing != null) ...[const SizedBox(width: 2), trailing],
          ],
        ),
      ),
    );
  }

  /// 主区（v1 `renderLocalMain`）：筛选 + 扫描 + 曲目表。
  Widget _buildListMain() {
    final tracks = _filteredTracks;
    final queue = _activeQueue;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // 队列详情页的标题（v1 队列页标题；媒体库里不画）。
        if (queue != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 10, 0),
            child: Row(
              children: [
                Icon(Icons.queue_music, size: 14, color: LunacColors.accent),
                const SizedBox(width: 6),
                Expanded(
                  child: Text(
                    queue.name.isEmpty ? '未命名队列' : queue.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.text,
                      fontSize: 12.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
              ],
            ),
          ),
        // 播放列表（v1 `mediaList`）：标题显示文件名 + 曲目数；它不写进左栏。
        if (queue == null && _playlistName != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 10, 0),
            child: Row(
              children: [
                Icon(Icons.playlist_play, size: 14, color: LunacColors.accent),
                const SizedBox(width: 6),
                Expanded(
                  child: Tooltip(
                    message: _playlistPath ?? '',
                    child: Text(
                      _playlistName!,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.text,
                        fontSize: 12.5,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                ),
                Text(
                  '${_tracks.length} 首（不入库）',
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
              ],
            ),
          ),
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 10, 4),
          child: Row(
            children: [
              Expanded(child: _buildFilterField()),
              const SizedBox(width: 6),
              if (_activeQueueId == null)
                IconButton(
                  tooltip: '打开播放列表（.m3u / .m3u8 / .pls）',
                  icon: const Icon(Icons.playlist_play, size: 16),
                  color: LunacColors.textDim,
                  visualDensity: VisualDensity.compact,
                  onPressed: _openPlaylist,
                ),
              if (_activeQueueId == null)
                IconButton(
                  tooltip: _queuePickMode ? '退出自定义队列' : '自定义队列',
                  icon: Icon(
                    _queuePickMode
                        ? Icons.playlist_add_check
                        : Icons.playlist_add_check_outlined,
                    size: 16,
                  ),
                  color: _queuePickMode
                      ? LunacColors.accent
                      : LunacColors.textDim,
                  visualDensity: VisualDensity.compact,
                  onPressed: _toggleQueuePickMode,
                ),
              if (_queuePickMode)
                LunacButton(
                  label: '添加到队列 (${_pickedPaths.length})',
                  icon: Icons.add,
                  tone: LunacButtonTone.primary,
                  compact: true,
                  onPressed: _pickedPaths.isEmpty
                      ? null
                      : () => _openQueueDialog(seed: [..._pickedPaths]),
                ),
              IconButton(
                // v1 主区那颗「扫描」：后台线程 + 真进度（进度条在左栏轮询）。
                tooltip: _scan.running ? '正在扫描…' : '扫描曲库',
                icon: _scan.running
                    ? const SizedBox(
                        width: 14,
                        height: 14,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.refresh, size: 16),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                onPressed: _scan.running ? null : _startScan,
              ),
              if (_tracks.isNotEmpty)
                Text(
                  '${tracks.length} 首',
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
            ],
          ),
        ),
        Expanded(child: _buildTrackList()),
      ],
    );
  }

  /// 筛选框（v1 `.music-local-q`：标题 / 歌手 / 专辑）。
  Widget _buildFilterField() {
    return SizedBox(
      height: 30,
      child: TextField(
        controller: _filter,
        onChanged: (_) => setState(() {}),
        style: TextStyle(color: LunacColors.textDim, fontSize: 12),
        cursorColor: LunacColors.accent,
        decoration: lunacInputDecoration(
          hintText: '筛选标题 / 歌手 / 专辑…',
          prefixIcon: Icon(
            Icons.search,
            size: 15,
            color: LunacColors.textMuted,
          ),
          contentPadding: const EdgeInsets.symmetric(vertical: 6),
        ),
      ),
    );
  }

  /// 底部播放条（v1 `#music-lnowbar`）：顶部 2px 进度 + 正在播放 + 控制键 + 时间 / 音量。
  /// 底部播放条（用户 2026-11-24 口径）：
  ///   · 左侧是一整块 240px 的「封面 + 歌名 + 歌手」按钮，点击打开播放界面；
  ///     标题 / 歌手放不下时用 `_MarqueeText` 来回滚动，不截断成省略号；
  ///   · 右侧是六个控制键 + 播放队列 + 进度条，进度条（连同左侧已经播放的时长）
  ///     正好从 240px 按钮的右边缘起算。
  Widget _buildNowBar() {
    final track = _currentTrack!;
    final durationMs = _duration?.inMilliseconds ?? 0;
    final maxMs = durationMs > 0 ? durationMs.toDouble() : 1.0;
    return LayoutBuilder(
      builder: (context, constraints) {
        final total = constraints.maxWidth.isFinite
            ? constraints.maxWidth
            : 740.0;
        // 240 是设计宽度；窗口更窄时先保证右侧控制区至少 188px（六个键 + 队列），
        // 再按比例收缩左侧，避免控制键挤出边界。
        const minRight = 188.0;
        final left = math.min(
          _nowLeftWidth,
          math.max(0.0, total - minRight - 18),
        );
        // 控制区（六个键 + 队列）的设计宽度：用于判断能否整条居中。
        const controlsWidth = 224.0;
        // 宽档里音量那一簇（图标 + 64px 滑杆）要留出来的右端空间。
        final wide = total - left - 8 >= 430;
        final rightReserved = wide ? 86.0 : 0.0;
        final innerW = total - 18;
        // 两侧都塞得下 ⇒ 控制键在整条播放条里数学居中（left/right 都为 0）；
        // 窄窗口退化成「在 240px 按钮与音量之间的空隙里居中」，不重叠。
        final centered =
            (innerW - controlsWidth) / 2 >= left + 8 &&
            (innerW + controlsWidth) / 2 <= innerW - rightReserved;
        return Container(
          key: const ValueKey('music-now-bar'),
          height: _nowBarHeight,
          color: LunacColors.surface,
          padding: const EdgeInsets.fromLTRB(8, 4, 10, 4),
          child: Stack(
            children: [
              // 底：左侧 240px 组合按钮 + 右侧音量 / 进度条（进度条行完全不动）。
              Row(
                children: [
                  SizedBox(width: left, child: _buildNowLeft(track)),
                  const SizedBox(width: 8),
                  Expanded(
                    child: _buildNowRight(
                      durationMs: durationMs,
                      maxMs: maxMs,
                      wide: wide,
                    ),
                  ),
                ],
              ),
              // 上层：居中的控制键，纵向与 28px 那一行对齐。
              Positioned(
                top: 2,
                height: 28,
                left: centered ? 0 : left + 8,
                right: centered ? 0 : rightReserved,
                child: Center(
                  child: Row(
                    key: const ValueKey('music-now-controls-group'),
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      _buildNowControls(),
                      const SizedBox(width: 4),
                      _buildPlayQueueButton(),
                    ],
                  ),
                ),
              ),
            ],
          ),
        );
      },
    );
  }

  /// 左侧组合按钮：整块可点，进播放界面。
  Widget _buildNowLeft(MusicTrack track) {
    return Tooltip(
      message: '点击打开播放界面',
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        child: InkWell(
          borderRadius: BorderRadius.circular(8),
          onTap: () => setState(() => _playerView = true),
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 4),
            decoration: BoxDecoration(
              // 浅色主题：比播放条底色亮一档，但不画分界线（用户口径）。
              color: LunacColors.surfaceHover.withValues(alpha: 0.45),
              borderRadius: BorderRadius.circular(8),
            ),
            child: Row(
              children: [
                _buildCover(track, size: 34),
                const SizedBox(width: 9),
                Expanded(
                  child: Column(
                    mainAxisAlignment: MainAxisAlignment.center,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      _MarqueeText(
                        text: track.title,
                        style: TextStyle(color: LunacColors.text, fontSize: 12),
                      ),
                      _MarqueeText(
                        text: track.subtitle.isEmpty ? '未知艺术家' : track.subtitle,
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 10,
                        ),
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 6),
                Column(
                  mainAxisAlignment: MainAxisAlignment.center,
                  children: [
                    Icon(
                      Icons.expand_less,
                      size: 14,
                      color: LunacColors.accent,
                    ),
                    Text(
                      '打开播放界面',
                      style: TextStyle(
                        color: LunacColors.accent,
                        fontSize: 8,
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  /// 右侧：控制键 + 播放队列 + 进度条（时间在两端）。
  ///
  /// 控制键那一行不再自己排进 `Row`：它由 [_buildNowBar] 的 `Stack` 单独定位
  /// （用户 2026-11-25：六个键必须在整条播放条里数学居中），这里只留跨满整行的
  /// 音量与进度条。
  Widget _buildNowRight({
    required int durationMs,
    required double maxMs,
    required bool wide,
  }) {
    final dur = Duration(milliseconds: durationMs);
    return Column(
      mainAxisAlignment: MainAxisAlignment.center,
      children: [
        SizedBox(
          height: 28,
          child: Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              // 窄窗口（例如主窗 740 档）把音量收进播放界面，别挤爆控制键。
              if (wide) ...[
                    Icon(
                      Icons.volume_up_outlined,
                      size: 14,
                      color: LunacColors.textMuted,
                    ),
                    SizedBox(
                      width: 64,
                      child: SliderTheme(
                        data: SliderTheme.of(context).copyWith(
                          trackHeight: 2,
                          thumbShape: const RoundSliderThumbShape(
                            enabledThumbRadius: 4,
                          ),
                          overlayShape: const RoundSliderOverlayShape(
                            overlayRadius: 8,
                          ),
                          activeTrackColor: LunacColors.accent,
                          inactiveTrackColor: LunacColors.surfaceHover,
                          thumbColor: LunacColors.accent,
                        ),
                        child: Slider(
                          value: _volume,
                          onChanged: _setVolume,
                          onChangeEnd: _commitVolume,
                        ),
                      ),
                    ),
                  ],
                ],
              ),
            ),
            const SizedBox(height: 2),
            SizedBox(
              height: 16,
              // 只有这一行订阅位置 / 拖动（P1-4）：播放时每 250ms 只重建时间 + 滑杆。
              child: ValueListenableBuilder<double>(
                valueListenable: _positionMsListenable,
                builder: (context, positionMsRaw, _) {
                  return ValueListenableBuilder<double?>(
                    valueListenable: _dragMsListenable,
                    builder: (context, dragMs, _) {
                      final positionMs = (dragMs ?? positionMsRaw).clamp(
                        0.0,
                        maxMs,
                      );
                      final pos = Duration(milliseconds: positionMs.round());
                      return Row(
                        children: [
                          Text(
                            _fmt(pos),
                            style: TextStyle(
                              color: LunacColors.textMuted,
                              fontSize: 9.5,
                            ),
                          ),
                          const SizedBox(width: 6),
                          Expanded(
                            // 用 Slider 而不是自绘 + LayoutBuilder：避免
                            // `RenderTapRegionSurface → LayoutBuilder` 的嵌套命中测试
                            // （2026-11-23 闪退栈就是这条）。
                            child: SliderTheme(
                              data: SliderTheme.of(context).copyWith(
                                trackHeight: 3,
                                thumbShape: const RoundSliderThumbShape(
                                  enabledThumbRadius: 5,
                                ),
                                overlayShape: const RoundSliderOverlayShape(
                                  overlayRadius: 9,
                                ),
                                activeTrackColor: LunacColors.accent,
                                inactiveTrackColor: LunacColors.surfaceHover,
                                thumbColor: LunacColors.accent,
                              ),
                              child: Slider(
                                key: const ValueKey('music-seek-slider'),
                                value: durationMs > 0
                                    ? (positionMs / maxMs).clamp(0.0, 1.0)
                                    : 0.0,
                                onChanged: durationMs > 0
                                    ? (value) => _setDragMs(value * maxMs)
                                    : null,
                                onChangeEnd: durationMs > 0
                                    ? (value) {
                                        _setDragMs(null);
                                        unawaited(
                                          _seekTo((value * maxMs).round()),
                                        );
                                      }
                                    : null,
                              ),
                            ),
                          ),
                          const SizedBox(width: 6),
                          Text(
                            _fmt(dur),
                            style: TextStyle(
                              color: LunacColors.textMuted,
                              fontSize: 9.5,
                            ),
                          ),
                        ],
                      );
                    },
                  );
                },
              ),
            ),
          ],
        );
  }

  /// 播放队列的触发按钮（v1 `#music-lq-dd` 的那颗图标）。
  ///
  /// 浮层本体不挂在按钮上：`MenuAnchor` 的 `alignmentOffset` 会把浮层顶到半空，
  /// 所以这里只负责开关状态，浮层由 `_buildPlayQueuePopup()` 贴播放条顶边画。
  Widget _buildPlayQueueButton() {
    return IconButton(
      tooltip: '播放队列',
      icon: const Icon(Icons.list_alt, size: 16),
      color: _playQueueOpen ? LunacColors.accent : LunacColors.textMuted,
      visualDensity: VisualDensity.compact,
      constraints: const BoxConstraints.tightFor(width: 26, height: 26),
      padding: EdgeInsets.zero,
      onPressed: () {
        setState(() => _playQueueOpen = !_playQueueOpen);
        if (_playQueueOpen) {
          // CMD-056：浮层每次打开都把当前曲目带进视野（长队列里默认从头开始，
          // 用户看不到正在播的那一首）。
          WidgetsBinding.instance.addPostFrameCallback(
            (_) => _scrollQueueToCurrent(),
          );
        }
      },
    );
  }

  /// 播放队列浮层（v1 `#music-lq-dd`）：贴右、下沿严格贴住播放条顶边。
  ///
  /// 高度随曲目数收缩（最多 260px），所以 1 首的时候浮层只有一行高，
  /// 下沿始终在 `bottom: 0` —— 也就是 `_buildNowBar()` 的顶边。
  Widget _buildPlayQueuePopup() {
    final queue = _queue;
    return Positioned.fill(
      child: Stack(
        children: [
          // 点击浮层以外的地方关掉它（播放条在下面那一层，不受影响）。
          Positioned.fill(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: () => setState(() => _playQueueOpen = false),
              child: const SizedBox.expand(),
            ),
          ),
          Positioned(
            right: 10,
            bottom: 0,
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 260),
              child: Container(
                key: const ValueKey('music-play-queue-popup'),
                width: 276,
                decoration: BoxDecoration(
                  color: LunacColors.surface,
                  border: Border.all(color: LunacColors.border),
                  borderRadius: const BorderRadius.vertical(
                    top: Radius.circular(8),
                  ),
                ),
                clipBehavior: Clip.antiAlias,
                child: queue.isEmpty
                    ? Padding(
                        padding: const EdgeInsets.all(12),
                        child: Text(
                          '播放队列是空的 —— 在本地页点一首歌开始播放',
                          style: TextStyle(
                            color: LunacColors.textMuted,
                            fontSize: 11,
                          ),
                        ),
                      )
                    : SingleChildScrollView(
                        key: const ValueKey('music-play-queue-list'),
                        controller: _queueScroll,
                        primary: false,
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            for (var index = 0; index < queue.length; index++)
                              _buildPlayQueueRow(queue[index], index),
                          ],
                        ),
                      ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// 播放队列浮层里的一行（序号 / 当前标记 + 歌名 + 艺术家）。
  Widget _buildPlayQueueRow(MusicTrack track, int index) {
    final current = track.path == _currentPath;
    return InkWell(
      onTap: () {
        setState(() => _playQueueOpen = false);
        unawaited(_playTrack(track));
      },
      child: Container(
        color: current ? LunacColors.surfaceHover : null,
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
        child: Row(
          children: [
            SizedBox(
              width: 20,
              child: current
                  ? Icon(Icons.volume_up, size: 12, color: LunacColors.accent)
                  : Text(
                      '${index + 1}',
                      textAlign: TextAlign.center,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 10,
                      ),
                    ),
            ),
            const SizedBox(width: 6),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    track.title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: current ? LunacColors.accent : LunacColors.text,
                      fontSize: 11.5,
                    ),
                  ),
                  if (track.subtitle.isNotEmpty)
                    Text(
                      track.subtitle,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 9.5,
                      ),
                    ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  /// 播放条里的控制键（v1 本地条：模式 / 上一首 / 播放暂停 / 下一首 / 停止）。
  Widget _buildNowControls() {
    // 540–740px 只有 200px：按实际宽度等比缩一点，六个键 + 队列永远不会溢出。
    return FittedBox(
      fit: BoxFit.scaleDown,
      child: Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        _roundButton(
          icon: _modeIcon,
          tooltip: _modeTitle,
          color: _mode == _PlayMode.off
              ? LunacColors.textMuted
              : LunacColors.accent,
          onPressed: _cycleMode,
        ),
        const SizedBox(width: 4),
        _roundButton(
          icon: Icons.skip_previous,
          tooltip: '上一首',
          onPressed: () => unawaited(_advance(step: -1, auto: false)),
        ),
        const SizedBox(width: 4),
        _roundButton(
          icon: _playing ? Icons.pause : Icons.play_arrow,
          tooltip: '播放 / 暂停',
          emphasized: true,
          onPressed: () => unawaited(_togglePlay()),
        ),
        const SizedBox(width: 4),
        _roundButton(
          icon: Icons.skip_next,
          tooltip: '下一首',
          onPressed: () => unawaited(_advance(step: 1, auto: false)),
        ),
        const SizedBox(width: 4),
        _roundButton(
          icon: Icons.stop,
          tooltip: '停止播放',
          onPressed: () => unawaited(_stopPlayback()),
        ),
        const SizedBox(width: 4),
        // 原来「打开播放界面」的大按钮已改成左侧组合按钮；这里留给**小窗播放**。
        _roundButton(
          icon: Icons.picture_in_picture_alt_outlined,
          tooltip: _miniPlayer ? '退出小窗播放' : '小窗播放',
          color: _miniPlayer ? LunacColors.accent : null,
          onPressed: _toggleMiniMode,
        ),
      ],
      ),
    );
  }

  /// 小窗播放（真正的窗口缩小）：封面 / 歌名 / 进度 / 三个控制键 / 恢复 / 关闭。
  Widget _buildMiniWindow() {
    final track = _currentTrack!;
    final durationMs = _duration?.inMilliseconds ?? 0;
    final maxMs = durationMs > 0 ? durationMs.toDouble() : 1.0;
    return Container(
      color: LunacColors.surface,
      padding: const EdgeInsets.fromLTRB(10, 8, 6, 8),
      child: Column(
        mainAxisAlignment: MainAxisAlignment.center,
        children: [
          Row(
            children: [
              _buildCover(track, size: 40),
              const SizedBox(width: 9),
              Expanded(
                child: Column(
                  mainAxisAlignment: MainAxisAlignment.center,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      track.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(color: LunacColors.text, fontSize: 12),
                    ),
                    Text(
                      track.subtitle.isEmpty ? '未知艺术家' : track.subtitle,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 9.5,
                      ),
                    ),
                  ],
                ),
              ),
              IconButton(
                tooltip: '恢复完整窗口',
                icon: const Icon(Icons.open_in_full, size: 14),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                constraints: const BoxConstraints.tightFor(
                  width: 26,
                  height: 26,
                ),
                padding: EdgeInsets.zero,
                onPressed: _toggleMiniMode,
              ),
              IconButton(
                tooltip: '关闭插件',
                icon: const Icon(Icons.close, size: 14),
                color: LunacColors.textMuted,
                visualDensity: VisualDensity.compact,
                constraints: const BoxConstraints.tightFor(
                  width: 26,
                  height: 26,
                ),
                padding: EdgeInsets.zero,
                onPressed: widget.onClose,
              ),
            ],
          ),
          const SizedBox(height: 6),
          // 小窗进度条也只订阅位置通知器（P1-4）。
          ValueListenableBuilder<double>(
            valueListenable: _positionMsListenable,
            builder: (context, positionMsRaw, _) {
              return ValueListenableBuilder<double?>(
                valueListenable: _dragMsListenable,
                builder: (context, dragMs, _) {
                  final positionMs = (dragMs ?? positionMsRaw).clamp(0.0, maxMs);
                  final progress = durationMs > 0
                      ? (positionMs / durationMs).clamp(0.0, 1.0)
                      : 0.0;
                  return ClipRRect(
                    borderRadius: BorderRadius.circular(2),
                    child: LinearProgressIndicator(
                      value: progress,
                      minHeight: 3,
                      backgroundColor: LunacColors.surfaceHover,
                      valueColor: AlwaysStoppedAnimation<Color>(
                        LunacColors.accent,
                      ),
                    ),
                  );
                },
              );
            },
          ),
          const SizedBox(height: 4),
          Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              IconButton(
                tooltip: '上一首',
                icon: const Icon(Icons.skip_previous, size: 17),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                onPressed: () => unawaited(_advance(step: -1, auto: false)),
              ),
              const SizedBox(width: 4),
              IconButton(
                tooltip: '播放 / 暂停',
                icon: Icon(
                  _playing ? Icons.pause : Icons.play_arrow,
                  size: 21,
                ),
                color: LunacColors.accent,
                visualDensity: VisualDensity.compact,
                onPressed: () => unawaited(_togglePlay()),
              ),
              const SizedBox(width: 4),
              IconButton(
                tooltip: '下一首',
                icon: const Icon(Icons.skip_next, size: 17),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                onPressed: () => unawaited(_advance(step: 1, auto: false)),
              ),
            ],
          ),
        ],
      ),
    );
  }

  /// 进入 / 退出小窗：先切 UI，再让原生缩窗口（失败也不影响播放）。
  void _toggleMiniMode() {
    final next = !_miniPlayer;
    setState(() {
      _miniPlayer = next;
      if (next) {
        _playerView = false;
      }
    });
    final handler = widget.onMiniMode ?? setPluginWindowMini;
    unawaited(handler(next));
  }

  /// 播放界面（v1 `#music-v-player`）：封面 + 歌名 + 歌词 + 进度 / 控制。
  Widget _buildPlayerView() {
    if (_currentTrack == null) {
      return const _EmptyHint(
        icon: Icons.queue_music,
        title: '还没有播放任何本地歌曲',
        detail: '返回歌单点一首开始播放',
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(6, 4, 12, 0),
          child: Row(
            children: [
              IconButton(
                tooltip: '返回歌单（Esc）',
                icon: const Icon(Icons.arrow_back, size: 17),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                onPressed: () => setState(() => _playerView = false),
              ),
              const SizedBox(width: 2),
              Text(
                '正在播放',
                style: TextStyle(
                  color: LunacColors.text,
                  fontSize: 13,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const Spacer(),
              _buildPlayQueueButton(),
            ],
          ),
        ),
        Expanded(child: _buildPlayer()),
      ],
    );
  }

  /// v1 编辑态：列出 `roots` 表里的目录，逐个「移出列表」。
  Widget _buildRootEditor() {
    final roots = _roots;
    return Container(
      margin: const EdgeInsets.fromLTRB(10, 0, 10, 6),
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(6),
      ),
      child: roots.isEmpty
          ? Text(
              '还没有添加目录',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            )
          : ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 120),
              child: SingleChildScrollView(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (final root in roots)
                      Row(
                        children: [
                          Expanded(
                            child: Text(
                              root,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                color: LunacColors.textDim,
                                fontSize: 10.5,
                              ),
                            ),
                          ),
                          Tooltip(
                            message: '移出列表',
                            child: InkWell(
                              onTap: () => _removeRoot(root),
                              borderRadius: BorderRadius.circular(4),
                              child: Padding(
                                padding: EdgeInsets.symmetric(
                                  horizontal: 6,
                                  vertical: 2,
                                ),
                                child: Icon(
                                  Icons.close,
                                  size: 12,
                                  color: LunacColors.textMuted,
                                ),
                              ),
                            ),
                          ),
                        ],
                      ),
                  ],
                ),
              ),
            ),
    );
  }

  Widget _buildTrackList() {
    if (_loading) {
      return const _EmptyHint(
        icon: Icons.hourglass_empty,
        title: '正在扫描本地音乐…',
        detail: '首次打开要读标签，目录大时会慢一点',
      );
    }
    if (_unavailable) {
      return const _EmptyHint(
        icon: Icons.music_off_outlined,
        title: '不可用（rust 桥接未加载）',
      );
    }
    if (_tracks.isEmpty) {
      final roots = _library?.roots ?? const <String>[];
      return Padding(
        padding: const EdgeInsets.fromLTRB(14, 8, 14, 12),
        child: Column(
          mainAxisAlignment: MainAxisAlignment.center,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              roots.isEmpty ? '还没有添加目录' : '目录已添加，但还不在曲库里',
              style: TextStyle(color: LunacColors.textDim, fontSize: 12),
            ),
            const SizedBox(height: 6),
            Text(
              roots.isEmpty
                  ? '点左上角那枚「+」选一个音乐目录（会扫描并建索引）。'
                  : '已添加的目录：\n${roots.join('\n')}\n\n点「开始扫描」把里面的音频读进曲库。',
              style: TextStyle(
                color: LunacColors.textMuted,
                fontSize: 10,
                height: 1.45,
              ),
            ),
            if (_loadError != null) ...[
              const SizedBox(height: 6),
              Text(
                _loadError!,
                style: TextStyle(color: LunacColors.danger, fontSize: 10),
              ),
            ],
            const SizedBox(height: 10),
            Row(
              children: [
                if (roots.isEmpty)
                  LunacButton(
                    label: '添加音乐目录',
                    tone: LunacButtonTone.primary,
                    onPressed: _addRoot,
                  )
                else
                  LunacButton(
                    label: _scan.running ? '扫描中…' : '开始扫描',
                    tone: LunacButtonTone.primary,
                    onPressed: _scan.running ? null : _startScan,
                  ),
              ],
            ),
          ],
        ),
      );
    }
    final tracks = _filteredTracks;
    if (tracks.isEmpty) {
      return const _EmptyHint(
        icon: Icons.filter_alt_off_outlined,
        title: '没有匹配的曲目',
        detail: '换个筛选词再试',
      );
    }
    // CMD-056：上一次切歌时列表还没就绪（挂起了滚动请求），这一帧补上。
    // `addPostFrameCallback` 不会自己请求新帧，所以不会自激成死循环。
    if (_pendingScrollPath != null) {
      WidgetsBinding.instance.addPostFrameCallback(
        (_) => _consumePendingScroll(),
      );
    }
    return ListView.builder(
      key: const ValueKey('music-track-list'),
      controller: _trackScroll,
      padding: const EdgeInsets.only(bottom: 8),
      itemCount: tracks.length,
      itemExtent: _trackRowExtent,
      itemBuilder: (context, index) => _buildTrackRow(tracks[index], index),
    );
  }

  Widget _buildTrackRow(MusicTrack track, int index) {
    final current = track.path == _currentPath;
    final selected = track.path == _selectedTrackPath;
    final picking = _queuePickMode;
    final picked = _isPicked(track.path);
    // v1：队列详情页在「修改列表」编辑态里逐首移除。
    final removable = _activeQueueId != null && _managingRoots;
    return GestureDetector(
      // v1 右键菜单（`ctxMenuItemsHtml`）：定位到文件 / 删除本地文件。
      onSecondaryTapDown: (details) =>
          _showTrackMenu(track, details.globalPosition),
      child: InkWell(
      // 用户 2026-11-24 / 2026-11-25：单击立刻高亮（0ms），350ms 内的第二击才播放。
      // 这里**不能**挂 `onDoubleTap`：双击识别器会让每次单击都等满 300ms 才判负，
      // 高亮跟着一起迟滞。
      onTap: picking
          ? () => _togglePick(track, index: index)
          : () {
              final now = DateTime.now();
              final again =
                  !removable &&
                  _lastTrackTapPath == track.path &&
                  _lastTrackTapAt != null &&
                  now.difference(_lastTrackTapAt!) <=
                      const Duration(milliseconds: 350);
              setState(() => _selectedTrackPath = track.path);
              if (again) {
                _lastTrackTapPath = null;
                _lastTrackTapAt = null;
                _playFromList(track);
              } else {
                _lastTrackTapPath = track.path;
                _lastTrackTapAt = now;
              }
            },
      child: Container(
        key: ValueKey('music-track-row-${track.path}'),
        margin: const EdgeInsets.symmetric(horizontal: 8),
        padding: const EdgeInsets.symmetric(horizontal: 6),
        decoration: BoxDecoration(
          color: picked
              ? LunacColors.accent.withValues(alpha: 0.12)
              : selected
              ? LunacColors.accent.withValues(alpha: 0.16)
              : current
              ? LunacColors.surfaceHover
              : null,
          borderRadius: BorderRadius.circular(6),
        ),
        child: Row(
          children: [
            // v1 行首是序号；正在播放的那一行换成跳动的均衡器图标；
            // 勾选态换成复选框（v1 只在 `queueEditOn` / 修改列表编辑态里出现）。
            SizedBox(
              width: 24,
              child: Center(
                child: picking
                    ? Icon(
                        picked
                            ? Icons.check_box
                            : Icons.check_box_outline_blank,
                        size: 14,
                        color: picked
                            ? LunacColors.accent
                            : LunacColors.textMuted,
                      )
                    : current && _playing
                    ? Icon(
                        Icons.graphic_eq,
                        size: 14,
                        color: LunacColors.accent,
                      )
                    : Text(
                        '${index + 1}',
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 10,
                        ),
                      ),
              ),
            ),
            const SizedBox(width: 6),
            _buildCover(track, size: 30),
            const SizedBox(width: 10),
            Expanded(
              child: Column(
                mainAxisAlignment: MainAxisAlignment.center,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    track.title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: current ? LunacColors.text : LunacColors.textDim,
                      fontSize: 12,
                    ),
                  ),
                  Text(
                    track.subtitle.isEmpty ? '未知艺术家' : track.subtitle,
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
            const SizedBox(width: 6),
            Text(
              track.durationMs > 0
                  ? _fmt(Duration(milliseconds: track.durationMs))
                  : '--:--',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
            if (removable) ...[
              const SizedBox(width: 2),
              IconButton(
                tooltip: '从队列移除',
                icon: const Icon(Icons.close, size: 12),
                color: LunacColors.textMuted,
                visualDensity: VisualDensity.compact,
                constraints: const BoxConstraints.tightFor(
                  width: 22,
                  height: 22,
                ),
                padding: EdgeInsets.zero,
                onPressed: () => _removeTrackFromQueue(track),
              ),
            ],
          ],
        ),
      ),
      ),
    );
  }

  /// 一首歌的右键菜单（v1 `ctxMenuItemsHtml` 的本地曲目那两项 + 添加到播放队列）。
  Future<void> _showTrackMenu(MusicTrack track, Offset global) async {
    final overlay = Overlay.of(context).context.findRenderObject();
    if (overlay is! RenderBox) {
      return;
    }
    final choice = await showMenu<String>(
      context: context,
      position: RelativeRect.fromLTRB(
        global.dx,
        global.dy,
        overlay.size.width - global.dx,
        overlay.size.height - global.dy,
      ),
      items: const [
        // 用户 2026-11-22：右键要先有「添加到队列」，并与下面的文件管理操作
        // **用一条分隔线明确分开**（误点「删除本地文件」的代价太大）。
        PopupMenuItem(
          value: 'queue',
          height: 32,
          child: Text('添加到播放队列', style: TextStyle(fontSize: 12)),
        ),
        PopupMenuDivider(),
        PopupMenuItem(
          value: 'reveal',
          height: 32,
          child: Text('在资源管理器中显示', style: TextStyle(fontSize: 12)),
        ),
        PopupMenuItem(
          value: 'delete',
          height: 32,
          child: Text('删除本地文件…', style: TextStyle(fontSize: 12)),
        ),
      ],
    );
    if (!mounted) {
      return;
    }
    if (choice == 'queue') {
      _addToPlayQueue(track);
    } else if (choice == 'reveal') {
      if (!revealMediaPath(track.path)) {
        setState(() => _rootError = '打不开资源管理器');
      }
    } else if (choice == 'delete') {
      await _deleteTrack(track);
    }
  }

  /// 把一首（或编辑态里勾中的那几首）追加进「这一轮在播的那批」。
  ///
  /// 不开始播放、不改当前曲目 —— 只影响点「下一首」时走哪一批（v1
  /// `addPickedToQueue` 的同一语义）。
  void _addToPlayQueue(MusicTrack track) {
    final tracks = <MusicTrack>[
      if (_queuePickMode && _isPicked(track.path))
        for (final item in _filteredTracks)
          if (_isPicked(item.path)) item
      else
        track,
    ];
    final existing = {for (final item in _queue) item.path.toLowerCase()};
    final added = <MusicTrack>[
      for (final item in tracks)
        if (existing.add(item.path.toLowerCase())) item,
    ];
    setState(() {
      _notice = added.isEmpty
          ? '这些歌已经在播放队列里了'
          : '已添加到播放队列（${added.length} 首）';
      _queue = [..._queue, ...added];
    });
  }

  /// 「修改列表」编辑态里，从当前队列移除一首（立即写盘，v1 编辑态保存的等价物）。
  void _removeTrackFromQueue(MusicTrack track) {
    final queues = _queues;
    final activeId = _activeQueueId;
    if (queues == null || activeId == null) {
      return;
    }
    final key = track.path.toLowerCase();
    final error = _saveQueues([
      for (final queue in queues)
        if (queue.id == activeId)
          queue.copyWith(
            paths: [
              for (final path in queue.paths)
                if (path.toLowerCase() != key) path,
            ],
          )
        else
          queue,
    ]);
    if (!mounted) {
      return;
    }
    if (error != null) {
      setState(() => _queueError = error);
      return;
    }
    setState(() => _queueError = null);
    _loadQueues();
  }

  Widget _buildPlayer() {
    final track = _currentTrack;
    if (track == null) {
      return const _EmptyHint(
        icon: Icons.queue_music,
        title: '还没有播放任何本地歌曲',
        detail: '点左侧任意一首开始播放，歌词会按进度滚动',
      );
    }
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 4, 14, 10),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              _buildCover(track),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      track.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.text,
                        fontSize: 14,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    const SizedBox(height: 4),
                    Text(
                      track.subtitle.isEmpty ? '未知艺术家' : track.subtitle,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 11,
                      ),
                    ),
                    if (_playError != null) ...[
                      const SizedBox(height: 4),
                      Text(
                        _playError!,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.danger,
                          fontSize: 10,
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ],
          ),
          const SizedBox(height: 8),
          Expanded(child: _buildLyrics()),
          if (_notice != null) ...[
            const SizedBox(height: 4),
            Text(
              _notice!,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
          ],
          _buildProgress(),
          const SizedBox(height: 2),
          _buildControls(),
        ],
      ),
    );
  }

  Widget _buildCover(MusicTrack track, {double size = 100}) {
    final placeholder = Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: LunacColors.surfaceHover,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(size >= 60 ? 8 : 5),
      ),
      child: Icon(
        Icons.music_note,
        size: size >= 60 ? 32 : 14,
        color: LunacColors.textMuted,
      ),
    );
    if (track.cover.isEmpty) {
      return placeholder;
    }
    return ClipRRect(
      borderRadius: BorderRadius.circular(size >= 60 ? 8 : 5),
      child: Image.file(
        File(track.cover),
        width: size,
        height: size,
        fit: BoxFit.cover,
        errorBuilder: (context, error, stackTrace) => placeholder,
      ),
    );
  }

  Widget _buildLyrics() {
    final lyrics = _lyrics;
    Widget child;
    if (_lyricsLoading) {
      child = Center(
        child: Text(
          '正在获取歌词…',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    } else if (lyrics?.error != null) {
      child = Center(
        child: Text(
          lyrics!.error!,
          textAlign: TextAlign.center,
          style: TextStyle(color: LunacColors.danger, fontSize: 11),
        ),
      );
    } else if (lyrics?.instrumental == true && (lyrics?.isEmpty ?? true)) {
      child = Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              '这是一首纯音乐',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
            ),
            const SizedBox(height: 4),
            Text(
              '来源：${lyrics?.sourceLabel ?? ''}',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
          ],
        ),
      );
    } else if (lyrics == null || lyrics.isEmpty) {
      final plain = lyrics?.plain;
      child = Center(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                '未找到歌词',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
              ),
              const SizedBox(height: 4),
              Text(
                plain ?? '本地没有同名 .lrc，在线（LRCLIB / 网易云）也没搜到',
                maxLines: plain == null ? 2 : 10,
                overflow: TextOverflow.ellipsis,
                textAlign: TextAlign.center,
                style: TextStyle(
                  color: LunacColors.textMuted,
                  fontSize: 10,
                  height: 1.45,
                ),
              ),
              const SizedBox(height: 6),
              LunacButton(
                label: '在线再搜一次',
                tone: LunacButtonTone.secondary,
                compact: true,
                onPressed: _lyricsLoading ? null : _retryOnlineLyrics,
              ),
            ],
          ),
        ),
      );
    } else {
      final lines = lyrics.lines;
      child = Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.only(left: 2, bottom: 2),
            child: Text(
              lyrics.sourceLabel.isEmpty
                  ? '来源：本地 .lrc'
                  : '来源：${lyrics.sourceLabel}',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 9.5),
            ),
          ),
          Expanded(
            child: NotificationListener<ScrollNotification>(
              onNotification: _onLyricsScroll,
              // 只有「当前行」变了才重建这份列表（P1-4）：位置每 250ms 更新，
              // 但高亮一行最多几秒才换一次。
              child: ValueListenableBuilder<int>(
                valueListenable: _activeLineListenable,
                builder: (context, activeLine, _) {
                  return ListView.builder(
                    controller: _lyricsScroll,
                    padding: const EdgeInsets.symmetric(vertical: 4),
                    itemCount: lines.length,
                    itemExtent: _lyricLineExtent,
                    itemBuilder: (context, index) {
                      final active = index == activeLine;
                      // v1：已过 + 正在 = 亮，未到 = 暗。
                      final passed = index < activeLine;
                      return InkWell(
                        onTap: () => _seekTo(lines[index].timeMs),
                        child: Align(
                          alignment: Alignment.centerLeft,
                          child: Text(
                            lines[index].text,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: active
                                  ? LunacColors.accent
                                  : passed
                                  ? LunacColors.textDim
                                  : LunacColors.textMuted,
                              fontSize: active ? 13 : 12,
                              fontWeight: active
                                  ? FontWeight.w600
                                  : FontWeight.w400,
                            ),
                          ),
                        ),
                      );
                    },
                  );
                },
              ),
            ),
          ),
        ],
      );
    }
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(8),
      ),
      child: child,
    );
  }

  /// 拖动进度条时的高频写入口：只推通知器，不重建整块面板（P1-4）。
  void _setDragMs(double? value) {
    _dragMsListenable.value = value;
  }

  Widget _buildProgress() {
    final durationMs = _duration?.inMilliseconds ?? 0;
    final maxMs = durationMs > 0 ? durationMs.toDouble() : 1.0;
    // 进度条只订阅位置 / 拖动两个通知器：播放时每 250ms 只重建这一行。
    return ValueListenableBuilder<double>(
      valueListenable: _positionMsListenable,
      builder: (context, positionMsRaw, _) {
        return ValueListenableBuilder<double?>(
          valueListenable: _dragMsListenable,
          builder: (context, dragMs, _) {
            final positionMs = (dragMs ?? positionMsRaw.clamp(0.0, maxMs));
            final pos = Duration(milliseconds: positionMs.round());
            final dur = Duration(milliseconds: durationMs);
            return Row(
              children: [
                Text(
                  _fmt(pos),
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
                Expanded(
                  child: SliderTheme(
                    data: SliderTheme.of(context).copyWith(
                      trackHeight: 2,
                      thumbShape: const RoundSliderThumbShape(
                        enabledThumbRadius: 5,
                      ),
                      overlayShape: const RoundSliderOverlayShape(
                        overlayRadius: 10,
                      ),
                      activeTrackColor: LunacColors.accent,
                      inactiveTrackColor: LunacColors.surfaceHover,
                      thumbColor: LunacColors.accent,
                    ),
                    child: Slider(
                      value: durationMs > 0 ? positionMs : 0,
                      max: maxMs,
                      onChanged: durationMs > 0
                          ? (value) => _setDragMs(value)
                          : null,
                      onChangeEnd: durationMs > 0
                          ? (value) async {
                              _setDragMs(null);
                              await _seekTo(value.round());
                            }
                          : null,
                    ),
                  ),
                ),
                Text(
                  _fmt(dur),
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
              ],
            );
          },
        );
      },
    );
  }

  Widget _buildControls() {
    return Row(
      children: [
        _roundButton(
          icon: _modeIcon,
          tooltip: _modeTitle,
          color: _mode == _PlayMode.off
              ? LunacColors.textMuted
              : LunacColors.accent,
          onPressed: _cycleMode,
        ),
        const SizedBox(width: 6),
        _roundButton(
          icon: Icons.skip_previous,
          tooltip: '上一首',
          onPressed: () => unawaited(_advance(step: -1, auto: false)),
        ),
        const SizedBox(width: 6),
        _roundButton(
          icon: _playing ? Icons.pause : Icons.play_arrow,
          tooltip: '播放 / 暂停',
          emphasized: true,
          onPressed: () => unawaited(_togglePlay()),
        ),
        const SizedBox(width: 6),
        _roundButton(
          icon: Icons.skip_next,
          tooltip: '下一首',
          onPressed: () => unawaited(_advance(step: 1, auto: false)),
        ),
        const SizedBox(width: 6),
        _roundButton(
          icon: Icons.stop,
          tooltip: '停止播放',
          onPressed: () => unawaited(_stopPlayback()),
        ),
        const Spacer(),
        Icon(Icons.volume_up_outlined, size: 16, color: LunacColors.textMuted),
        SizedBox(
          width: 90,
          child: SliderTheme(
            data: SliderTheme.of(context).copyWith(
              trackHeight: 2,
              thumbShape: const RoundSliderThumbShape(enabledThumbRadius: 4),
              overlayShape: const RoundSliderOverlayShape(overlayRadius: 8),
              activeTrackColor: LunacColors.accent,
              inactiveTrackColor: LunacColors.surfaceHover,
              thumbColor: LunacColors.accent,
            ),
            child: Slider(
              value: _volume,
              onChanged: _setVolume,
              onChangeEnd: _commitVolume,
            ),
          ),
        ),
      ],
    );
  }

  Widget _roundButton({
    required IconData icon,
    required String tooltip,
    required VoidCallback onPressed,
    Color? color,
    bool emphasized = false,
  }) {
    return SizedBox(
      width: emphasized ? 34 : 28,
      height: emphasized ? 34 : 28,
      child: IconButton(
        tooltip: tooltip,
        icon: Icon(icon, size: emphasized ? 20 : 16),
        color: emphasized
            ? LunacColors.background
            : (color ?? LunacColors.textDim),
        style: IconButton.styleFrom(
          padding: EdgeInsets.zero,
          backgroundColor: emphasized
              ? LunacColors.accent
              : LunacColors.surfaceHover,
          shape: const CircleBorder(),
          minimumSize: Size.zero,
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        ),
        onPressed: onPressed,
      ),
    );
  }

  String _fmt(Duration duration) {
    final total = duration.inSeconds;
    final minutes = total ~/ 60;
    final seconds = total % 60;
    return '$minutes:${seconds.toString().padLeft(2, '0')}';
  }

  String _playErrorText(Object error) {
    final text = error.toString();
    final lower = text.toLowerCase();
    if (lower.contains('no such file') ||
        lower.contains('not found') ||
        lower.contains('系统找不到')) {
      return '这个文件不在了 —— 可能被移动或删除，重新扫描一次';
    }
    if (lower.contains('decode') ||
        lower.contains('source') ||
        lower.contains('unsupported')) {
      return '这个文件解不开 —— 可能是格式不受支持或文件损坏';
    }
    return '播放失败：$text';
  }
}

/// 放不下时来回滚动的单行文本（歌名 / 歌手）。
///
/// 设计要点（用户 2026-11-24 的第 14 条）：
///   · 只有**真的溢出**时才建 `AnimationController`：`LayoutBuilder` +
///     `TextPainter` 量一遍，放得下就画静态 `Text`，一个 ticker 都不建；
///   · 溢出时跑**一轮**「停 → 左移到底 → 停 → 回原位」，总时长有界
///     （单程每像素 24ms，夹在 1.2s–6s），跑完停在原位不再起帧，
///     所以 `pumpAndSettle` 一定收敛，测试不会假死；
///   · 滚动期用 `AnimatedBuilder` + `Transform.translate` 只重画这一行
///     （P1-4）：以前监听器里 `setState` 会在 60fps 下重建整棵子树；
///   · 文本宽度按 (文本 / 样式版本) 缓存，`didUpdateWidget` 只比文本，
///     不再每帧起 `addPostFrameCallback` 重量一遍 `TextPainter`；
///   · `dispose()` 里释放控制器，换歌时按新文本重新量。
class _MarqueeText extends StatefulWidget {
  const _MarqueeText({required this.text, required this.style});

  final String text;
  final TextStyle style;

  @override
  State<_MarqueeText> createState() => _MarqueeTextState();
}

class _MarqueeTextState extends State<_MarqueeText>
    with SingleTickerProviderStateMixin {
  /// 两端停顿（滚到底后停一下再回来，跟 v1 的跑马灯手感一致）。
  static const Duration _pause = Duration(milliseconds: 700);

  /// 溢出的像素数（滚动距离）。0 = 放得下，静态画。
  double _overflow = 0;

  /// 只在**溢出**时存在；跑**一轮**来回就停在原位（不循环、不挂 Timer），
  /// 所以 `pumpAndSettle` 一定能收敛，测试不会假死。
  AnimationController? _controller;
  Animation<double>? _curve;

  /// 缓存：上次量的文本 / 可用宽度 / 结果，避免同一条文本反复排 `TextPainter`。
  String? _measuredText;
  double? _measuredWidth;
  double? _measuredOverflow;

  /// 已经排过队、等下一帧量的可用宽度（同一个值不重复排）。
  double? _pendingMeasure;

  @override
  void didUpdateWidget(_MarqueeText oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.text != widget.text) {
      // 换歌：新的文本要重新量，先停掉旧滚动。
      _stopScroll();
      _overflow = 0;
      _measuredText = null;
      _measuredWidth = null;
    }
  }

  @override
  void dispose() {
    _stopScroll();
    super.dispose();
  }

  void _stopScroll() {
    _controller?.dispose();
    _controller = null;
    _curve = null;
  }

  /// 量一次可用宽度，决定要不要滚。
  void _measure(double available) {
    // 同一条文本 + 同一个可用宽度 = 同一个结果，直接复用缓存（不再排 TextPainter）。
    if (_measuredText == widget.text && _measuredWidth == available) {
      final cached = _measuredOverflow ?? 0;
      if ((cached == _overflow) && (_controller != null) == (cached > 0)) {
        return;
      }
    }
    final painter = TextPainter(
      text: TextSpan(text: widget.text, style: widget.style),
      maxLines: 1,
      textDirection: Directionality.maybeOf(context) ?? TextDirection.ltr,
    )..layout();
    final over = painter.width - available;
    painter.dispose();
    final next = over > 0.5 ? over : 0.0;
    _measuredText = widget.text;
    _measuredWidth = available;
    _measuredOverflow = next;
    if (next == _overflow && (_controller != null) == (next > 0)) {
      return;
    }
    setState(() => _overflow = next);
    if (next <= 0) {
      _stopScroll();
      return;
    }
    if (_controller != null) {
      // 已经在滚同一条文本：宽度微调不必重启动画。
      return;
    }
    // 单程时长：每像素 24ms，夹在 1.2s–6s；整个来回 = 2 程 + 两端停顿。
    final leg = (next * 24).clamp(1200, 6000).toDouble();
    final pauseMs = _pause.inMilliseconds.toDouble();
    final pauseWeight = pauseMs / leg;
    final controller = AnimationController(
      vsync: this,
      duration: Duration(milliseconds: (leg * 2 + pauseMs * 2).round()),
    );
    // 停 → 左移到底 → 停 → 回原位。跑完一轮就停，不循环。
    _curve = TweenSequence<double>([
      TweenSequenceItem(tween: ConstantTween<double>(0), weight: pauseWeight),
      TweenSequenceItem(tween: Tween<double>(begin: 0, end: 1), weight: 1),
      TweenSequenceItem(tween: ConstantTween<double>(1), weight: pauseWeight),
      TweenSequenceItem(tween: Tween<double>(begin: 1, end: 0), weight: 1),
    ]).animate(controller);
    // 不再在监听器里 setState：`AnimatedBuilder` 只重画这一行的 Transform。
    _controller = controller..forward();
    setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    return SizedBox(
      height: (widget.style.fontSize ?? 12) * 1.5,
      width: double.infinity,
      child: LayoutBuilder(
        builder: (context, constraints) {
          final available = constraints.maxWidth;
          // 布局期不能改状态，推到下一帧量；同一个宽度不重复排队。
          if (available.isFinite && available != _pendingMeasure) {
            _pendingMeasure = available;
            if (_measuredText != widget.text || _measuredWidth != available) {
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (mounted) {
                  _measure(available);
                }
              });
            }
          }
          final text = Text(
            widget.text,
            maxLines: 1,
            softWrap: false,
            style: widget.style,
          );
          if (_overflow <= 0) {
            return Align(alignment: Alignment.centerLeft, child: text);
          }
          final curve = _curve;
          if (curve == null) {
            return Align(alignment: Alignment.centerLeft, child: text);
          }
          return ClipRect(
            child: OverflowBox(
              alignment: Alignment.centerLeft,
              maxWidth: double.infinity,
              child: AnimatedBuilder(
                animation: curve,
                child: text,
                builder: (context, child) {
                  return Transform.translate(
                    offset: Offset(-_overflow * curve.value, 0),
                    child: child,
                  );
                },
              ),
            ),
          );
        },
      ),
    );
  }
}

/// 列表 / 播放区的空态（图标 + 主文案 + 说明）。
class _EmptyHint extends StatelessWidget {
  const _EmptyHint({required this.icon, required this.title, this.detail});

  final IconData icon;
  final String title;
  final String? detail;

  @override
  Widget build(BuildContext context) {
    return Center(
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 18),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(icon, size: 22, color: LunacColors.textMuted),
            const SizedBox(height: 8),
            Text(
              title,
              textAlign: TextAlign.center,
              style: TextStyle(color: LunacColors.textDim, fontSize: 12),
            ),
            if (detail != null) ...[
              const SizedBox(height: 4),
              Text(
                detail!,
                textAlign: TextAlign.center,
                style: TextStyle(
                  color: LunacColors.textMuted,
                  fontSize: 10,
                  height: 1.45,
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

