// 插件独立窗口的 Dart 入口（runner 的第三个 Flutter engine）。
//
// 窗口由原生 `windows/runner/plugin_window.cpp` 创建（无边框、可缩放、最多两个）；
// 这里按宿主下发的插件 id 渲染对应的面板 —— 面板本身与主页面共用，不复制一份。
//
// 与 v1 的对应关系：v1 这些插件是独立 WebView 窗（`plugin-window.ts`），窗内画插件
// 自己的界面；v2 用同一套原生面板填充整个窗口，关窗 = 点面板标题栏的返回或 Esc。
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'platform/appearance.dart';
import 'platform/host_log.dart';
import 'platform/music.dart';
import 'platform/plugin_teardown.dart';
import 'platform/sandbox.dart';
import 'platform/smoke.dart';
import 'search/chat_panel.dart';
import 'search/convert_panel.dart';
import 'search/music_panel.dart';
import 'search/ocr_panel.dart';
import 'search/plugin_console_panel.dart';
import 'search/proxy_panel.dart';
import 'search/sandbox_panel.dart';
import 'theme.dart';
import 'widgets/hover_reveal_button.dart';

const MethodChannel _channel = MethodChannel('lunac/plugin-window');

/// 窗口顶部用于拖拽的高度（逻辑像素）：只有在这一条里按住并移动才会拖动窗口，
/// 面板标题栏里的按钮点一下仍然照常响应（位移不足阈值时不启动拖拽）。
const double _dragStripHeight = 44;

/// 移动超过这个距离才认作「拖窗口」（逻辑像素）。
const double _dragThreshold = 6;

/// 第三个 engine 的实际入口在 `lib/main.dart`（entrypoint 必须落在根库），
/// 那边转调这里。
void runPluginWindowApp() {
  // 插件窗是独立 engine：日志与崩溃钩子必须在**每个** engine 里各装一次，
  // 否则音乐 / 桌宠窗里的未捕获异常不会有任何落盘痕迹。
  initHostLog();
  WidgetsFlutterBinding.ensureInitialized();
  installDartLogHooks();
  // 2026-11-26（CMD-024 / P1-8）：插件窗是第三个 engine，图片缓存默认同样开
  // 100MB / 1000 张 —— 一个窗口池里的引擎也算一份。压到 100 张 / 16MB。
  PaintingBinding.instance.imageCache
    ..maximumSize = 100
    ..maximumSizeBytes = 16 << 20;
  // AI 助手窗也要能打开沙箱预览窗（它跑在本引擎里，不是主引擎）。
  installSandboxWindowBridge();
  // 每个 engine 有独立的 Dart 静态区：主窗口选的主题要在各窗口自己再套一次。
  applySavedTheme();
  // 主窗设置里换主题 / 改配色后，插件窗不用重开也能跟上（v1 是同一个 WebView）。
  startAppearanceWatch();
  runApp(const PluginWindowApp());
}

class PluginWindowApp extends StatelessWidget {
  const PluginWindowApp({super.key});

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder<int>(
      valueListenable: LunacColors.paletteRevision,
      builder: (context, revision, child) => MaterialApp(
        debugShowCheckedModeBanner: false,
        theme: buildLunacTheme(),
        // 背景图只由各面板自己画（AI 对话在 ChatPanel 内部）；插件窗外壳不铺。
        home: const PluginWindowPage(),
      ),
    );
  }
}

class PluginWindowPage extends StatefulWidget {
  const PluginWindowPage({super.key});

  @override
  State<PluginWindowPage> createState() => _PluginWindowPageState();
}

class _PluginWindowPageState extends State<PluginWindowPage> {
  String _id = '';
  String _title = '';
  List<String> _files = const [];
  String _query = '';
  bool _initialized = false;

  /// 会话代号：原生侧「关窗不销毁引擎」（CMD-022），同一个 Dart 桩会被多次 init。
  /// 每收到一次 `init` 就 +1，并把它拼进面板的 Key —— 这样复用同一个引擎时
  /// 面板 State 一定会重新挂载，不会带着上一次的播放器 / 定时器 / 查询词。
  int _sessionEpoch = 0;

  /// 拖拽起点（局部坐标）；null = 当前没有按在拖拽条上。
  Offset? _dragOrigin;

  /// 置顶状态（面板标题栏的 pin 按钮）。
  bool _pinned = false;

