part of 'sandbox_panel.dart';

// 本文件是 `sandbox_panel.dart` 的 part：`theme.dart` / `LunacButton` /
// `lunacInputDecoration` 都从宿主文件的那批 import 进来。

/// 后台 ComputerUse 会话的**实时画布**（CMD-042）。
///
/// 只读预览：agent 在无头浏览器里操作页面，这里每 350ms 取一次清单，帧序号
/// （`frameSeq` / `updatedAtMs`）前进了才重新读 JPEG 字节。三个回调都可注入 ——
/// 单测不该碰 FFI、也不该每 350ms 读一次磁盘。
///
/// 接管（`takeover == true`）时画布才把鼠标事件翻译成视口坐标发给无头浏览器；
/// **没接管就绝不发** —— 否则用户在预览里随手一点，代理正在填的表单就被改了。
class ComputerUseCanvas extends StatefulWidget {
  const ComputerUseCanvas({
    super.key,
    required this.sessionId,
    this.onClosed,
    this.loadFrame,
    this.sendControl,
    this.readFrameBytes,
    this.pollInterval = const Duration(milliseconds: 350),
  });

  final String sessionId;

  /// 「销毁沙箱」成功后回调（预览窗据此关掉这个标签）。
  final VoidCallback? onClosed;

  /// 取快照。默认走 `loadComputerUseFrame`（FFI）。
  final ComputerUseSession? Function(String sessionId)? loadFrame;

  /// 发一次控制（`{'action': ...}`）。默认走 `sendComputerUseControl`。
  final bool Function(String sessionId, Map<String, Object?> payload)?
      sendControl;

  /// 读 JPEG 字节。默认走 `readComputerUseFrameBytes`（异步文件 IO）。
  final Future<List<int>?> Function(String path)? readFrameBytes;

  final Duration pollInterval;

  @override
  State<ComputerUseCanvas> createState() => ComputerUseCanvasState();
}

class ComputerUseCanvasState extends State<ComputerUseCanvas> {
  ComputerUseSession? _session;
  Uint8List? _frame;
  Timer? _timer;
  bool _loadingFrame = false;

  /// 上一次真正读到字节的「帧坐标」：`frameSeq:updatedAtMs`。
  /// 相同就**不重读** —— gapless 显示靠的正是「同一个 key 复用同一份字节」。
  String _frameKey = '';
  final TextEditingController _text = TextEditingController();

  @override
  void initState() {
    super.initState();
    _refresh();
    _timer = Timer.periodic(widget.pollInterval, (_) => _refresh());
  }

  @override
  void dispose() {
    _timer?.cancel();
    _text.dispose();
    super.dispose();
  }

  ComputerUseSession? Function(String) get _loadFrame =>
      widget.loadFrame ?? loadComputerUseFrame;

  bool Function(String, Map<String, Object?>) get _sendControl =>
      widget.sendControl ?? sendComputerUseControl;

  Future<List<int>?> Function(String) get _readBytes =>
      widget.readFrameBytes ?? readComputerUseFrameBytes;

  void _refresh() {
    final next = _loadFrame(widget.sessionId);
    if (next == null || !mounted) {
      return;
    }
    setState(() => _session = next);
    final path = next.framePath;
    if (path == null || path.isEmpty) {
      return;
    }
    final key = '${next.frameSeq}:${next.updatedAtMs}';
    if (key == _frameKey) {
      return;
    }
    _frameKey = key;
    unawaited(_reloadBytes(path));
  }

  Future<void> _reloadBytes(String path) async {
    if (_loadingFrame) {
      return;
    }
    _loadingFrame = true;
    try {
      final bytes = await _readBytes(path);
      if (!mounted || bytes == null || bytes.isEmpty) {
        return;
      }
      setState(() => _frame = Uint8List.fromList(bytes));
    } finally {
      _loadingFrame = false;
    }
  }

