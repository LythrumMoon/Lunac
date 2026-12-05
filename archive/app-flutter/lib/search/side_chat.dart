// 侧对话（`/btw`）：一条**独立进程、严格只读**的问答通道。
//
// 为什么另开一条进程（CMD-046）：
//   · 主对话正在跑一整个回合（写文件、跑命令、等审批），侧对话不该排在它后面，
//     也不该把自己的一轮塞进主对话的 history（那会污染主线上下文）。
//   · 侧对话只用来「顺手问一句」，所以它必须是 `--permission-mode plan` +
//     `--disallowedTools` 全裁写 / 执行 / 出网 / 子代理（见 Rust 侧 `SIDE_DISALLOWED`），
//     事件也走自己的队列，不会偷主对话的审批卡。
//
// 状态归属（CMD-046R）：消息 / 忙态 / 同步开关全在 [SideChatController] 里，由
// `ChatPanel` 持有，只在面板销毁时释放。**收起侧栏只是不画它**——旧实现把状态放在
// 抽屉的 `State` 里，于是每次收起都清空消息、还会 `stop()` 掉正在回答的那一轮。
//
// 本文件只管表现与事件解析：进程与队列在 `platform/agent.dart` 的
// [AgentSlotClient]，单测不碰 FFI。
import 'dart:async';
import 'dart:collection';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../platform/agent.dart'
    show AgentSlotClient, pausePayload, setHistoryPayload, userMessagePayload;
import '../theme.dart';
import 'chat_markdown.dart';
import 'pet_chat.dart' show petAssistantText, petChatDelta;

/// `/btw` 后面的问题（空 = 没有提问）。
///
/// 与 v1 的斜杠命令口径一致：命令名到第一个空白为止，其余原样（保留多词问题）。
String btwQuestion(List<String> args) => args.join(' ').trim();

/// 「引用到主对话」的正文：把侧对话的回答包成一段带出处的引文。
///
/// 逐行加 `> ` 而不是整段套一个引用块：Markdown 渲染下多行引用要每行都带前缀，
/// 否则换行会把后半段甩出引用块。长度上限 4000 **UTF-16 单元**（够一次追问，
/// 又不会把输入框撑成一篇文档）。
String sideChatQuote(String text) {
  final body = text.trim();
  if (body.isEmpty) {
    return '';
  }
  final clipped = _safeHead(body, 4000);
  final quoted = clipped
      .split('\n')
      .map((line) => line.trimRight())
      .map((line) => line.isEmpty ? '>' : '> $line')
      .join('\n');
  return '侧对话引用：\n$quoted';
}

/// 取开头 [maxUnits] 个 UTF-16 单元，绝不在代理对中间下刀。
///
/// 引用文本要经过输入框 / 落盘：切出孤立高位代理会在磁盘上变成 U+FFFD。
String _safeHead(String text, int maxUnits) {
  if (text.length <= maxUnits) {
    return text;
  }
  var end = maxUnits;
  if (end > 0 && end < text.length && _isHighSurrogate(text.codeUnitAt(end - 1))) {
    end -= 1;
  }
  return '${text.substring(0, end)}…';
}

bool _isHighSurrogate(int unit) => unit >= 0xD800 && unit <= 0xDBFF;

/// 主对话的一份**只读快照**（单向复制到侧对话，永不写回）。
class SideChatContext {
  const SideChatContext({required this.messages, this.compactionSummary = ''});

  /// 与 `set_history` 同形的 messages（`role` / `content`）。
  final List<Map<String, String>> messages;

  /// 最近一次压缩摘要：侧对话也要知道那些「已经确定过的事」。
  final String compactionSummary;

  bool get isEmpty => messages.isEmpty && compactionSummary.trim().isEmpty;
}

/// 侧对话要的那几件「进程侧」能力（[AgentSlotClient] 的子集）。
///
/// 为什么抽这一层：`AgentSlotClient` 的每个方法都直接走 FFI，测试环境没有动态库
/// 时它们全部返回 false —— 于是「发出去的那行 JSON 对不对」根本验不了。多一个
/// 窄接口，单测就能注入一份记账实现，生产路径仍然是 `AgentSlotClient('side')`。
abstract class SideChatTransport {
  Stream<Map<String, dynamic>> get events;
  bool get running;
  String? start();
  bool sendLine(String line);
  void startPolling();
  void stopPolling();
  void dispose();
}