  /// 预览窗（沙箱盘）是否开着：它一关就把 AI 窗「回弹」回打开前的矩形。
  /// 原生侧销毁回调也会做一次，这里是独立兜底（0.8 秒一轮，开销可忽略）。
  bool _previewWasOpen = false;
  Timer? _previewWatch;

  @override
  void initState() {
    super.initState();
    _channel.setMethodCallHandler(_onCall);
    // 宿主先把窗口建好（第一帧前隐藏），收到 ready 才下发 init。
    unawaited(_channel.invokeMethod<void>('ready'));
    _startPreviewWatch();
  }

  /// 预览探针（0.8 秒一轮）。池化时会停掉，重新上线由 `init` 再拉起来。
  void _startPreviewWatch() {
    _previewWatch?.cancel();
    _previewWatch = Timer.periodic(
      const Duration(milliseconds: 800),
      (_) => unawaited(_watchPreviewWindow()),
    );
  }

  @override
  void dispose() {
    _previewWatch?.cancel();
    _channel.setMethodCallHandler(null);
    // 引擎可能被池化后用给别的插件：本窗口的图片缓存留着没有意义（而且它
    // 是池化期间唯一还在涨的内存）。
    PaintingBinding.instance.imageCache.clear();
    super.dispose();
  }

  Future<void> _watchPreviewWindow() async {
    if (_id != 'chat') {
      return;
    }
    try {
      final open = await _channel.invokeMethod<bool>('sandboxOpen') ?? false;
      if (_previewWasOpen && !open) {
        // 预览窗刚关：让原生把 AI 窗复原到打开预览前的矩形。
        await _channel.invokeMethod<void>('restoreChat');
      }
      _previewWasOpen = open;
    } on MissingPluginException {
      // 无宿主（单测）：停掉探针。
      _previewWatch?.cancel();
    }
  }

  Future<void> _onCall(MethodCall call) async {
    if (call.method == 'closeRequested') {
      // 原生同一时刻可能连发两次（X + 兜底定时器）：已经在关就不再叠一遍。
      if (_closing) {
        return;
      }
      hostLogInfo('[plugin-window] closeRequested id=$_id');
      // 用户用 Alt+F4 / 任务栏关窗：原生先问我们，卸载完面板再把窗口收进池子。
      unawaited(_close());
      return;
    }
    // Bug 5：窗口已经开着，原生带**新的** query 又来了一次（多插件控制台从
    // 插件 A 切到插件 B）。不重建引擎，只换 payload 并 +1 sessionEpoch，
    // 让面板树按 ValueKey 重建（面板的 dispose 会先跑完）。
    if (call.method == 'updateQuery') {
      final args = call.arguments;
      if (args is! List || args.length < 2 || args[1] is! String) {
        return;
      }
      if (!mounted) {
        return;
      }
      final next = args[1] as String;
      setState(() {
        _sessionEpoch += 1;
        _query = next;
      });
      return;
    }
    if (call.method != 'init') {
      return;
    }
    final args = call.arguments;
    if (args is! List || args.length < 2) {
      return;
    }
    final files = args.length > 2 && args[2] is List
        ? [for (final item in args[2] as List) if (item is String) item]
        : const <String>[];
    final query = args.length > 3 && args[3] is String ? args[3] as String : '';
    setState(() {
      // 池化复用：每次 init 都是新会话，把上一次的收尾状态全部复位。
      _sessionEpoch += 1;
      _closing = false;
      _pinned = false;
      _previewWasOpen = false;
      _id = args[0] is String ? args[0] as String : '';
      _title = args[1] is String ? args[1] as String : '';
      _files = files;
      _query = query;
      _initialized = true;
    });
    // 2026-11-26（CMD-024 / P1-8）：池化时按下了暂停，重新上线必须恢复 ——
    // 主题轮询与预览探针都要接着跑，否则换主题后这个窗口会停在旧配色上。
    resumeAppearanceWatch();
    _startPreviewWatch();
  }

  /// 正在关闭：先卸载面板树（各面板在 `dispose` 里取消定时器），再让原生销毁窗口。
  bool _closing = false;