  /// 渲染区 → 视口坐标。`takeover == false` ⇒ 恒 `null`（调用方据此不发事件）。
  ({int x, int y})? viewportPoint(Offset local, Size rendered) {
    final session = _session;
    if (session == null || !session.takeover) {
      return null;
    }
    if (rendered.width <= 0 || rendered.height <= 0) {
      return null;
    }
    if (session.width <= 0 || session.height <= 0) {
      return null;
    }
    // 图片按 `BoxFit.contain` 缩放：两侧可能有留白，必须**排除**黑边再换算，
    // 否则画面中央点一下会落到右上（经典坐标映射 bug）。
    final scale = math.min(
      rendered.width / session.width,
      rendered.height / session.height,
    );
    final drawWidth = session.width * scale;
    final drawHeight = session.height * scale;
    final left = (rendered.width - drawWidth) / 2;
    final top = (rendered.height - drawHeight) / 2;
    final px = (local.dx - left) / scale;
    final py = (local.dy - top) / scale;
    if (px < 0 || py < 0 || px > session.width || py > session.height) {
      return null;
    }
    return (x: px.round(), y: py.round());
  }

  void _onTapUp(TapUpDetails details, Size rendered) {
    final point = viewportPoint(details.localPosition, rendered);
    if (point == null) {
      return;
    }
    _sendControl(widget.sessionId, {
      'action': 'click',
      'x': point.x,
      'y': point.y,
      'button': 'left',
    });
  }

  void _onScroll(PointerScrollEvent event, Size rendered) {
    final session = _session;
    if (session == null || !session.takeover) {
      return;
    }
    final point = viewportPoint(event.localPosition, rendered);
    _sendControl(widget.sessionId, <String, Object?>{
      'action': 'scroll',
      'delta_x': event.scrollDelta.dx.round(),
      'delta_y': event.scrollDelta.dy.round(),
      'x': ?point?.x,
      'y': ?point?.y,
    });
  }

  void _patch({bool? paused, bool? takeover, String? status}) {
    final session = _session;
    if (session == null) {
      return;
    }
    setState(() {
      _session = session.copyWith(
        paused: paused,
        takeover: takeover,
        status: status,
      );
    });
  }

  void _togglePause() {
    final session = _session;
    if (session == null) {
      return;
    }
    if (session.paused) {
      if (_sendControl(widget.sessionId, const {'action': 'resume'})) {
        _patch(paused: false);
      }
      return;
    }
    if (_sendControl(widget.sessionId, const {'action': 'pause'})) {
      _patch(paused: true);
    }
  }

  void _toggleTakeover() {
    final session = _session;
    if (session == null) {
      return;
    }
    final release = session.takeover;
    final ok = _sendControl(widget.sessionId, {
      'action': release ? 'release' : 'takeover',
    });
    if (ok) {
      _patch(takeover: !release);
    }
  }

  void _close() {
    _sendControl(widget.sessionId, const {'action': 'close'});
    _patch(status: 'closed');
    widget.onClosed?.call();
  }

  void _submitText() {
    final text = _text.text;
    if (text.isEmpty) {
      return;
    }
    if (_sendControl(widget.sessionId, {'action': 'type', 'text': text})) {
      _text.clear();
    }
  }

  void _sendKey(String key) {
    _sendControl(widget.sessionId, {'action': 'key', 'key': key});
  }