/// 生产实现：把请求原样转给 `side` 槽的 [AgentSlotClient]。
class AgentSlotTransport implements SideChatTransport {
  AgentSlotTransport(this._client);

  final AgentSlotClient _client;

  @override
  Stream<Map<String, dynamic>> get events => _client.events;

  @override
  bool get running => _client.running;

  @override
  String? start() => _client.start();

  @override
  bool sendLine(String line) => _client.sendLine(line);

  @override
  void startPolling() => _client.startPolling();

  @override
  void stopPolling() => _client.stopPolling();

  @override
  void dispose() => _client.dispose();
}

/// 一条侧对话消息（只有「我」和「AI」两种角色，没有工具卡 / 审批卡）。
class SideChatMessage {
  const SideChatMessage({
    required this.text,
    required this.mine,
    this.complete = true,
  });

  final String text;
  final bool mine;

  /// 这条回答是否已经收口（流式中为 false：此时不给「引用到主对话」）。
  final bool complete;
}

/// 侧对话的全部可持久状态（CMD-046R ②）。
///
/// 为什么不是 widget 的 `State`：抽屉收起 = 不画，不该等于「换了一条新对话」。
class SideChatController extends ChangeNotifier {
  SideChatController({AgentSlotClient? client, SideChatTransport? transport, this.mainContextSnapshot})
    : _client = transport ?? AgentSlotTransport(client ?? AgentSlotClient('side')) {
    _subscription = _client.events.listen(_onEvent);
  }

  /// 主上下文快照的来源（`ChatPanel` 提供）；null = 这条通道没有主线可同步。
  final SideChatContext Function()? mainContextSnapshot;

  final SideChatTransport _client;
  StreamSubscription<Map<String, dynamic>>? _subscription;
  final List<SideChatMessage> _messages = <SideChatMessage>[];

  /// 只读视图（跟随内部列表变化，不需要每帧重建一份拷贝）。
  late final List<SideChatMessage> messages = UnmodifiableListView<SideChatMessage>(
    _messages,
  );

  /// 正在等回答的提问文本；null = 空闲。
  String? _pending;
  bool _sawDelta = false;
  StringBuffer _reply = StringBuffer();
  String? _error;
  bool _syncMainContext = true;
  bool _contextSynced = false;
  bool _disposed = false;

  /// 本轮是否在等回答。
  bool get busy => _pending != null;
  String? get error => _error;

  /// 「同步主上下文」开关（默认开：第一句提问前先把主线带过去）。
  bool get syncMainContext => _syncMainContext;

  /// 主上下文是否已经复制到侧对话（`'清空'` 与关开同步都会重置它）。
  bool get contextSynced => _contextSynced;

  /// 本槽位进程是否在跑。
  bool get running => _client.running;

  /// 改同步开关；关掉时清掉「已同步」标记（再打开要重新复制一次）。
  void setSyncMainContext(bool value) {
    if (_syncMainContext == value) {
      return;
    }
    _syncMainContext = value;
    if (!value) {
      _contextSynced = false;
    }
    _notify();
  }

  /// 立刻把主上下文单向复制过去（chip / 首次提问前都用它）。
  void syncContextNow() {
    if (!_ensureRunning()) {
      _notify();
      return;
    }
    _applyContextSnapshot();
    _notify();
  }

  /// 发一条提问：`side` 槽没起就起，起不来就把原因说清楚（不冒充成功）。
  void send(String text) {
    final body = text.trim();
    if (body.isEmpty || busy) {
      return;
    }
    if (!_ensureRunning()) {
      _notify();
      return;
    }
    // 首次提问前单向带一次主上下文：侧对话不知道主线在聊什么，问什么都只能空答。
    if (_syncMainContext && !_contextSynced) {
      _applyContextSnapshot();
    }
    final sent = _client.sendLine(
      jsonEncode({
        ...userMessagePayload(body, vision: false),
        'source': 'side',
      }),
    );
    if (!sent) {
      _error = '发送失败：侧对话没有应答';
      _notify();
      return;
    }
    _error = null;
    _pending = body;
    _sawDelta = false;
    _reply = StringBuffer();
    _messages.add(SideChatMessage(text: body, mine: true));
    _client.startPolling();
    _notify();
  }