  /// 关闭窗口。
  ///
  /// 2026-11-20（release 闪退取证）：原生侧在 `WM_DESTROY` 里直接析构这个窗口的
  /// FlutterEngine，Dart 的 `State.dispose` 不一定会被调度 —— 定时器还活着时销毁
  /// Dart VM，会在事件派发线程上读到已释放的 isolate 状态（dump 里就是
  /// `MessageHandler::HandleMessages` → `EventHandlerImplementation::SendData` →
  /// `dart::Object::HandleImpl` 的非法读）。所以先切到空树让 `dispose` 跑完，
  /// 再走原生关闭。
  Future<void> _close() async {
    if (_closing) {
      return;
    }
    if (mounted && _initialized) {
      // 先让当前按键事件派发完（在 KeyEvent 回调里卸载带焦点的面板会让
      // focus_manager 迭代中被改 —— 日志里那条 `Concurrent modification`）。
      await Future<void>.delayed(Duration.zero);
      if (!mounted) {
        return;
      }
      setState(() => _closing = true);
      // 2026-11-26（CMD-024 / P1-8）：池化窗口看不见，主题轮询与预览探针在这段
      // 时间里是纯空转（每秒读一次配置 / 每次一次原生查询），暂停掉。
      pauseAppearanceWatch();
      _previewWatch?.cancel();
      // 面板树即将卸载，它占的图片缓存也一并吐出来（池化引擎最容易被忽视的一块）。
      PaintingBinding.instance.imageCache.clear();
      // 等这一帧真正把面板卸载（dispose 里才会登记收工任务）；窗口被挂起时
      // 不无限等，交给下面的 40ms 与原生 12s 兜底。
      await WidgetsBinding.instance.endOfFrame.timeout(
        const Duration(milliseconds: 500),
        onTimeout: () {},
      );
      await Future<void>.delayed(const Duration(milliseconds: 40));
    }
    // 面板 dispose 后仍有收尾活（音乐解码 / 转换任务 / 安装）：等它们完成再让
    // 原生拆引擎。引擎带着在跑的 isolate 被销毁会是非法内存访问（闪退）。
    final quiesced = await awaitPluginTeardown();
    hostLogInfo(
      '[plugin-window] teardown id=$_id quiesced=$quiesced',
    );
    try {
      await _channel.invokeMethod<void>('close');
    } on MissingPluginException {
      // 无宿主（单测）：窗口本来就不存在。
    }
  }

  Future<void> _minimize() async {
    try {
      await _channel.invokeMethod<void>('minimize');
    } on MissingPluginException {
      // 无宿主（单测）：忽略。
    }
  }

  Future<void> _togglePin() async {
    final next = !_pinned;
    try {
      final applied = await _channel.invokeMethod<bool>('pin', next);
      if (!mounted) {
        return;
      }
      setState(() => _pinned = applied ?? next);
    } on MissingPluginException {
      if (mounted) {
        setState(() => _pinned = next);
      }
    }
  }

  void _onPointerDown(PointerDownEvent event) {
    _dragOrigin = event.localPosition.dy <= _dragStripHeight
        ? event.localPosition
        : null;
  }

  void _onPointerMove(PointerMoveEvent event) {
    final origin = _dragOrigin;
    if (origin == null) {
      return;
    }
    if ((event.localPosition - origin).distance < _dragThreshold) {
      return;
    }
    _dragOrigin = null;
    unawaited(_channel.invokeMethod<void>('drag'));
  }

  void _onPointerEnd(PointerEvent event) {
    _dragOrigin = null;
  }

  /// 边缘缩放：无边框窗口没有系统缩放边框（Flutter 的 view 子窗又铺满客户区，
  /// 父窗收不到 WM_NCHITTEST），所以由面板自己在四周放 6px 手势条，
  /// 同时给出缩放光标；真正的改尺寸在原生侧（按全局光标位置算）。
  Future<void> _resizeStart(String hit) async {
    try {
      await _channel.invokeMethod<bool>('resizeStart', hit);
    } on MissingPluginException {
      // 无宿主（单测）：窗口本来就不存在。
    }
  }

  Future<void> _resizeUpdate() async {
    try {
      await _channel.invokeMethod<void>('resizeUpdate');
    } on MissingPluginException {
      // 同上。
    }
  }

  Future<void> _resizeEnd() async {
    try {
      await _channel.invokeMethod<void>('resizeEnd');
    } on MissingPluginException {
      // 同上。
    }
  }

  Widget _buildResizeHandles() {
    const double thickness = 6;
    Widget handle(
      String hit,
      MouseCursor cursor, {
      double? left,
      double? top,
      double? right,
      double? bottom,
      double? width,
      double? height,
    }) {
      return Positioned(
        left: left,
        top: top,
        right: right,
        bottom: bottom,
        width: width,
        height: height,
        child: MouseRegion(
          cursor: cursor,
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onPanStart: (_) => unawaited(_resizeStart(hit)),
            onPanUpdate: (_) => unawaited(_resizeUpdate()),
            onPanEnd: (_) => unawaited(_resizeEnd()),
            onPanCancel: () => unawaited(_resizeEnd()),
          ),
        ),
      );
    }