  @override
  Widget build(BuildContext context) {
    final session = _session;
    if (session == null) {
      return Center(
        child: Text(
          '等待计算机使用会话的帧…',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _buildStatusBar(session),
        Expanded(
          child: LayoutBuilder(
            builder: (context, constraints) {
              final rendered = Size(
                constraints.maxWidth,
                constraints.maxHeight,
              );
              return Listener(
                key: const ValueKey('cu-surface'),
                onPointerSignal: (event) {
                  if (event is PointerScrollEvent) {
                    _onScroll(event, rendered);
                  }
                },
                child: GestureDetector(
                  key: const ValueKey('cu-frame'),
                  behavior: HitTestBehavior.opaque,
                  onTapUp: (details) => _onTapUp(details, rendered),
                  child: _buildFrame(session, rendered),
                ),
              );
            },
          ),
        ),
        if (session.takeover) _buildInputRow(),
        _buildControlBar(session),
      ],
    );
  }

  Widget _buildStatusBar(ComputerUseSession session) {
    final dot = !session.isLive
        ? LunacColors.textMuted
        : (session.takeover || session.paused)
        ? LunacColors.warning
        : LunacColors.success;
    final label = session.title.isNotEmpty ? session.title : session.url;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border(bottom: BorderSide(color: LunacColors.border)),
      ),
      child: Row(
        children: [
          Container(
            width: 7,
            height: 7,
            decoration: BoxDecoration(color: dot, shape: BoxShape.circle),
          ),
          const SizedBox(width: 6),
          Text(
            session.statusLabel,
            style: TextStyle(
              color: dot,
              fontSize: 11,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Tooltip(
              message: label.isEmpty ? session.sessionId : label,
              child: Text(
                label.isEmpty ? session.sessionId : label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(color: LunacColors.textDim, fontSize: 11),
              ),
            ),
          ),
          if (session.lastAction.isNotEmpty) ...[
            const SizedBox(width: 8),
            Text(
              session.lastAction,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildFrame(ComputerUseSession session, Size rendered) {
    final frame = _frame;
    if (frame == null) {
      return Center(
        child: Text(
          '等待画面…',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    }
    final size = _fitSize(session, rendered);
    return Stack(
      alignment: Alignment.center,
      children: [
        Center(
          child: Image.memory(
            frame,
            gaplessPlayback: true,
            fit: BoxFit.contain,
            width: rendered.width,
            height: rendered.height,
            filterQuality: FilterQuality.low,
          ),
        ),
        if (session.hasCursor && size != null)
          Positioned(
            left:
                (rendered.width - size.width) / 2 +
                session.scaledCursorX(size.width) -
                11,
            top:
                (rendered.height - size.height) / 2 +
                session.scaledCursorY(size.height) -
                11,
            child: IgnorePointer(
              child: Container(
                width: 22,
                height: 22,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  border: Border.all(color: LunacColors.accent, width: 1.5),
                ),
              ),
            ),
          ),
      ],
    );
  }

  /// `BoxFit.contain` 之后图真正占的尺寸（光标环与坐标映射共用这一个换算）。
  Size? _fitSize(ComputerUseSession session, Size rendered) {
    if (session.width <= 0 || session.height <= 0) {
      return null;
    }
    final scale = math.min(
      rendered.width / session.width,
      rendered.height / session.height,
    );
    return Size(session.width * scale, session.height * scale);
  }

  Widget _buildInputRow() {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
      decoration: BoxDecoration(
        border: Border(top: BorderSide(color: LunacColors.divider)),
      ),
      child: Row(
        children: [
          Expanded(
            child: SizedBox(
              height: 30,
              child: TextField(
                key: const ValueKey('cu-takeover-input'),
                controller: _text,
                style: TextStyle(color: LunacColors.text, fontSize: 12),
                decoration: lunacInputDecoration(hintText: '直接输入到无头浏览器'),
                onSubmitted: (_) => _submitText(),
              ),
            ),
          ),
          const SizedBox(width: 6),
          LunacButton(label: '发送输入', compact: true, onPressed: _submitText),
          const SizedBox(width: 6),
          LunacButton(
            label: '回车',
            compact: true,
            onPressed: () => _sendKey('Enter'),
          ),
          const SizedBox(width: 6),
          LunacButton(
            label: '退格',
            compact: true,
            onPressed: () => _sendKey('Backspace'),
          ),
        ],
      ),
    );
  }

  Widget _buildControlBar(ComputerUseSession session) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border(top: BorderSide(color: LunacColors.border)),
      ),
      child: Row(
        children: [
          LunacButton(
            label: session.paused ? '继续代理' : '暂停代理',
            compact: true,
            onPressed: session.isLive ? _togglePause : null,
          ),
          const SizedBox(width: 8),
          LunacButton(
            label: session.takeover ? '交回代理' : '人工接管',
            compact: true,
            onPressed: session.isLive ? _toggleTakeover : null,
          ),
          const Spacer(),
          LunacButton(
            label: '销毁沙箱',
            compact: true,
            tone: LunacButtonTone.danger,
            onPressed: _close,
          ),
        ],
      ),
    );
  }
}