  /// 停掉本轮（侧对话是只读的，停止 = 让 agent 在轮首安全点收口）。
  void stop() {
    if (!busy) {
      return;
    }
    _client.sendLine(jsonEncode(pausePayload()));
    _finish('（已停止）');
  }

  /// 「知道了」：只收掉错误条，不动消息与同步状态。
  void clearError() {
    if (_error == null) {
      return;
    }
    _error = null;
    _notify();
  }

  /// 清空这一栏：消息清掉、已同步标记重置，进程在跑就顺手把它的 history 也清掉。
  void clear() {
    _messages.clear();
    _pending = null;
    _sawDelta = false;
    _reply = StringBuffer();
    _error = null;
    _contextSynced = false;
    if (_client.running) {
      _client.sendLine(jsonEncode(setHistoryPayload(const [])));
    }
    _client.stopPolling();
    _notify();
  }

  bool _ensureRunning() {
    if (_client.running) {
      return true;
    }
    final failure = _client.start();
    if (failure != null) {
      _error = '侧对话未启动：$failure';
      return false;
    }
    return true;
  }

  /// 单向复制主上下文；成功才置「已同步」，失败保留标记以便下次重试。
  bool _applyContextSnapshot() {
    final snapshot = mainContextSnapshot?.call();
    if (snapshot == null) {
      return false;
    }
    final sent = _client.sendLine(
      jsonEncode(
        setHistoryPayload(
          snapshot.messages,
          compactionSummary: snapshot.compactionSummary,
        ),
      ),
    );
    if (!sent) {
      _error = '同步主上下文失败：侧对话没有应答';
      return false;
    }
    _contextSynced = true;
    return true;
  }

  void _onEvent(Map<String, dynamic> event) {
    final delta = petChatDelta(event);
    if (delta != null) {
      _sawDelta = true;
      _reply.write(delta);
      _syncReply();
      return;
    }
    if (event['type'] == 'assistant' && !_sawDelta) {
      final text = petAssistantText(event['message']);
      if (text.trim().isNotEmpty) {
        _reply = StringBuffer(text);
        _syncReply();
      }
      return;
    }
    if (event['type'] == 'result') {
      // 整包优先（增量可能被截断）：`result.result` 是本轮最终正文。
      final finalText = _resultText(event);
      if (finalText.isNotEmpty) {
        _finish(finalText);
      } else {
        _finish(_reply.toString().trim().isEmpty ? '（没有正文）' : null);
      }
    }
  }

  String _resultText(Map<String, dynamic> event) {
    final result = event['result'];
    return result is String ? result.trim() : '';
  }

  void _syncReply() {
    final text = _reply.toString();
    if (_messages.isNotEmpty && !_messages.last.mine) {
      _messages[_messages.length - 1] = SideChatMessage(
        text: text,
        mine: false,
        complete: false,
      );
    } else {
      _messages.add(
        SideChatMessage(text: text, mine: false, complete: false),
      );
    }
    _notify();
  }

  void _finish(String? finalText) {
    final text = finalText ?? _reply.toString();
    if (text.trim().isNotEmpty) {
      if (_messages.isNotEmpty && !_messages.last.mine) {
        _messages[_messages.length - 1] = SideChatMessage(text: text, mine: false);
      } else {
        _messages.add(SideChatMessage(text: text, mine: false));
      }
    }
    _pending = null;
    _sawDelta = false;
    _reply = StringBuffer();
    _client.stopPolling();
    _notify();
  }

  void _notify() {
    if (_disposed) {
      return;
    }
    notifyListeners();
  }

  @override
  void dispose() {
    // 幂等：`ChatPanel.dispose` 与测试的 `addTearDown` 可能都会调到它，
    // `ChangeNotifier` 的二次 dispose 会直接抛断言。
    if (_disposed) {
      return;
    }
    _disposed = true;
    _subscription?.cancel();
    _subscription = null;
    // 进程留着（桌面上就是常驻的），这里只收本客户端的事件流与轮询。
    _client.stopPolling();
    _client.dispose();
    super.dispose();
  }
}

