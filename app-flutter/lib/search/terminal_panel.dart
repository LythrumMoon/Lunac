// 预览区终端标签（用户 2026-11-15：预览区做成「小 VSCode」，要一个终端）。
//
// 数据层在 `platform/sandbox.dart` 的会话级入口（Rust `terminal.rs`）：优先 ConPTY
// 真伪终端，系统不支持时降级成 `cmd.exe /Q /K` 的管道模式。CMD-070B 起这里支持
// **多标签**：每个标签一个独立 ConPTY 会话（最多 8 个，Rust 侧约束），`+` 新开、
// 点标签切换、`×` 关闭；清屏 / 重启只作用于当前标签。
//
// 本文件只做三件事：
//   1. 每 120 ms 把所有会话的缓冲取回来（切标签时不必等待）；
//   2. 把键盘输入写回当前会话（ConPTY 档画面本身就是输入区：逐键直写、Enter 立即
//      执行；中文走一条零装饰的行内 `TextInputClient`，不画底部输入条。管道档没有
//      PTY，仍在底部输入行里攒到 Enter 整行发）；
//   3. 画标签栏与当前会话画面。
//
// 画面用 `parseAnsi` 回放（与对话工具卡的 xterm 等价物同一份实现）。
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../platform/plugin_kv.dart';
import '../platform/sandbox.dart';
import '../platform/terminal.dart' show TerminalChunk, TerminalStart;
import '../theme.dart';
import '../widgets/lunac_controls.dart';
import 'ansi.dart';

/// 回放缓冲上限（字符）：超出后只保留最近的尾部。
const int _maxBufferChars = 120000;
const int _keepBufferChars = 90000;

/// 一个终端标签的会话状态（画面 + 输入 + 焦点都独立）。
class _TermSession {
  _TermSession({
    required this.id,
    required this.title,
    required this.shell,
    this.cwd,
  });

  final String id;
  String title;
  final String shell;
  String? cwd;
  String raw = '';
  String mode = '';
  String warning = '';
  String error = '';
  bool alive = false;
  bool focused = false;

  /// 管道档 / 中文输入行的行编辑缓冲（ConPTY 档物理键盘仍直接写回）。
  final TextEditingController line = TextEditingController();
  final ScrollController scroll = ScrollController();
  final FocusNode focus = FocusNode();

  bool get pipe => mode == 'pipes';

  void dispose() {
    line.dispose();
    scroll.dispose();
    focus.dispose();
  }
}

/// ConPTY 档的零装饰行内输入桥（CMD-074）。
///
/// 终端画面本身就是输入区：聚焦时用 `TextInput.attach` 建一条平台文本输入连接，
/// 上屏的字符直接写进 PTY，因而中文 / 输入法合成不依赖任何可见输入框。
/// 合成中（拼音还没上屏）只记住编辑值，不往 PTY 写，避免把拼音当命令执行。
class _InlineTextClient with TextInputClient {
  _InlineTextClient({required this.onText, required this.onEnter});

  /// 上屏文本（已归一化成终端换行 `\r`）。
  final void Function(String text) onText;

  /// Enter（或输入法「发送」动作）：执行当前命令行。
  final VoidCallback onEnter;

  /// 由 [TerminalViewState] 在 attach 时塞进来，用于把平台侧编辑值清空。
  TextInputConnection? connection;

  TextEditingValue _value = TextEditingValue.empty;

  /// 输入法是否正在合成（拼音还没有上屏）。
  bool get composing => _value.composing.isValid && !_value.composing.isCollapsed;

  @override
  TextEditingValue? get currentTextEditingValue => _value;

  @override
  AutofillScope? get currentAutofillScope => null;