    return Stack(
      children: [
        handle(
          'left',
          SystemMouseCursors.resizeLeftRight,
          left: 0,
          top: thickness,
          bottom: thickness,
          width: thickness,
        ),
        handle(
          'right',
          SystemMouseCursors.resizeLeftRight,
          right: 0,
          top: thickness,
          bottom: thickness,
          width: thickness,
        ),
        handle(
          'top',
          SystemMouseCursors.resizeUpDown,
          left: thickness,
          right: thickness,
          top: 0,
          height: thickness,
        ),
        handle(
          'bottom',
          SystemMouseCursors.resizeUpDown,
          left: thickness,
          right: thickness,
          bottom: 0,
          height: thickness,
        ),
        handle(
          'topLeft',
          SystemMouseCursors.resizeUpLeftDownRight,
          left: 0,
          top: 0,
          width: thickness,
          height: thickness,
        ),
        handle(
          'topRight',
          SystemMouseCursors.resizeUpRightDownLeft,
          right: 0,
          top: 0,
          width: thickness,
          height: thickness,
        ),
        handle(
          'bottomLeft',
          SystemMouseCursors.resizeUpRightDownLeft,
          left: 0,
          bottom: 0,
          width: thickness,
          height: thickness,
        ),
        handle(
          'bottomRight',
          SystemMouseCursors.resizeUpLeftDownRight,
          right: 0,
          bottom: 0,
          width: thickness,
          height: thickness,
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      // 预览窗自己画面板底色（窗口背景透明），这样「拉开」动画才看得到；
      // 其它插件窗仍是整块不透明底色。
      backgroundColor: _id == 'sandbox'
          ? Colors.transparent
          : LunacColors.surface,
      body: Stack(
        fit: StackFit.expand,
        children: [
          Listener(
            onPointerDown: _onPointerDown,
            onPointerMove: _onPointerMove,
            onPointerUp: _onPointerEnd,
            onPointerCancel: _onPointerEnd,
            // 每次 init 换一次 Key：池化复用的引擎里，面板 State 必须重新创建
            // （否则会带着上一次会话的定时器 / 播放器 / 附件）。
            child: _initialized
                ? KeyedSubtree(
                    key: ValueKey('plugin-$_id-$_sessionEpoch'),
                    child: _buildPanel(),
                  )
                : const SizedBox.expand(),
          ),
          // 四周 6px 缩放条（含光标提示），压在内容之上。
          _buildResizeHandles(),
        ],
      ),
    );
  }

  /// 「置顶 / 最小化 / 关闭」三连。
  ///
  /// 2026-11-20（用户口径）：**不再**在对焦 / hover 时弹出一行标题栏 —— 三个键直接
  /// 替换各面板标题栏里原来的「返回」（面板照旧自己画标题）。拖动仍从顶部 44px 条开始
  /// （见 `_onPointerDown`），点按钮不受影响。
  Widget _buildWindowControls() {
    return LunacPluginWindowControls(
      pinned: _pinned,
      onTogglePin: () => unawaited(_togglePin()),
      onMinimize: () => unawaited(_minimize()),
      onClose: () => unawaited(_close()),
    );
  }

  Widget _buildPanel() {
    if (_closing) {
      // 面板已卸载：等原生销毁窗口（见 _close 的注释）。
      return const SizedBox.shrink();
    }
    switch (_id) {
      case 'chat':
        return ChatPanel(
          onClose: _close,
          initialAttachments: _files,
          initialQuery: _query,
          // v1：聊天窗只有一个标题栏（`#detached-header`）—— 标题 + 置顶 / 最小化 / 关闭。
          title: _title.isEmpty ? 'AI 助手' : _title,
          windowControls: _buildWindowControls(),
        );
      case 'music':
        // 冒烟构建（--dart-define=LUNAC_SMOKE）自动喂一首歌并自动关窗：
        // 用来复现「播放中关插件」的原生收尾路径。正式包这两个值恒为 false/null。
        final smoke = kSmokeMode && kSmokeMusicFile.isNotEmpty;
        return MusicPanel(
          onClose: _close,
          windowControls: _buildWindowControls(),
          loadLibrary: smoke
              ? () async => MusicLibrary(
                  tracks: [
                    MusicTrack(
                      path: kSmokeMusicFile,
                      title: '冒烟测试音轨',
                      artist: 'Lunac',
                      album: '',
                      durationMs: 0,
                      cover: '',
                    ),
                  ],
                  roots: const [],
                )
              : null,
          autoPlayFirst: smoke,
          autoCloseAfter: smoke
              ? Duration(seconds: kSmokeCloseSeconds)
              : null,
          smokeMiniSeconds: smoke ? kSmokeMiniSeconds : 0,
        );
      case 'proxy':
        return ProxyPanel(onClose: _close, windowControls: _buildWindowControls());
      case 'convert':
        return ConvertPanel(
          onClose: _close,
          attachments: _files,
          windowControls: _buildWindowControls(),
        );
      case 'ocr':
        return OcrPanel(
          onClose: _close,
          attachments: _files,
          windowControls: _buildWindowControls(),
        );
      case 'sandbox':
        return SandboxPanel(
          onClose: _close,
          windowControls: _buildWindowControls(),
        );
      case 'plugin-console':
        // `_query` 由设置页「运行时」按钮带进来（插件 id）；空串时如实说明。
        // ValueKey 钉在 pluginId 上：换插件时旧面板必须真的 dispose（停进程、摘轮询），
        // 只改字段会让上一次的轮询打到新插件上。
        return PluginConsolePanel(
          key: ValueKey('plugin-console-${_query.trim()}'),
          onClose: _close,
          pluginId: _query.trim(),
          windowControls: _buildWindowControls(),
        );
      default:
        // 宿主只会开已知 id（`kPluginWindowSpecs`）；走到这里说明两边版本不匹配，
        // 如实说明而不是画一块空白。
        return Center(
          child: Text(
            '未知插件窗口：${_title.isEmpty ? _id : _title}',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 13),
          ),
        );
    }
  }
}