/// 标记：这个 [SideChatDrawer] 正被渲染在预览区「侧对话」标签里（CMD-074）。
///
/// 内嵌时预览标签本身已经有标题与 `×`，所以抽屉不再画「只读 / 同步主上下文 /
/// 清空 / 关闭」那一条顶栏，输入区也只留一个图标发送键。
class SideChatScope extends InheritedWidget {
  const SideChatScope({super.key, required super.child});

  static bool isEmbedded(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<SideChatScope>() != null;

  @override
  bool updateShouldNotify(SideChatScope oldWidget) => false;
}

/// 侧对话面板。
///
/// 独立渲染时只读承诺要**看得见**：标题旁常驻「只读」标记，输入框提示「不写文件、
/// 不跑命令」——否则用户会以为这里也能让它改代码。内嵌进预览标签时（[SideChatScope]）
/// 只保留消息区与一个图标发送键。
class SideChatDrawer extends StatefulWidget {
  const SideChatDrawer({
    super.key,
    required this.controller,
    required this.onClose,
    this.onQuoteToMain,
    this.pending,
  });

  /// 侧对话状态（由 `ChatPanel` 持有：收起抽屉不丢消息）。
  final SideChatController controller;

  /// 关掉面板（主对话那边把 `_sideOpen` 置回 false）。
  final VoidCallback onClose;

  /// 「引用到主对话」：把这条回答带回主线输入框 / 待发队列。
  final void Function(String text)? onQuoteToMain;

  /// `/btw <问题>` 带过来的问题：面板打开后自动发出（非 null 才生效）。
  ///
  /// 用 notifier 而不是构造参数，是为了「面板已经开着、用户又敲一次 /btw」也能再发一条。
  final ValueNotifier<String?>? pending;

  @override
  State<SideChatDrawer> createState() => _SideChatDrawerState();
}

class _SideChatDrawerState extends State<SideChatDrawer> {
  final TextEditingController _input = TextEditingController();
  final ScrollController _scroll = ScrollController();

  @override
  void initState() {
    super.initState();
    widget.controller.addListener(_onControllerChanged);
    widget.pending?.addListener(_consumePending);
    _consumePending();
  }