  @override
  void updateEditingValue(TextEditingValue value) {
    if (value.composing.isValid && !value.composing.isCollapsed) {
      _value = value;
      return;
    }
    final previous = _value.text;
    var text = value.text;
    // 正常逐键 / 上屏都是「在已清空的编辑值后面追加」；整段替换时按整段算。
    if (previous.isNotEmpty && text.startsWith(previous)) {
      text = text.substring(previous.length);
    }
    _value = TextEditingValue.empty;
    // 平台侧跟着清空：下一次按键从空串开始，不会把上一屏的字重复写一次。
    connection?.setEditingState(TextEditingValue.empty);
    if (text.isEmpty) {
      return;
    }
    onText(text.replaceAll('\r\n', '\r').replaceAll('\n', '\r'));
  }

  @override
  void performAction(TextInputAction action) {
    if (action == TextInputAction.newline ||
        action == TextInputAction.done ||
        action == TextInputAction.go ||
        action == TextInputAction.send) {
      onEnter();
    }
  }

  @override
  void performPrivateCommand(String action, Map<String, dynamic> data) {}

  @override
  void updateFloatingCursor(RawFloatingCursorPoint point) {}

  @override
  void showAutocorrectionPromptRect(int start, int end) {}

  @override
  void connectionClosed() {
    connection = null;
    _value = TextEditingValue.empty;
  }
}

class TerminalView extends StatefulWidget {
  const TerminalView({
    super.key,
    this.cwd,
    this.initialShell = 'powershell',
    this.startTerminal,
    this.readTerminal,
    this.writeTerminal,
    this.stopTerminal,
    this.startSession,
    this.startSessionWithShell,
    this.readSession,
    this.writeSession,
    this.stopSession,
    this.loadPref,
    this.savePref,
    this.pollInterval = const Duration(milliseconds: 120),
  });

  /// 新标签的工作目录（预览根 / 当前工作区）。
  final String? cwd;

  /// 首个标签使用的 shell（`powershell` / `cmd`）。
  final String initialShell;

  /// 旧单会话语义的数据源（测试注入；保留兼容）。
  final TerminalStart Function()? startTerminal;
  final TerminalChunk Function()? readTerminal;
  final bool Function(String data)? writeTerminal;
  final void Function()? stopTerminal;

  /// 会话级数据源（测试注入；默认走 `platform/sandbox.dart`）。
  final TerminalSessionStart Function(String id, String? cwd)? startSession;

  /// 带 shell 选择的会话级数据源（CMD-073）。
  final TerminalSessionStart Function(String id, String? cwd, String shell)?
  startSessionWithShell;
  final TerminalSessionChunk Function(String id)? readSession;
  final bool Function(String id, String data)? writeSession;
  final bool Function(String id)? stopSession;

  /// 默认 shell 的读写注入（测试用；默认走 `plugin_kv` 的 `terminal-shell`）。
  final String? Function(String key)? loadPref;
  final void Function(String key, String value)? savePref;

  final Duration pollInterval;

  @override
  State<TerminalView> createState() => TerminalViewState();
}

class TerminalViewState extends State<TerminalView> {
  final List<_TermSession> _sessions = <_TermSession>[];
  int _active = 0;
  Timer? _poll;
  String _defaultShell = 'powershell';

  /// ConPTY 行内输入（CMD-074）：没有可见输入框，画面即输入区。
  late final _InlineTextClient _inline = _InlineTextClient(
    onText: _writeFromIme,
    onEnter: _enter,
  );
  TextInputConnection? _inlineConnection;

  /// 当前接过文本输入连接的会话（切换标签时只允许它自己断开）。
  _TermSession? _inlineSession;

  /// 同一次 Enter 可能同时走硬件键与文本输入两条通道，去重后再写回车。
  DateTime? _lastEnterAt;

  /// 最近由硬件键直接写进 PTY 的可打印 ASCII 字符（带时间戳）。
  ///
  /// ConPTY 档物理键盘与平台文本输入可能各送一次同一个字符：硬件通道已经
  /// 写过的那一个，在 `_writeFromIme` 里按「同字符 + 250ms 内」抵消一次，
  /// 既不阻塞 `event.character`，也不会双回声。
  final List<MapEntry<String, DateTime>> _recentHardwareChars = [];
  static const Duration _hardwareCharWindow = Duration(milliseconds: 250);