/// 独立窗右上角的「置顶 / 最小化 / 关闭」三连。
///
/// 口径（CMD-105）：三个键统一换成 `HoverRevealActionButton` —— 静默态各占
/// 28x30 只露图标，悬停时从左中点描边并平滑让出「置顶 / 最小化 / 关闭」文字。
/// 不再固定 120px 总宽：悬停展开会让整条按需变宽，标题栏的 `Expanded` 标题
/// 自动让位。置顶生效时保持淡强调底 + 强调色图标，关闭键悬停仍是语义红。
///
/// CMD-109：键与键之间统一 4px（与 AI 助手标题栏 `SizedBox(width: 4)` 同口径），
/// 所有宿主插件窗（chat / music / proxy / convert / ocr / pet / plugin-console /
/// sandbox）共用这一份，靠右对齐由宿主标题栏的尾部位置决定。
class LunacPluginWindowControls extends StatelessWidget {
  const LunacPluginWindowControls({
    super.key,
    required this.pinned,
    required this.onTogglePin,
    required this.onMinimize,
    required this.onClose,
  });

  final bool pinned;
  final VoidCallback onTogglePin;
  final VoidCallback onMinimize;
  final VoidCallback onClose;

  /// 控制栏高度（按钮同高，垂直居中于标题栏）。
  static const double barHeight = 30;

  @override
  Widget build(BuildContext context) {
    return SizedBox(
      height: barHeight,
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          HoverRevealActionButton(
            key: const ValueKey('plugin-window-pin'),
            icon: pinned ? Icons.push_pin : Icons.push_pin_outlined,
            label: '置顶',
            tooltip: pinned ? '取消置顶' : '置顶',
            active: pinned,
            iconColor: pinned ? LunacColors.accent : null,
            labelColor: pinned ? LunacColors.accent : null,
            height: barHeight,
            onPressed: onTogglePin,
          ),
          const SizedBox(width: 4),
          HoverRevealActionButton(
            key: const ValueKey('plugin-window-minimize'),
            icon: Icons.horizontal_rule,
            label: '最小化',
            tooltip: '最小化',
            height: barHeight,
            onPressed: onMinimize,
          ),
          const SizedBox(width: 4),
          HoverRevealActionButton(
            key: const ValueKey('plugin-window-close'),
            icon: Icons.close,
            label: '关闭',
            tooltip: '关闭',
            height: barHeight,
            hoverIconColor: LunacColors.danger,
            hoverLabelColor: LunacColors.danger,
            onPressed: onClose,
          ),
        ],
      ),
    );
  }
}