  /// 把 `/btw <问题>` 带过来的问题发出去（一次性：发完就把 notifier 清空）。
  void _consumePending() {
    final value = widget.pending?.value;
    if (value == null || value.trim().isEmpty) {
      return;
    }
    widget.pending!.value = null;
    // 首帧之后再发：此时面板已在树上，`setState` 才有意义。
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        widget.controller.send(value);
      }
    });
  }

  @override
  void dispose() {
    widget.pending?.removeListener(_consumePending);
    // 状态在 controller 里，这里只收本面板的控件与监听（不 stop 进程、不清消息）。
    widget.controller.removeListener(_onControllerChanged);
    _input.dispose();
    _scroll.dispose();
    super.dispose();
  }

  void _onControllerChanged() {
    if (!mounted) {
      return;
    }
    setState(() {});
    _scrollToEndIfComplete();
  }

  void _scrollToEndIfComplete() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) {
        return;
      }
      _scroll.jumpTo(_scroll.position.maxScrollExtent);
    });
  }

  void _send() {
    final text = _input.text.trim();
    if (text.isEmpty) {
      return;
    }
    widget.controller.send(text);
    // 发出去才清输入框：起不来 / 没应答时把用户刚敲的字留着。
    if (widget.controller.busy) {
      _input.clear();
    }
    _scrollToEndIfComplete();
  }

  /// Enter 立即发送；Shift+Enter 插换行（交给输入框默认行为）。
  KeyEventResult _onInputKey(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent) {
      return KeyEventResult.ignored;
    }
    final key = event.logicalKey;
    if ((key == LogicalKeyboardKey.enter ||
            key == LogicalKeyboardKey.numpadEnter) &&
        !HardwareKeyboard.instance.isShiftPressed) {
      if (!widget.controller.busy) {
        _send();
      }
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final controller = widget.controller;
    final embedded = SideChatScope.isEmbedded(context);
    return Container(
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: embedded ? null : Border(left: BorderSide(color: LunacColors.border)),
      ),
      child: Column(
        children: [
          // 内嵌进预览标签时不再画顶栏：只读 / 同步 / 清空 / 关闭全部由标签与
          // 输入区的图标键取代（CMD-074）。
          if (!embedded) _buildHeader(controller),
          Expanded(
            child: controller.messages.isEmpty && controller.error == null
                ? _buildEmpty(embedded)
                : ListView.builder(
                    controller: _scroll,
                    padding: const EdgeInsets.symmetric(
                      horizontal: 12,
                      vertical: 10,
                    ),
                    itemCount: controller.messages.length,
                    itemBuilder: (context, index) =>
                        _buildMessage(controller.messages[index]),
                  ),
          ),
          if (controller.error != null) _buildError(controller),
          _buildInput(controller),
        ],
      ),
    );
  }

  /// 头部：标题 + 只读标记 + 同步 chip + 清空 / 停止 / 关闭。
  ///
  /// 320px 也要放得下：chip 用 `Flexible` 收窄，按钮只给两三个字。
  Widget _buildHeader(SideChatController controller) {
    final busy = controller.busy;
    return Container(
      padding: const EdgeInsets.fromLTRB(12, 4, 6, 4),
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: LunacColors.border)),
      ),
      child: Row(
        children: [
          Text(
            '侧对话',
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 12.5,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(width: 8),
          // 只读承诺常驻可见：不靠用户猜这一栏能不能改文件。
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
            decoration: BoxDecoration(
              color: LunacColors.surfaceHover,
              borderRadius: BorderRadius.circular(4),
            ),
            child: Text(
              '只读',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            ),
          ),
          const SizedBox(width: 8),
          Flexible(
            child: _HeaderChip(
              key: const ValueKey('side-chat-sync'),
              label: '同步主上下文',
              active: controller.syncMainContext,
              onTap: busy
                  ? null
                  : () {
                      // 亮着再点 = 关掉同步；暗着点 = 打开并立刻复制一次。
                      if (controller.syncMainContext) {
                        controller.setSyncMainContext(false);
                        return;
                      }
                      controller.setSyncMainContext(true);
                      controller.syncContextNow();
                    },
            ),
          ),
          if (busy)
            _HeaderButton(
              key: const ValueKey('side-chat-stop'),
              label: '停止',
              onTap: controller.stop,
            ),
          _HeaderButton(
            key: const ValueKey('side-chat-clear'),
            label: '清空',
            onTap: controller.clear,
          ),
          _HeaderButton(
            key: const ValueKey('side-chat-close'),
            label: '关闭',
            onTap: widget.onClose,
          ),
        ],
      ),
    );
  }

  Widget _buildEmpty(bool embedded) {
    return Center(
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 20),
        child: Text(
          embedded
              ? '顺手问一句，不打断主对话。'
              : '顺手问一句，不打断主对话。\n这一栏只读：不写文件、不跑命令。',
          textAlign: TextAlign.center,
          style: TextStyle(
            color: LunacColors.textMuted,
            fontSize: 11.5,
            height: 1.6,
          ),
        ),
      ),
    );
  }

  /// 一条消息：正文走 `SelectionArea`（可拖选），AI 回答走 Markdown 渲染。
  Widget _buildMessage(SideChatMessage message) {
    final body = SelectionArea(child: _buildMessageBody(message));
    return Align(
      alignment: message.mine ? Alignment.centerRight : Alignment.centerLeft,
      child: Container(
        margin: const EdgeInsets.only(bottom: 8),
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
        constraints: const BoxConstraints(maxWidth: 280),
        decoration: BoxDecoration(
          color: message.mine ? LunacColors.surfaceHover : LunacColors.surface,
          borderRadius: BorderRadius.circular(8),
          border: Border.all(color: LunacColors.border),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            body,
            if (!message.mine && message.complete && widget.onQuoteToMain != null)
              _HeaderButton(
                key: const ValueKey('side-chat-quote'),
                label: '引用到主对话',
                onTap: () => widget.onQuoteToMain!(message.text),
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildMessageBody(SideChatMessage message) {
    if (message.mine) {
      return Text(
        message.text,
        style: TextStyle(color: LunacColors.textDim, fontSize: 12, height: 1.55),
      );
    }
    // 侧对话的正文也是模型输出：Markdown 与主对话同一套渲染，别让它看起来像纯文本。
    return ChatMarkdownView(
      text: message.text,
      baseStyle: TextStyle(color: LunacColors.text, fontSize: 12, height: 1.55),
    );
  }

  Widget _buildError(SideChatController controller) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 6),
      child: Row(
        children: [
          Expanded(
            child: Text(
              controller.error ?? '',
              style: TextStyle(color: LunacColors.danger, fontSize: 11.5),
            ),
          ),
          _HeaderButton(
            key: const ValueKey('side-chat-dismiss'),
            label: '知道了',
            onTap: controller.clearError,
          ),
        ],
      ),
    );
  }

  Widget _buildInput(SideChatController controller) {
    final busy = controller.busy;
    return Container(
      padding: const EdgeInsets.fromLTRB(10, 8, 10, 10),
      decoration: BoxDecoration(
        border: Border(top: BorderSide(color: LunacColors.border)),
      ),
      child: Container(
        padding: const EdgeInsets.fromLTRB(4, 2, 4, 2),
        decoration: BoxDecoration(
          // 比消息区更暗一档的凹陷输入块：细边框 + 圆角，和上方气泡分开。
          color: LunacColors.background,
          borderRadius: BorderRadius.circular(8),
          border: Border.all(color: LunacColors.border),
        ),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Expanded(
              child: Focus(
                onKeyEvent: _onInputKey,
                child: TextField(
                  key: const ValueKey('side-chat-input'),
                  controller: _input,
                  enabled: !busy,
                  minLines: 1,
                  maxLines: 4,
                  style: TextStyle(color: LunacColors.text, fontSize: 12),
                  cursorColor: LunacColors.accent,
                  decoration: InputDecoration(
                    isDense: true,
                    filled: false,
                    hintText: busy ? '正在回答…' : '问一句随手的',
                    hintStyle: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 11.5,
                    ),
                    border: InputBorder.none,
                    enabledBorder: InputBorder.none,
                    focusedBorder: InputBorder.none,
                    disabledBorder: InputBorder.none,
                    contentPadding: const EdgeInsets.symmetric(
                      horizontal: 8,
                      vertical: 8,
                    ),
                  ),
                  // 兼容输入法 / 窄屏软键盘的「发送」动作；硬件 Enter 由上面的
                  // `Focus.onKeyEvent` 先一步处理（发送后正文已清空，这里成空操作）。
                  onSubmitted: (_) => _send(),
                ),
              ),
            ),
            const SizedBox(width: 2),
            IconButton(
              key: const ValueKey('side-chat-send'),
              tooltip: busy ? '停止' : '发送',
              icon: Icon(
                busy ? Icons.stop_rounded : Icons.arrow_upward,
                size: 18,
              ),
              color: busy ? LunacColors.danger : LunacColors.accent,
              visualDensity: VisualDensity.compact,
              padding: EdgeInsets.zero,
              constraints: const BoxConstraints(minWidth: 30, minHeight: 30),
              onPressed: busy ? controller.stop : _send,
            ),
          ],
        ),
      ),
    );
  }
}

/// 面板里的小按钮（`onTap` 为 null 时置灰）。
class _HeaderButton extends StatelessWidget {
  const _HeaderButton({super.key, required this.label, required this.onTap});

  final String label;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final enabled = onTap != null;
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(4),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 5),
        child: Text(
          label,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
            color: enabled ? LunacColors.accent : LunacColors.textMuted,
            fontSize: 11.5,
          ),
        ),
      ),
    );
  }
}

/// 状态 chip（当前只有「同步主上下文」那一颗）：亮 = 已开启。
class _HeaderChip extends StatelessWidget {
  const _HeaderChip({
    super.key,
    required this.label,
    required this.active,
    required this.onTap,
  });

  final String label;
  final bool active;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(4),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
        decoration: BoxDecoration(
          color: active ? LunacColors.surfaceHover : Colors.transparent,
          borderRadius: BorderRadius.circular(4),
          border: Border.all(
            color: active ? LunacColors.accent : LunacColors.border,
          ),
        ),
        child: Text(
          label,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
            color: active ? LunacColors.accent : LunacColors.textMuted,
            fontSize: 10.5,
          ),
        ),
      ),
    );
  }
}