  _TermSession? get _current =>
      _active >= 0 && _active < _sessions.length ? _sessions[_active] : null;

  String get defaultShell => _defaultShell;

  @override
  void initState() {
    super.initState();
    _defaultShell = _normalizeShell(
      widget.loadPref?.call('terminal-shell') ?? widget.initialShell,
    );
    _addTab();
  }

  @override
  void dispose() {
    _poll?.cancel();
    // **不主动停 shell**：切标签 / 收起预览会卸载本组件，但会话是进程级的，
    // 继续在 Rust 侧缓冲输出；真正收掉它们的是预览面板自身的 dispose。
    _detachInlineInput();
    for (final session in _sessions) {
      session.dispose();
    }
    super.dispose();
  }

  String _normalizeShell(String? shell) {
    return (shell ?? '').toLowerCase() == 'cmd' ? 'cmd' : 'powershell';
  }

  // ── 数据源 ─────────────────────────────────────────────────────

  TerminalSessionStart _startSession(String id, String? cwd, String shell) {
    final withShell = widget.startSessionWithShell?.call(id, cwd, shell);
    if (withShell != null) {
      return withShell;
    }
    final injected = widget.startSession?.call(id, cwd);
    if (injected != null) {
      return injected;
    }
    final legacy = widget.startTerminal;
    if (legacy != null && id == 'default') {
      final result = legacy();
      return TerminalSessionStart(
        ok: result.ok,
        id: id,
        mode: result.mode,
        warning: result.warning,
        error: result.error,
      );
    }
    return startTerminal(id: id, cwd: cwd, shell: shell);
  }

  TerminalSessionChunk _readSession(String id) {
    final injected = widget.readSession?.call(id);
    if (injected != null) {
      return injected;
    }
    final legacy = widget.readTerminal;
    if (legacy != null && id == 'default') {
      final chunk = legacy();
      return TerminalSessionChunk(
        ok: true,
        id: id,
        data: chunk.data,
        alive: chunk.alive,
        mode: chunk.mode,
      );
    }
    return readTerminal(id: id);
  }

  bool _writeSession(String id, String data) {
    final injected = widget.writeSession?.call(id, data);
    if (injected != null) {
      return injected;
    }
    final legacy = widget.writeTerminal;
    if (legacy != null && id == 'default') {
      return legacy(data);
    }
    return writeTerminal(data, id: id);
  }

  bool _stopSession(String id) {
    final injected = widget.stopSession?.call(id);
    if (injected != null) {
      return injected;
    }
    final legacy = widget.stopTerminal;
    if (legacy != null && id == 'default') {
      legacy();
      return true;
    }
    return stopTerminal(id: id);
  }

  // ── 标签 ───────────────────────────────────────────────────────

  /// 最小未占用的正整数（删除「终端 2」后新建会重新得到「终端 2」）。
  int _nextOrdinal() {
    final used = <int>{};
    for (final session in _sessions) {
      final match = RegExp(r'^终端 (\d+)$').firstMatch(session.title);
      if (match != null) {
        final value = int.tryParse(match.group(1) ?? '');
        if (value != null && value > 0) {
          used.add(value);
        }
      }
    }
    var ordinal = 1;
    while (used.contains(ordinal)) {
      ordinal++;
    }
    return ordinal;
  }

  void _addTab({String? shell, String? cwd}) {
    final ordinal = _nextOrdinal();
    final session = _TermSession(
      id: ordinal == 1 ? 'default' : 't$ordinal',
      title: '终端 $ordinal',
      shell: _normalizeShell(shell ?? _defaultShell),
      cwd: cwd ?? widget.cwd,
    );
    _sessions.add(session);
    _active = _sessions.length - 1;
    _start(session);
  }

  /// 由预览顶栏的「终端」菜单调用：新开一个指定 shell 的标签。
  void addTerminal({String? shell, String? cwd}) {
    if (!mounted) {
      return;
    }
    setState(() => _addTab(shell: shell, cwd: cwd));
    _ensurePolling();
    _scrollToActive();
  }

  /// 清空当前标签的画面（管道档同时让 cmd 自己 cls）。
  void clearActive() {
    final session = _current;
    if (session == null) {
      return;
    }
    setState(() => _clearScreen(session));
  }

  /// 关闭全部终端标签（进程一起收掉）。
  void closeAll() {
    _detachInlineInput();
    for (final session in _sessions) {
      _stopSession(session.id);
      session.dispose();
    }
    if (!mounted) {
      _sessions.clear();
      return;
    }
    setState(() {
      _sessions.clear();
      _active = 0;
    });
    _ensurePolling();
  }

  /// 设置默认 shell（新标签用它）并落盘。
  void setDefaultShell(String shell) {
    final next = _normalizeShell(shell);
    if (next == _defaultShell) {
      return;
    }
    setState(() => _defaultShell = next);
    final save = widget.savePref;
    if (save != null) {
      save('terminal-shell', next);
    } else {
      _savePluginPref('terminal-shell', next);
    }
  }

  void _savePluginPref(String key, String value) {
    // 默认 shell 跟随预览区布局数据（`plugin_kv` 命名空间 `ai`）持久化。
    writePluginKv(id: 'ai', key: key, value: value);
  }

  void _start(_TermSession session) {
    final result = _startSession(session.id, session.cwd, session.shell);
    session
      ..error = result.ok ? '' : result.error
      ..mode = result.mode
      ..alive = result.ok
      ..warning = result.ok ? result.warning : ''
      ..raw = ''
      ..line.clear();
    _ensurePolling();
    if (!result.ok) {
      return;
    }
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && session.alive && !session.pipe) {
        session.focus.requestFocus();
      }
    });
  }

  void _ensurePolling() {
    _poll?.cancel();
    if (_sessions.every((session) => !session.alive)) {
      return;
    }
    _poll = Timer.periodic(widget.pollInterval, (_) => _read());
  }

  void _read() {
    if (!mounted) {
      return;
    }
    var touched = false;
    for (final session in _sessions) {
      final chunk = _readSession(session.id);
      if (chunk.data.isEmpty && chunk.alive == session.alive) {
        continue;
      }
      touched = true;
      session.alive = chunk.alive;
      if (chunk.mode.isNotEmpty) {
        session.mode = chunk.mode;
      }
      if (chunk.data.isNotEmpty) {
        final next = session.raw + chunk.data;
        session.raw = next.length <= _maxBufferChars
            ? next
            : next.substring(next.length - _keepBufferChars);
      }
    }
    if (!touched) {
      return;
    }
    setState(() {});
    final current = _current;
    if (current != null) {
      _scrollToBottom(current);
    }
  }

  void _scrollToBottom(_TermSession session) {
    if (!session.scroll.hasClients) {
      return;
    }
    final position = session.scroll.position;
    // 只在本来就贴着底部时跟着滚，避免用户向上翻看时被拽回。
    if (position.maxScrollExtent - position.pixels < 48) {
      position.jumpTo(position.maxScrollExtent);
    }
  }

  void _scrollToActive() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) {
        return;
      }
      final current = _current;
      if (current != null) {
        _scrollToBottom(current);
      }
    });
  }

  void _activate(int index) {
    if (index < 0 || index >= _sessions.length || index == _active) {
      return;
    }
    setState(() => _active = index);
    final session = _sessions[index];
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && session.alive && !session.pipe) {
        session.focus.requestFocus();
      }
    });
  }

  void _closeTab(int index) {
    if (index < 0 || index >= _sessions.length) {
      return;
    }
    final session = _sessions.removeAt(index);
    if (session.focused) {
      _detachInlineInput();
    }
    _stopSession(session.id);
    session.dispose();
    if (_active >= _sessions.length) {
      _active = _sessions.length - 1;
    }
    if (_active < 0) {
      _active = 0;
    }
    setState(() {});
    _ensurePolling();
  }

  bool _write(String data) {
    final session = _current;
    if (session == null) {
      return false;
    }
    return _writeSession(session.id, data);
  }

  /// 单个可打印 ASCII 字符（不含控制键 / 中文）。
  static bool _isPrintableAscii(String? text) {
    if (text == null || text.length != 1) {
      return false;
    }
    final code = text.codeUnitAt(0);
    return code >= 0x20 && code <= 0x7E;
  }

  void _rememberHardwareChar(String text) {
    final now = DateTime.now();
    _recentHardwareChars.removeWhere(
      (entry) => now.difference(entry.value) > _hardwareCharWindow,
    );
    _recentHardwareChars.add(MapEntry(text, now));
    if (_recentHardwareChars.length > 8) {
      _recentHardwareChars.removeAt(0);
    }
  }

  /// 平台文本输入通道（IME / 整段上屏）的落点。
  ///
  /// 纯 ASCII 字符若刚刚被 `_onKey` 的硬件通道写过，就抵消掉同字符的一次投递，
  /// 避免同一个按键写两遍；中文 / 多字符 IME 提交照常整体写入。
  void _writeFromIme(String text) {
    if (text.isEmpty) {
      return;
    }
    final now = DateTime.now();
    _recentHardwareChars.removeWhere(
      (entry) => now.difference(entry.value) > _hardwareCharWindow,
    );
    final buffer = StringBuffer();
    var consumed = false;
    for (final rune in text.runes) {
      final char = String.fromCharCode(rune);
      final index = _recentHardwareChars.indexWhere(
        (entry) => entry.key == char,
      );
      if (index >= 0) {
        _recentHardwareChars.removeAt(index);
        consumed = true;
        continue;
      }
      buffer.write(char);
    }
    if (consumed && buffer.isEmpty) {
      return;
    }
    if (buffer.isNotEmpty) {
      _write(buffer.toString());
    }
  }

  /// 回车执行。硬件键与文本输入两条通道可能各来一次，80ms 内只执行一次。
  void _enter() {
    final session = _current;
    if (session == null || !session.alive) {
      return;
    }
    final now = DateTime.now();
    final last = _lastEnterAt;
    if (last != null && now.difference(last) < const Duration(milliseconds: 80)) {
      return;
    }
    _lastEnterAt = now;
    _write('\r');
  }

  /// 终端画面拿到焦点：接上平台文本输入（中文 IME 走这条）。
  void _attachInlineInput(_TermSession session) {
    final existing = _inlineConnection;
    if (existing != null) {
      if (existing.attached) {
        return;
      }
      // 连接被别的输入框接管过：丢掉旧引用，重新接一条。
      _inlineConnection = null;
      _inline.connection = null;
      _inlineSession = null;
    }
    if (session.pipe || !session.alive) {
      return;
    }
    final connection = TextInput.attach(
      _inline,
      const TextInputConfiguration(
        inputType: TextInputType.multiline,
        inputAction: TextInputAction.newline,
        autocorrect: false,
        enableSuggestions: false,
        smartDashesType: SmartDashesType.disabled,
        smartQuotesType: SmartQuotesType.disabled,
        keyboardAppearance: Brightness.dark,
      ),
    );
    _inline.connection = connection;
    connection.setEditingState(TextEditingValue.empty);
    connection.show();
    _inlineConnection = connection;
    _inlineSession = session;
  }

  void _detachInlineInput([_TermSession? only]) {
    if (only != null && !identical(only, _inlineSession)) {
      return;
    }
    final connection = _inlineConnection;
    _inlineConnection = null;
    _inlineSession = null;
    _inline.connection = null;
    connection?.close();
  }

  /// 管道档的 Enter：整行发出去（Rust 侧会把这行回显进缓冲）。
  void _submitLine() {
    final session = _current;
    if (session == null || !session.alive) {
      return;
    }
    // Rust 侧会把这一行回显进缓冲（`cmd /Q` 自己不回显），界面上看得到自己敲的命令。
    _write('${session.line.text}\r\n');
    session.line.clear();
    _scrollToBottom(session);
  }

  /// 粘贴：ConPTY 逐字写回（多行按终端换行处理）。
  Future<void> _paste() async {
    final session = _current;
    if (session == null || !session.alive) {
      return;
    }
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    final text = data?.text;
    if (text == null || text.isEmpty) {
      return;
    }
    _write(text.replaceAll('\r\n', '\n').replaceAll('\n', '\r'));
  }

  /// ConPTY 档的逐键写回（方向键 / Ctrl+C / 退格都按终端语义发）。
  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    final session = _current;
    if (event is! KeyDownEvent || session == null || !session.alive) {
      return KeyEventResult.ignored;
    }
    final key = event.logicalKey;
    if (HardwareKeyboard.instance.isControlPressed) {
      if (key == LogicalKeyboardKey.keyC) {
        _write('\x03');
        return KeyEventResult.handled;
      }
      if (key == LogicalKeyboardKey.keyV) {
        unawaited(_paste());
        return KeyEventResult.handled;
      }
      return KeyEventResult.ignored;
    }
    if (key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter) {
      _enter();
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.backspace) {
      _write('\x7f');
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.tab) {
      _write('\t');
      return KeyEventResult.handled;
    }
    final escapes = <LogicalKeyboardKey, String>{
      LogicalKeyboardKey.arrowUp: '\x1b[A',
      LogicalKeyboardKey.arrowDown: '\x1b[B',
      LogicalKeyboardKey.arrowRight: '\x1b[C',
      LogicalKeyboardKey.arrowLeft: '\x1b[D',
      LogicalKeyboardKey.home: '\x1b[H',
      LogicalKeyboardKey.end: '\x1b[F',
    };
    final escape = escapes[key];
    if (escape != null) {
      _write(escape);
      return KeyEventResult.handled;
    }
    final character = event.character;
    // CMD-102：可打印 ASCII 不再依赖「连接是否接上」——输入法未在合成时
    // 硬件键直接写回 PTY（连接存在也照写）。若平台随后又通过
    // `_InlineTextClient.updateEditingValue` 投递同一个字符，
    // `_writeFromIme` 会按字符 + 时间窗抵消一次，避免双回声。
    if (!_inline.composing && _isPrintableAscii(character)) {
      _write(character!);
      _rememberHardwareChar(character);
      return KeyEventResult.handled;
    }
    // 非 ASCII 字符（含输入法直接提交的整段文字）走文本输入；没有连接时兜底。
    if (_inlineConnection == null &&
        character != null &&
        character.isNotEmpty) {
      _write(character);
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _buildToolbar(),
        Divider(height: 1, color: LunacColors.border),
        if (_current == null)
          Expanded(
            child: Center(
              child: Text(
                '没有终端会话，点右上角 + 新开一个',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
              ),
            ),
          )
        else ...[
          if (_current!.warning.isNotEmpty) _buildNotice(_current!),
          Expanded(child: _buildScreen(_current!)),
          // ConPTY 档不再有底部发送栏：画面本身收键盘 / IME（CMD-074）。
          if (_current!.pipe && _current!.error.isEmpty)
            _buildInputLine(_current!),
        ],
      ],
    );
  }

  Widget _buildToolbar() {
    return SizedBox(
      height: 32,
      child: Row(
        children: [
          Icon(Icons.terminal, size: 13, color: LunacColors.textMuted),
          const SizedBox(width: 6),
          Text('终端', style: TextStyle(color: LunacColors.text, fontSize: 12)),
          const SizedBox(width: 6),
          Expanded(
            child: ListView(
              scrollDirection: Axis.horizontal,
              children: [
                for (var i = 0; i < _sessions.length; i++)
                  _buildTabChip(i, _sessions[i]),
              ],
            ),
          ),
          IconButton(
            key: const ValueKey('terminal-new-tab'),
            tooltip: '新开终端',
            icon: const Icon(Icons.add, size: 15),
            color: LunacColors.textMuted,
            visualDensity: VisualDensity.compact,
            padding: EdgeInsets.zero,
            constraints: const BoxConstraints(minWidth: 26, minHeight: 26),
            onPressed: () => setState(_addTab),
          ),
          PopupMenuButton<String>(
            key: const ValueKey('terminal-shell-picker'),
            tooltip: '选择 Shell（PowerShell / CMD）',
            enabled: true,
            padding: EdgeInsets.zero,
            icon: Icon(
              Icons.arrow_drop_down,
              size: 18,
              color: LunacColors.textMuted,
            ),
            onSelected: (value) {
              if (value == 'default-powershell') {
                setDefaultShell('powershell');
              } else if (value == 'default-cmd') {
                setDefaultShell('cmd');
              } else {
                addTerminal(shell: value);
              }
            },
            itemBuilder: (context) => [
              PopupMenuItem(value: 'powershell', child: Text('新建 PowerShell 终端')),
              PopupMenuItem(value: 'cmd', child: Text('新建 CMD 终端')),
              const PopupMenuDivider(),
              CheckedPopupMenuItem(
                value: 'default-powershell',
                checked: _defaultShell == 'powershell',
                child: const Text('默认 Shell：PowerShell'),
              ),
              CheckedPopupMenuItem(
                value: 'default-cmd',
                checked: _defaultShell == 'cmd',
                child: const Text('默认 Shell：CMD'),
              ),
            ],
          ),
          LunacButton(
            label: '清屏',
            tone: LunacButtonTone.secondary,
            compact: true,
            onPressed: _current == null
                ? null
                : () => setState(() => _clearScreen(_current!)),
          ),
          const SizedBox(width: 4),
          LunacButton(
            label: _current?.alive == true ? '重启' : '重新开始',
            tone: LunacButtonTone.primary,
            compact: true,
            onPressed: _current == null ? null : () => _restart(_current!),
          ),
        ],
      ),
    );
  }

  Widget _buildTabChip(int index, _TermSession session) {
    final active = index == _active;
    return Padding(
      padding: const EdgeInsets.only(right: 3),
      child: Material(
        color: active ? LunacColors.surfaceHover : Colors.transparent,
        borderRadius: BorderRadius.circular(5),
        child: InkWell(
          borderRadius: BorderRadius.circular(5),
          onTap: () => _activate(index),
          child: Container(
            padding: const EdgeInsets.only(left: 7, right: 2),
            decoration: BoxDecoration(
              border: Border.all(
                color: active ? LunacColors.divider : LunacColors.border,
              ),
              borderRadius: BorderRadius.circular(5),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                // 标签只显示终端名（CMD-074：去掉 PS / CMD 与 ConPTY / 管道徽标）。
                Text(
                  session.title,
                  style: TextStyle(
                    color: active ? LunacColors.text : LunacColors.textMuted,
                    fontSize: 10.5,
                  ),
                ),
                InkWell(
                  key: ValueKey('terminal-close-${session.id}'),
                  onTap: () => _closeTab(index),
                  child: Padding(
                    padding: const EdgeInsets.all(3),
                    child: Icon(
                      Icons.close,
                      size: 10,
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

  void _clearScreen(_TermSession session) {
    session.raw = '';
    session.line.clear();
    if (session.pipe && session.alive) {
      // 管道档让 cmd 自己也清一次，免得下一次输出还带着旧提示符。
      _writeSession(session.id, 'cls\r\n');
    }
  }

  void _restart(_TermSession session) {
    _stopSession(session.id);
    _start(session);
    setState(() {});
  }

  Widget _buildNotice(_TermSession session) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 6, 12, 0),
      child: Text(
        '${session.warning}\n管道模式仍可执行命令（cd / dir / 脚本都会保留状态），'
        '但没有全屏交互程序与颜色。',
        style: TextStyle(
          color: LunacColors.textMuted,
          fontSize: 10,
          height: 1.45,
        ),
      ),
    );
  }

  Widget _buildScreen(_TermSession session) {
    if (session.error.isNotEmpty) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Text(
            '终端启动失败：${session.error}',
            textAlign: TextAlign.center,
            style: TextStyle(color: LunacColors.danger, fontSize: 12),
          ),
        ),
      );
    }
    final base = TextStyle(
      color: ansiDefaultForeground,
      fontSize: 11.5,
      height: 1.35,
      fontFamily: 'Consolas',
      fontFamilyFallback: const ['Courier New', 'monospace'],
    );
    final spans = ansiSpansToTextSpan(parseAnsi(session.raw), base: base);
    final Widget body = session.pipe
        ? SelectableText.rich(spans)
        : Text.rich(
            TextSpan(
              children: [
                spans,
                TextSpan(
                  text: '▍',
                  style: TextStyle(
                    color: session.focused
                        ? LunacColors.accent
                        : LunacColors.textMuted,
                  ),
                ),
              ],
            ),
          );
    final content = SingleChildScrollView(
      controller: session.scroll,
      padding: const EdgeInsets.all(8),
      child: Align(alignment: Alignment.topLeft, child: body),
    );
    return Container(
      color: LunacColors.terminal,
      child: session.pipe
          ? content
          : Focus(
              focusNode: session.focus,
              onKeyEvent: _onKey,
              onFocusChange: (focused) {
                if (focused) {
                  _attachInlineInput(session);
                } else {
                  _detachInlineInput(session);
                }
                if (session.focused != focused) {
                  setState(() => session.focused = focused);
                }
              },
              child: GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTap: () => session.focus.requestFocus(),
                child: content,
              ),
            ),
    );
  }

  Widget _buildInputLine(_TermSession session) {
    return Container(
      decoration: BoxDecoration(
        color: LunacColors.terminal,
        border: Border(top: BorderSide(color: LunacColors.border)),
      ),
      padding: const EdgeInsets.fromLTRB(10, 2, 10, 4),
      child: Row(
        children: [
          Text(
            session.alive ? '>' : '—',
            style: TextStyle(
              color: LunacColors.accent,
              fontSize: 12,
              fontFamily: 'Consolas',
            ),
          ),
          const SizedBox(width: 6),
          Expanded(
            // 命令输入行：共享输入装饰（6px 硬角 + 1px 发丝描边），
            // 外框仍用 `LunacColors.terminal`，与上方输出区连成一块。
            child: TextField(
              controller: session.line,
              enabled: session.alive,
              style: TextStyle(
                color: LunacColors.text,
                fontSize: 12,
                fontFamily: 'Consolas',
                fontFamilyFallback: const ['Courier New', 'monospace'],
              ),
              cursorColor: LunacColors.accent,
              decoration: lunacInputDecoration(
                hintText: session.alive ? '输入命令，Enter 执行' : '会话已结束',
                fillColor: LunacColors.terminal,
                contentPadding: const EdgeInsets.symmetric(
                  horizontal: 8,
                  vertical: 4,
                ),
              ).copyWith(
                hintStyle: TextStyle(
                  color: LunacColors.textMuted,
                  fontSize: 11,
                ),
              ),
              onSubmitted: (_) => _submitLine(),
            ),
          ),
          const SizedBox(width: 6),
          LunacButton(
            label: '执行',
            icon: Icons.keyboard_return,
            tooltip: '执行',
            tone: LunacButtonTone.secondary,
            compact: true,
            onPressed: session.alive ? _submitLine : null,
          ),
        ],
      ),
    );
  }
}
