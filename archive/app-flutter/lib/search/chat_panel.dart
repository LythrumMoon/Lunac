// M2 对话面板：用户输入 → agent（stream-json）→ 文本 / 思考 / 工具卡 / 审批卡。
//
// 边界：协议报文与事件折叠分别在 `platform/agent.dart` 与 `search/chat_model.dart`；
// 本文件只负责画与收集输入。自 M5v/M5w 起过程块的版式（思考折叠、工具卡、用户气泡、
// 消息动作条）逐项对齐 v1 `index.html` / `styles.css` / `main.ts` 的当前形态。
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';

import '../platform/agent.dart';
import '../platform/agent_status.dart';
import '../platform/appearance.dart';
import '../platform/change_review.dart';
import '../platform/chat_history.dart';
import '../platform/clipboard_files.dart';
import '../platform/clipboard_payload.dart';
import '../platform/cron.dart';
import '../platform/drop.dart';
import '../platform/file_preview.dart';
import '../platform/host_log.dart';
import '../platform/memory.dart';
import '../platform/mcp_config.dart';
import '../platform/notify_sound.dart';
import '../platform/pet.dart';
import '../platform/plans.dart';
import '../platform/plugin_kv.dart';
import '../platform/sandbox.dart';
import '../platform/security_ledger.dart';
import '../platform/session_export.dart';
import '../platform/shell_actions.dart';
import '../platform/skills_admin.dart';
import '../platform/task_queue.dart';
import '../platform/text_match.dart';
import '../platform/updater.dart' show kAppVersion;
import '../platform/usage.dart';
import '../theme.dart';
import '../widgets/hover_reveal_button.dart';
import '../widgets/lunac_controls.dart';
import 'advisory_center.dart';
import 'advisory_overlay.dart';
import 'ai_settings_panel.dart';
import 'ansi.dart';
import 'attachment_tokens.dart';
import 'auto_approval.dart';
import 'chat_markdown.dart';
import 'chat/chat_session_sidebar.dart';
import 'chat_model.dart';
import 'canonical_path.dart';
import 'folder_picker.dart';
import 'intent_orchestrator.dart';
import 'sandbox_panel.dart';
import 'side_chat.dart';
import 'usage_dashboard.dart';

// 独立小组件拆进 `chat/` 的三个 part 文件（同一库，私有符号仍然互通，
// 外部 `import 'package:lunac/search/chat_panel.dart'` 的调用方零改动）：
//   · `chat_approval_cards.dart` 审批 / 问卷 / 信任 / 采样卡；
//   · `chat_flow_widgets.dart` 思考块 / 命令组 / 任务抽屉 / 产出物 / 工具卡；
//   · `chat_chrome_widgets.dart` 输入框、气泡、错误报告等外围控件。
part 'chat/chat_approval_cards.dart';
part 'chat/chat_chrome_widgets.dart';
part 'chat/chat_flow_widgets.dart';

/// 距底多少像素以内算「用户在底部」（CMD-064）。
const double kAutoScrollBottomSlop = 24;

/// 用户主动滚动之后的「是否跟随底部」判定（CMD-064）。
///
/// 规则只有两句：
///   · 回到距底 24px 以内 ⇒ 恢复跟随；
///   · 任何一次离开底部的**非 idle** 用户滚动 ⇒ 立刻停跟随（流式增量不许抢滚动条）。
///
/// 单独拎成纯函数是为了能单测：它决定「往上翻之后新 token 会不会把视口拽回去」。
bool autoScrollAfterUserScroll({
  required double maxScrollExtent,
  required double pixels,
  required bool idle,
  required bool current,
}) {
  if (maxScrollExtent - pixels <= kAutoScrollBottomSlop) {
    return true;
  }
  if (idle) {
    return current;
  }
  return false;
}

/// 对话面板：与详细搜索 / 设置同高（640 固定档）。
class ChatPanel extends StatefulWidget {
  const ChatPanel({
    super.key,
    required this.onClose,
    this.initialAttachments = const [],
    this.initialQuery = '',
    this.title = 'AI 对话',
    this.windowControls,
    this.autoStart = true,
    this.sideChatControllerFactory,
    this.loadLayout,
    this.saveLayout,
    this.debugPersonas,
  });

  /// 关闭面板（Esc / 返回按钮）；agent 进程保持常驻（与 v1 一致）。
  final VoidCallback onClose;

  /// 从主页面带进来的附件（文件路径）。
  final List<String> initialAttachments;

  /// 从主页面带进来的初始输入（例如「请分析这些文件」）。
  final String initialQuery;

  /// 头部标题：独立窗里用窗口标题（v1 `#detached-title`），内嵌时是「AI 对话」。
  final String title;

  /// 独立窗的「置顶 / 最小化 / 关闭」（由 `plugin_window_main` 注入）。
  /// 非 null ⇒ 窗口栏与面板头部**合并成一行**（v1 的聊天窗只有一个 `#detached-header`），
  /// 面板不再画「返回」；null ⇒ 内嵌模式，保留「返回 + 标题」。
  final Widget? windowControls;

  /// 是否在 `initState` 里拉起 agent。
  ///
  /// 只给 widget test 用：测试环境没有 Rust 桥接，`startAgent()` 必然失败并让面板
  /// 切到「AI 未配置」空态，任务抽屉 / 用量表盘就没法断言。生产路径永远是 true。
  @visibleForTesting
  final bool autoStart;

  /// 侧对话 controller 的构造入口（widget test 注入假传输用）。
  ///
  /// 生产路径永远是 null ⇒ 走 `SideChatController()` 的真实现（`side` 槽 + FFI）。
  @visibleForTesting
  final SideChatController Function()? sideChatControllerFactory;

  /// 布局（预览区宽度）读写注入（测试用）；默认走 `plugin_kv`。
  @visibleForTesting
  final String? Function(String key)? loadLayout;
  @visibleForTesting
  final void Function(String key, String value)? saveLayout;

  /// 人格库快照的注入口（widget test 用；null ⇒ 走 `readPersonas()` 真实现）。
  ///
  /// 测试进程没有原生桥，`readPersonas()` 永远是空库，顶栏人格切换器就无从断言。
  @visibleForTesting
  final PersonaStore? debugPersonas;

  /// 侧对话分栏的宽度下限：再窄就别切两栏了（两边都读不成）。
  ///
  /// CMD-046R ③：门槛从 720 提到 960。720 是 Sandbox 停靠时的窗口宽度 —— 那时
  /// 切两栏会把主对话的输入栏挤成一条缝；1280 的独立 AI 窗才该并排。
  ///
  /// 放在 `ChatPanel` 上而不是 state 里：宽窄判据是**布局契约**，单测直接验它。
  static const double kSideSplitMinWidth = 960;

  /// 宽屏阅读 / 输入容器的最大宽度（CMD-105：960 → 1400）。
  ///
  /// 1400 是 2K / 4K 窗口里仍能一眼扫完一行的上限；更窄的窗口按可用宽度收缩。
  static const double kReadingMaxWidth = 1400;

  /// 并排时右栏宽度占整个面板的比例（再夹到 [sideSplitWidthFor] 的上下界）。
  static const double kSideSplitFraction = 0.34;

  /// CMD-102：左栏在「会话栏 ↔ 预览工作区」之间过渡的时长 / 曲线。
  static const Duration previewSplitAnimationDuration = Duration(
    milliseconds: 200,
  );
  static const Curve previewSplitAnimationCurve = Curves.easeOutCubic;

  /// 并排时右栏的最小 / 最大宽度。
  static const double kSideSplitMinPane = 320;
  static const double kSideSplitMaxPane = 400;

  /// 当前宽度下侧对话能否**并排**（宽窗口）而不是浮层覆盖（窄窗口）。
  static bool sideSplitsAt(double width) => width >= kSideSplitMinWidth;

  /// 并排时右栏的实际宽度：`maxWidth * 0.34` 夹在 320..400 之间。
  ///
  /// 为什么给上界：1280 的 34% 已经 435，再宽主对话就被压到读不成；给下界是为了
  /// 960 附近仍然放得下「侧对话 + 只读 + 同步主上下文」那颗 chip。
  static double sideSplitWidthFor(double maxWidth) =>
      (maxWidth * kSideSplitFraction).clamp(
        kSideSplitMinPane,
        kSideSplitMaxPane,
      );

  @override
  State<ChatPanel> createState() => _ChatPanelState();
}

class _ChatPanelState extends State<ChatPanel> with WidgetsBindingObserver {
  /// 会话级单例：关面板再打开时对话还在（agent 也常驻）。
  ChatModel get _model => _activeModel;
  late final TextEditingController _input = AttachmentTextEditingController(
    text: widget.initialQuery,
  );
  late final List<String> _attachments = [...widget.initialAttachments];
  final ScrollController _scroll = ScrollController();
  late final FocusNode _inputFocus = FocusNode(onKeyEvent: _onInputKey);

  /// 面板级焦点：桥接缺失时面板里没有输入框，Esc 只能靠它兜底。
  late final FocusNode _panelFocus = FocusNode(onKeyEvent: _onKey);

  StreamSubscription<Map<String, dynamic>>? _subscription;
  String? _startError;

  /// 流式过程中的落盘节流（2026-11-21）：一轮可能跑几分钟，只靠 `result` 落盘
  /// 时，强制结束 / 闪退会把整个新会话丢掉。这里每 900ms 最多写一次快照；
  /// 用户提问在 `_send` 里先同步落一次，保证「问题本身」一定在盘上。
  Timer? _persistTimer;

  /// 历史列表是否打开（面板内切换，不新开窗口）。
  bool _historyOpen = false;
  List<ChatHistoryMeta> _historyMeta = const [];

  /// CMD-098：左侧常驻多会话栏是否展开（预览收起时才显示；可手动收起）。
  bool _sidebarOpen = true;

  /// 并行会话的内存快照：切走时把正文 / 草稿 / 附件留在内存，切回来不必读盘。
  final Map<String, _SessionSnapshot> _parallelSessions =
      <String, _SessionSnapshot>{};

  /// 多会话物理隔离（2026-12-05）：每条会话持有**自己的** [ChatModel]。
  ///
  /// 为什么必须按会话分模型：单例模型下，切走的会话收到的增量会被折进当前会话
  /// 的正文 —— 那正是用户说的「上下文污染」与「更改文件交叉」。分模型之后，
  /// 每条会话的正文 / 待办 / 改动文件各自独立，互不可见。
  final Map<String, ChatModel> _models = <String, ChatModel>{};

  /// 会话 id → 它独占的 agent 槽位（`chat<N>`）。
  ///
  /// 只有「需要同时跑」的会话才登记在这里；没有登记的会话共用 `main` 槽
  /// （它们不并发，共用一条进程不产生污染，也省一条常驻子进程）。
  final Map<String, String> _slotBySessionId = <String, String>{};

  /// 已经在用的并行槽位（`chat1` / `chat2` …），删会话时回收。
  final Set<String> _usedChatSlots = <String>{};

  /// 下一个并行槽位编号（只增不减：复用旧名字会让旧进程的事件串进新会话）。
  int _nextChatSlotNumber = 1;

  /// 当前生效的模型（`_model` getter 返回它）。
  ChatModel _activeModel = chatSession;

  /// 当前生效的 agent 槽位（`main` 或 `chat<N>`）。
  String _activeSlot = 'main';

  /// `dispose()` 期间禁止 setState（落盘后刷新元数据会走到这里）。
  bool _disposing = false;

  /// 历史抽屉的即时搜索（用户 2026-11-22）：中文 / 拼音 / 英文子序列都交给
  /// `textMatches`，不在 Dart 里另写一套口径。
  final TextEditingController _historySearch = TextEditingController();
  String _historyQuery = '';

  /// 生成中按发送的两种语义（§待办 3-28.1）：
  /// `false` = **排队**（默认，回合结束后按原语义执行）；
  /// `true` = **立即插入**（带 `steer:"insert"`，agent 在下一个轮首安全点注入本回合）。
  /// 「暂停」是另一颗键（`_stopTurn`），三态各走各的，不互相代替。
  bool _insertWhileBusy = false;

  /// 已经按下「停止」，但这一轮还没真正收口（CMD-038）。
  ///
  /// 为什么要一个**本地**标志：`pause` 是发给 agent 的一条消息，从按下去到 `result`
  /// 回来之间有一段真空期（后端可能正卡在一条命令 / 一次读流里）。这期间界面原先
  /// 什么都不变 —— 用户以为没点上，会连点几次。现在按下去就置位，输入栏换成
  /// 紧凑转圈 + 「正在停止…」，`busy` 转 false（或重启 / 新对话 / 出错）即清除。
  bool _stopping = false;

  /// 「停止」按下去之后的**兜底闸**（CMD-053）。
  ///
  /// 为什么要它：正常路径是 agent 收口并回一条 `result`，`_stopping` 随之落下。但若
  /// agent 正卡在**同步**的长调用里（一次 30 分钟的网络请求、一条不响应取消的子进程），
  /// 那个 `result` 可能永远不来 —— 用户看到的就是「正在停止…」一直转。4 秒之后无条件
  /// 强制恢复：杀进程、掐掉模型里那一轮、重开一个干净的 agent。
  Timer? _stopFallbackTimer;

  /// agent 存活看门狗（CMD-064）。
  ///
  /// 事件通道是「轮询 Rust 队列」的广播流：子进程崩掉 / 被外部杀掉时**没有任何事件**
  /// 会到达前端，`busy` 会永远停在 true —— 输入栏永远「正在停止…」。这里每 2 秒对照
  /// `agentRunning` 一次，进程没了就当场把本轮回合中止、恢复可输入状态。
  Timer? _agentWatchdogTimer;

  /// 最近一次**收到 agent 事件**的时刻（CMD-120A1）。
  ///
  /// 只看「有没有动静」：后端回合其实已经收口、`result` 却在重启 / 审批回包的
  /// 竞态里被吞掉时，事件流彻底安静下来，界面却还挂着转圈 + 停止键。这里记下
  /// 最后一次事件时间，由 [_checkBusyStale] 判定「真的没人再说话了」。
  DateTime? _lastAgentEventAt;

  /// 忙态看门狗（CMD-120A1）：`busy` 为真时每 2 秒问一次「后端还有没有在动」。
  ///
  /// 与 [_agentWatchdogTimer] 分工不同：那颗只管「进程死没死」，这颗管
  /// 「进程活着但这一轮其实已经结束」（`result` 丢失）。只在原生 agent 模式下
  /// 生效 —— widget 测试注入的假传输没有真进程可查。
  Timer? _busyWatchdog;

  /// 意图编排控制器（CMD-128）：空闲时的多意图输入先收敛成微工单卡片。
  ///
  /// 5 秒吞并窗口内继续输入会并进同一张卡（倒计时回到起点），归零才真正下发。
  late final ConvergedPlanController _orchestrator;

  /// 待办条上的清单是不是**前端预填的临时种子**（CMD-129A）。
  ///
  /// 编排派发时按收敛结果先画出来，等 `core-agent` 真发来 `TodoWrite` 就交棒；
  /// 真实回合没给清单（预填只是等待期的占位）时也要能干净撤掉。
  bool _todosSeededFromPlan = false;

  /// 预填那一刻的清单签名（`content:status|…`），用来识别「真清单已到达」。
  String _seededTodoSignature = '';

  /// 预填之后是否真的见过回合在跑（真跑过才谈得上「空手收口」）。
  bool _sawBusySinceSeed = false;

  /// 「背后有没有真 agent 进程」的判据（CMD-120A2）。
  ///
  /// 忙态看门狗与 initState 的对账只对原生 agent 模式负责：widget 测试里注入的
  /// 假传输没有真进程可查（`agentRunning` 恒为 false），那会把测试中正常等待的
  /// 回合当成「卡死」提前收掉。判据在 initState 开头（事件还没接上时）取一次快照。
  bool _nativeAgentMode = false;

  /// 是否**观测到过** agent 真在跑（CMD-064）。
  ///
  /// 看门狗不能把「本来就没启动 / 测试环境没有桥接」当成「崩溃」：只有先见过进程在跑，
  /// 之后又消失，才说明这一轮是被外部杀掉的。
  bool _agentSeenRunning = false;

  /// 中途改了只在 spawn 时生效的设置（模型 / 权限 / 工具…）时置位（CMD-053）。
  ///
  /// 为什么**不立刻**重启：`_restartAgent()` 会 `stopAgent()` 杀掉 `agent.exe`，正在跑
  /// 的那一轮连同它的工具调用一起消失 —— 用户只是想改个设置，却丢了半轮工作。改成
  /// 「记一笔、等这一轮自己收口再重启」，设置照样生效，回合也不会被腰斩。
  bool _pendingAgentRestart = false;

  /// 斜杠命令候选（当前输入处于「命令位置」时的过滤结果）。
  List<_SlashItem> _slashMatches = const [];
  int _slashIndex = 0;
  bool _slashHidden = false;

  /// 待二次确认的破坏性命令：`rewind` / `memory_clear`；null = 无。
  String? _pendingConfirm;

  /// 上一次告诉宿主调度器的「前端忙」值（只在与 `_model.busy` 不同步时才过 FFI）。
  bool _cronBusy = false;

  /// 待办抽屉是否展开（清单非空时常驻在输入框上方）。
  bool _todoOpen = false;

  /// 「更多设置」弹出层（v1 `#chat-more-menu`）是否打开。
  bool _moreOpen = false;

  /// 打开 AI 设置时落在哪一栏（「管理人格…」跳「人格」）。
  String _moreTab = 'model';

  /// 人格库快照（顶栏切换器读 `activeAi`；`readPersonas()` 在无桥时是空库）。
  late PersonaStore _personaStore = widget.debugPersonas ?? readPersonas();

  /// 输入栏模型选择器读到的多模型清单（`ai.json:savedModels`，CMD-080）。
  List<AiModelProfile> _aiModels = const [];

  /// 当前激活的模型（`activeModelId` 命中优先，否则第一条）。
  AiModelProfile? _activeAiProfile;

  /// 侧对话（`/btw`）是否展开（CMD-046）。
  ///
  /// 宽窗口里它是**右侧分栏**（与主对话并排，共用同一份高度）；窄窗口里它退化成
  /// 覆盖在主对话上的浮层 —— 宽度不够还硬切两栏的话，两边都读不成。
  bool _sideOpen = false;

  /// `/btw <问题>` 带过来的待发问题（`SideChatDrawer` 消费一次就清空）。
  final ValueNotifier<String?> _sidePending = ValueNotifier<String?>(null);

  /// 侧对话的状态（CMD-046R ②）：消息 / 忙态 / 同步开关都在这里，**不随抽屉收起消失**。
  ///
  /// 只在本面板销毁时释放。收起侧栏只是 `_sideOpen = false`（不画而已），
  /// 正在跑的那一轮也继续跑 —— 旧实现把状态放在抽屉 `State` 里，一收起就清空。
  late final SideChatController _sideController =
      (widget.sideChatControllerFactory?.call()) ??
      SideChatController(mainContextSnapshot: _sideContextSnapshot);

  /// 侧对话要的主上下文快照（单向复制：这里只读 `_model`，永不写回）。
  SideChatContext _sideContextSnapshot() {
    return SideChatContext(
      messages: [
        for (final message in _model.messages)
          {'role': message.role, 'content': message.content},
      ],
      compactionSummary: _model.latestCompactionSummary,
    );
  }

  /// 预览区「侧对话」标签的正文：复用同一个 controller / 待发问题 / 引用回调。
  Widget _buildEmbeddedSideChat() {
    return SideChatDrawer(
      key: const ValueKey('chat-side-preview'),
      controller: _sideController,
      pending: _sidePending,
      onQuoteToMain: _quoteToMain,
      onClose: () {
        setState(() => _sideOpen = false);
        _setPreviewOpen(false);
      },
    );
  }

  /// 预览区手动「更换工作区」：落设置；忙时 `_applySettings` 会延后重启并通知当前回合。
  Future<String?> _applyPreviewWorkspace(String? path) async {
    final next = (path ?? '').trim();
    final error = _applySettings({
      'workspace': next,
    }, '工作区：${next.isEmpty ? '默认沙箱' : next}');
    return error;
  }

  /// 顶栏侧对话入口（CMD-073）：把侧对话内嵌成预览区的一个标签。
  ///
  /// 打开时自动把左侧预览向左展开（窗口壳同步扩宽），焦点落到「侧对话」标签；
  /// 不再有「右侧分栏 / 窄窗浮层」与左预览抢同一块屏幕。
  void _toggleSideChat() {
    if (_sideOpen) {
      setState(() => _sideOpen = false);
      _setPreviewOpen(false);
      return;
    }
    _ensurePreviewOpen();
    _sandboxController.openSideChat();
    setState(() => _sideOpen = true);
  }

  /// 「引用到主对话」：忙**就排队**（走待发队列卡片），空闲就落到输入框并聚焦。
  ///
  /// 判据只看 `_model.busy`，不看「忙时插话」那个开关：插话是替用户插进正在跑的回合，
  /// 而引用只是素材 —— 忙时不插队，排到收口后发。
  void _quoteToMain(String text) {
    final quote = sideChatQuote(text);
    if (quote.isEmpty) {
      return;
    }
    if (_model.busy) {
      _model.enqueueMessage(quote);
      setState(() {});
      return;
    }
    final existing = _input.text;
    final merged = existing.trim().isEmpty ? quote : '$existing\n$quote';
    _input.value = TextEditingValue(
      text: merged,
      selection: TextSelection.collapsed(offset: merged.length),
    );
    setState(() {});
    _inputFocus.requestFocus();
  }

  /// 流式事件的帧合并闸门（P1-4 / P1-6）：一帧只重建一次整棵对话树。
  bool _chatFrameScheduled = false;

  /// 对话设置快照（`config/chat.json` + `config/persona.md`）。
  ChatSettings _settings = const ChatSettings();

  /// 面板背景层（CMD-043）：`appearancePanelBackdrop()` 内部要同步调 FFI
  /// `lunac_appearance_config` 并 `jsonDecode` —— 放在 `build()` 里等于「每敲一个字
  /// 读一次磁盘配置」。这里只在 `initState` 与显式设置刷新时重建一次。
  Widget? _panelBackdrop;

  /// 缓存对应的主题代次（`LunacColors.paletteRevision`）：外观设置改了主题就会自增，
  /// 那时才重新读一次配置，其余每一帧都直接用缓存的那层。
  int _panelBackdropRevision = -1;

  void _refreshPanelBackdrop() {
    _panelBackdropRevision = LunacColors.paletteRevision.value;
    _panelBackdrop = appearancePanelBackdrop();
  }

  /// 背景层：命中缓存就直接返回，只有主题代次变了才重新读配置（不在打字路径上）。
  Widget _buildPanelBackdrop() {
    return ValueListenableBuilder<int>(
      valueListenable: LunacColors.paletteRevision,
      builder: (context, revision, _) {
        if (revision != _panelBackdropRevision || _panelBackdrop == null) {
          _refreshPanelBackdrop();
        }
        return _panelBackdrop ?? const SizedBox.shrink();
      },
    );
  }

  /// 上一次提示音的时间（审批卡 / 回合结束共用一个 600ms 去抖窗口）。
  DateTime? _lastNotifyAt;

  /// 任务抽屉当前页（v1 `#todo-drawer-tabs` 三页互斥）：`tasks` / `files` / `bg`。
  String _todoPage = 'tasks';

  /// 已扫到哪条 entry：只增量扫描新出现的写类工具。
  int _changeScanIndex = 0;

  /// 已经采过快照的 tool_use_id（同一张卡只采一次）。
  final Set<String> _snapshottedTools = <String>{};

  /// 写类工具采集时记下的绝对路径（`tool_use_id` → 路径）。**只在 `tool_result`
  /// 成功返回后才**记进改动列表 / 预览：工具执行前那条 `tool_use` 不能当「已修改」。
  final Map<String, List<String>> _writeToolTargets = <String, List<String>>{};

  /// Route A：内嵌在 AI 窗左侧的预览区（不再是独立的 sandbox 顶层窗）。
  bool _previewOpen = false;
  double _previewWidth = 1500;

  /// 预览区宽度 / 底部终端高度的落盘键（CMD-070B，命名空间 `ai`）。
  static const String _layoutStateId = 'ai';
  static const String _previewWidthKey = 'preview-width';

  /// 自动测试绑定里把过渡缩到 0：旧回归用例只 `pump()` 一帧就断言最终布局与
  /// 命中位置，真实桌面端（非 Test binding）始终保持 200ms 的顺滑动画。
  Duration get _splitAnimationDuration {
    final binding = WidgetsBinding.instance.runtimeType.toString();
    return binding.contains('Test')
        ? Duration.zero
        : ChatPanel.previewSplitAnimationDuration;
  }

  /// Q&A 窗口化懒渲染（CMD-070B）：默认只画最新 1 轮，向上翻 / 点顶部按钮逐轮补。
  int _visibleTurns = 1;

  /// 恢复历史会话时的起始可见轮数（CMD-131）。
  ///
  /// 以前恢复会一次画**全部**回合，长会话切回来就要搭几百棵 Markdown 子树，切一次
  /// 卡好几秒。现在与实时会话走同一条窗口路径，只是给一个比 1 宽松的起点：
  /// 3 轮足够覆盖「刚看过的上下文」，更早的由顶部按钮逐轮补。
  static const int _restoredInitialTurns = 3;
  /// 窗口化的下界：恢复态至少画 [_restoredInitialTurns] 轮，实时会话仍是 1 轮。
  int get _windowFloor => _model.restored ? _restoredInitialTurns : 1;
  int _hiddenTurnCount = 0;
  bool _loadingOlderTurn = false;

  /// 底部状态条防抖（CMD-070B）：连续 2 次轮询都为空才真正隐藏。
  bool _stripStableVisible = false;
  int _stripEmptyPolls = 0;
  String _stripStableSignature = '';

  /// 预览区的 0ms 指令通道（打开 / 刷新标签不再等 Rust 队列的 1 秒轮询）。
  final SandboxController _sandboxController = SandboxController();

  /// 命令类工具执行前抓过的工作区指纹（tool_use_id → 相对路径 → `大小:改动ms`）。
  ///
  /// §待办 3-28.13 ②：`Cmd` / `PowerShell` 里产生的文件无法静态判定，只能前后各抓
  /// 一次目录元数据做差。**有上限**（同时最多 4 条在飞），避免长批量命令把抓帧堆起来。
  final Map<String, Map<String, String>> _cmdFingerprints = {};

  /// 已采过「执行前指纹」的命令 id（防止同一个 tool_use 抓两次）。
  final Set<String> _cmdTrackedTools = <String>{};

  /// 由命令产出（而不是 Write / Edit）的文件：界面标「命令产出」，且**不提供还原**
  /// —— 抓帧只有元数据，没有前像，声称可还原就是假的。
  final Set<String> _cmdOutputs = <String>{};

  /// 每条命令产出到哪些文件（`tool_use_id` → 绝对路径）：成功收口后据此在对话流
  /// 里补内联文件卡（CMD-070B，与 Write / Edit / ApplyPatch 同一形态）。
  final Map<String, List<String>> _cmdOutputChanges = <String, List<String>>{};

  /// 改动文件的 diff 统计缓存（打开「改动文件」页时算一次）。
  final Map<String, ChangeDiff?> _changeStats = <String, ChangeDiff?>{};

  /// 历史会话恢复出来的、**已经没有回退快照**的文件（v1 的列表能重建，v2 不假装可还原）。
  final Set<String> _noSnapshot = <String>{};

  /// 上一次看到的「仍有快照」集合：预览窗里确认 / 撤销后据此刷新抽屉。
  Set<String> _pendingChanges = <String>{};

  /// 每秒比对一次快照状态（预览窗在另一个 engine，靠落盘标记跨窗口同步）。
  Timer? _changeTimer;

  /// 预览窗「添加到对话」队列的轮询（跨 engine，同一 `lunac_core.dll` 静态区）。
  /// 面板开着时由这里消费；主窗 `search_page` 只在对话窗未开时才取。
  Timer? _attachTimer;

  /// 定时任务的缓存（§待办 3-28.16：活动面板里要能看到「下次什么时候跑 / 上次结果」）。
  List<CronJob> _cronJobs = const [];
  Timer? _cronTimer;

  /// 正在「立即运行」的那条定时任务 id（防连点；同一时刻只放一条）。
  String? _cronRunning;

  /// 正在切换启用 / 停用的定时任务 id（与「运行中」分开，按钮文案不能混）。
  String? _cronToggling;

  /// 后台任务队列的缓存（§待办 3-28.16 ①：任务状态与取消入口）。
  List<TaskItem> _taskItems = const [];
  Timer? _taskTimer;

  /// 正在取消的那条排队任务 id（防连点）。
  String? _taskCancelling;

  /// 待二次确认的逐条回退（v1 消息动作条：点一次变「确认回退」，再点才执行）。
  ChatEntry? _armedRewind;

  /// 处于**展开**状态的压缩卡片序号（`entry.seq`）。
  ///
  /// 它管的是滚动稳定性（CMD-045）：一张展开的五段摘要会把内容高度撑大几百像素，
  /// 而流式每个增量事件都会走 `_scrollToEnd()`。如果还按「距底 < 160 就吸到底」算，
  /// 用户正读的那一段会被一路顶走 —— 展开本身就是一个「我要在这里读」的动作。
  /// 所以：只要还有卡片是展开的，非强制滚动一律不执行；收起最后一张才恢复自动跟随。
  final Set<int> _expandedCompactionSeqs = <int>{};

  /// 本会话内点了「始终允许」的工具（危险命令与永不自动放行的工具不受影响）。
  final Set<String> _sessionAllowedTools = <String>{};

  /// AI 助手的「提醒 / 通知中心」（CMD-124）。
  ///
  /// 边界：只认它自己那份 `List<AdvisoryItem>`，**不碰** `ChatModel` 的审批 / 忙碌
  /// 状态 —— 审批卡、忙碌指示与提醒徽标互不影响（零共享状态变量）。
  late final AdvisoryCenterController _advisory;

  /// 问卷式浮层是否展开。
  bool _advisoryOpen = false;

  /// 浮层展开时要直接跳到的严重程度（null ⇒ 从第一条开始）。
  AdvisorySeverity? _advisoryInitialSeverity;

  void _toggleCompaction(ChatEntry entry) {
    final seq = entry.seq;
    setState(() {
      if (!_expandedCompactionSeqs.remove(seq)) {
        _expandedCompactionSeqs.add(seq);
      }
      // CMD-045R：这里**绝不**再 `_scrollToEnd()`。以前展开时给一次强制到底，
      // 结果在跑着的会话里一点开卡片，视口就被一路拽到最底部 —— 用户想读的那段
      // 反而被顶出视野。展开/收起必须让滚动位置纹丝不动。
    });
  }

  @override
  void initState() {
    super.initState();
    // CMD-124：提醒中心跟着面板一起建 / 一起拆（toast 计时器在 controller 里）。
    _advisory = AdvisoryCenterController();
    _advisory.addListener(_onAdvisoryChanged);
    // CMD-128：编排控制器同样跟着面板一起建 / 一起拆（1s 倒计时在它内部）。
    _orchestrator = ConvergedPlanController();
    _orchestrator.addListener(_onOrchestratorChanged);
    // CMD-120A2：先记下「这一路有没有真 agent」（见 `_nativeAgentMode`）。
    _nativeAgentMode = widget.autoStart && agentRunning;
    _settings = readChatSettings();
    _reloadAiModels();
    _reloadPersonas();
    _restoreLayoutState();
    // CMD-098：首屏就把会话元数据读进左侧常驻栏（无桥时是空表）。
    _historyMeta = loadChatHistoryMeta();
    _refreshPanelBackdrop();
    _input.addListener(_onInputChanged);
    // CMD-130C：窗口隐藏 / 最小化时停掉循环动画与周期性轮询。
    WidgetsBinding.instance.addObserver(this);
    // CMD-105：「回到底部」按钮的可见性跟着滚动位置走（只在翻转时 setState）。
    _scroll.addListener(_onScrollChanged);
    // 附件不再写成正文占位符：它们是输入框上方的「胶囊」，由 `_attachments` 管。
    // 旧做法把 `[[file:…]]` 塞进文本，用户能改到文件名内部、光标也会卡在胶囊里
    // （2026-11-22 用户报障）；现在胶囊不可编辑、只能点 × 移除，光标永远在正文里。
    if (_attachments.isNotEmpty) {
      // 从搜索栏带进来的附件：光标落在正文末尾，不在任何文件名里。
      _input.selection = TextSelection.collapsed(offset: _input.text.length);
    }
    if (widget.autoStart) {
      _start();
    }
    // 预览窗在另一个 engine：它在预览里「全部应用 / 撤销」后，抽屉靠落盘标记
    // 每秒比对一次（没有事件通道，也不该为一个开关加跨窗协议）。
    _changeTimer = Timer.periodic(
      const Duration(seconds: 1),
      (_) => _refreshChangeState(),
    );
    // 预览窗在另一个 engine，它在文件树 / 标签上「添加到对话」后靠同一份
    // 静态队列转交；1 秒取一次，`take` 即排空。
    _attachTimer = Timer.periodic(
      const Duration(seconds: 1),
      (_) => _pollAttachments(),
    );
    // 定时任务只读两个小 JSON（定义 + 运行态），5 秒刷一次足够；桥缺失时返回空表。
    _refreshCronJobs();
    _cronTimer = Timer.periodic(
      const Duration(seconds: 5),
      (_) => _refreshCronJobs(),
    );
    // 后台任务队列：同一份 5 秒节奏（queue.json 也是小文件）。
    _refreshTaskQueue();
    _taskTimer = Timer.periodic(
      const Duration(seconds: 5),
      (_) => _refreshTaskQueue(),
    );
    // agent 存活看门狗（CMD-064）：进程被外部杀掉时事件流不会给任何提示，
    // 只能靠这一拍把「永远忙」的界面救回来。
    _agentWatchdogTimer = Timer.periodic(
      const Duration(seconds: 2),
      (_) => _checkAgentAlive(),
    );
    // CMD-120A2：面板重开时先把忙态对一次账 —— 上一轮的 `result` 若在面板关闭
    // 期间丢了，之后再也不会有人来翻它，转圈和停止键就永久挂在那里。
    // 只有原生 agent 模式才做：widget 测试的假传输没有进程可查（见 `_nativeAgentMode`）。
    if (_nativeAgentMode &&
        _model.busy &&
        (!agentRunning || readAgentStatus().toLowerCase().contains('idle'))) {
      _model.busy = false;
      _stopping = false;
    }
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        // 没有输入框（启动失败）时焦点落在面板上，Esc 才有人接。
        (_startError == null ? _inputFocus : _panelFocus).requestFocus();
        // 首帧布局完成后才知道真实的 maxScrollExtent（恢复的长会话可能一上来
        // 就不在底部），先把回底按钮的初值同步一次。
        _onScrollChanged();
      }
    });
    // 输入区边框随聚焦变色：改由 [_buildInputField] 的 `ListenableBuilder`
    // 局部重建（CMD-043）。原先这里 `setState` 会重建整个面板 —— 长文打字时
    // 每次聚焦切换都是一次全树 build，是「输入越长越卡」的一半原因。

    // 系统文件拖放：对话面板打开时优先接住拖进来的文件（后注册优先，见 `drop.dart`）。
    addFileDropListener(_attachPaths);
  }

  @override
  void dispose() {
    _disposing = true;
    WidgetsBinding.instance.removeObserver(this);
    // 流式过程中的节流落盘（见 `_schedulePersist`）。
    _persistTimer?.cancel();
    _persistTimer = null;
    // CMD-131：还在队列里的快照必须写完再走（推迟写盘不能变成丢数据）。
    _flushPendingPersists();
    // CMD-098：回合还在跑就被关窗 => 落一份 `resumable` 快照（带 interruptedPrompt），
    // 下次打开时左侧栏能一键「续跑」。这里不再 setState（面板正在销毁）。
    _persist(markResumable: _model.busy, notify: false);
    // 面板关掉就不再收事件：忙态必须放掉，否则调度器会一直以为前端在流式跑。
    if (_cronBusy) {
      setCronBusy(false);
    }
    _input.removeListener(_onInputChanged);
    removeFileDropListener(_attachPaths);
    _subscription?.cancel();
    // CMD-053：兜底闸必须跟着一起拆，否则 4 秒后它会对着一个已经 dispose 的 State
    // 调 setState / 重启 agent。
    _stopFallbackTimer?.cancel();
    _stopFallbackTimer = null;
    _changeTimer?.cancel();
    _attachTimer?.cancel();
    _cronTimer?.cancel();
    _taskTimer?.cancel();
    // CMD-130C：流式节流计时器与渲染缓存必须一起放掉，否则计时器会对着已销毁的
    // State 继续跑（每 60ms 一次）。
    _streamFrameTimer?.cancel();
    _streamFrameTimer = null;
    _turnWidgetCache.clear();
    _markdownFrameCache.clear();
    _agentWatchdogTimer?.cancel();
    _agentWatchdogTimer = null;
    // CMD-120A2：忙态看门狗同样要拆，否则它会在 2 秒后对着已销毁的 State 收忙态。
    _busyWatchdog?.cancel();
    _busyWatchdog = null;
    _input.dispose();
    _scroll.removeListener(_onScrollChanged);
    _scroll.dispose();
    _inputFocus.dispose();
    _panelFocus.dispose();
    _historySearch.dispose();
    _sidePending.dispose();
    // 侧对话状态只在这里释放（收起抽屉不算「结束这条侧对话」）。
    _sideController.dispose();
    // CMD-124：提醒中心的 3 秒 toast 计时器必须跟着一起停。
    _advisory.removeListener(_onAdvisoryChanged);
    _advisory.dispose();
    // CMD-128：编排的倒计时也要停，否则它会对着已销毁的 State 继续下发。
    _orchestrator.removeListener(_onOrchestratorChanged);
    _orchestrator.dispose();
    // 多会话物理隔离（2026-12-05）：并行会话的模型与通道也要在这里放掉 ——
    // 面板都销毁了，没人会再来消费它们的事件；留着只会让每条会话各挂一条
    // 40ms 定时器对着已销毁的 State 跑。语义上等价于 `stopAllAgents()` 的一部分，
    // 但槽位名是我们自己分配的，只有这里知道该释放哪几条。
    for (final entry in _models.entries) {
      // 每条并行会话都按「它自己那一刻是否在跑」落一份快照，关窗后可续跑。
      _persistModel(entry.value, markResumable: entry.value.busy);
    }
    for (final slot in _usedChatSlots) {
      releaseChatSlot(slot);
    }
    _usedChatSlots.clear();
    _models.clear();
    _slotBySessionId.clear();
    super.dispose();
  }

  /// 提醒状态一变就重画（toast 出现 / 消失、徽标计数）。
  void _onAdvisoryChanged() {
    if (!mounted) {
      return;
    }
    setState(() {});
  }

  /// 编排状态一变就重画（卡片出现 / 倒计时 / 消失）。
  void _onOrchestratorChanged() {
    if (!mounted) {
      return;
    }
    setState(() {});
  }

  void _start() {
    // 旧进程刚死 / 首次启动时，历史里可能还挂着上一轮没答过的审批卡：
    // 那些 request_id 在新进程里不存在，点了只会「看起来没反应」。
    final wasRunning = agentRunning;
    final reason = startAgent();
    if (!mounted) {
      return;
    }
    if (reason != null) {
      // CMD-038：拉不起 agent 就没有「正在停止」的回合，转圈必须立刻收掉。
      setState(() {
        _startError = reason;
        _stopping = false;
      });
      return;
    }
    // 看门狗只对「确实跑起来过」的进程负责（见 `_checkAgentAlive`）。
    _agentSeenRunning = agentRunning;
    if (!wasRunning) {
      final stale = _model.invalidateApprovals('agent 已重启，这张卡已失效');
      if (stale > 0) {
        _model.addNotice('上一轮有 $stale 张审批卡已失效（agent 已重启）。');
      }
    }
    // 面板关闭期间 agent 仍可能在跑：先把积压事件折叠进模型，再接实时流。
    drainAgentEvents(_consumeEvent);
    if (_model.busy) {
      // 这些事件可能是崩溃前最后一段输出，别等下一轮 result 才落盘。
      _schedulePersist();
    }
    _listen();
    setState(() => _startError = null);
  }

  void _listen() {
    _subscription?.cancel();
    _subscription = agentEvents.listen(
      _onEvent,
      // CMD-064：事件流本身出错的路径也必须收掉忙态，否则输入栏永远发不出去。
      onError: (Object error, StackTrace stack) {
        hostLogError('[chat] agentEvents error: $error\n$stack');
        _recoverFromAgentLoss('事件流中断');
      },
      onDone: () => _recoverFromAgentLoss('agent 事件流已关闭'),
    );
  }

  /// 收不到 agent 事件（进程退出 / 流关闭 / 流报错）时把界面救回可输入状态。
  ///
  /// 三种触发点共用：订阅 `onError` / `onDone`、每 2 秒的 `_checkAgentAlive()`、
  /// 以及 `_onEvent` 里折叠事件抛异常。**只改忙态，不动历史** —— 已经收到的正文都保留。
  void _recoverFromAgentLoss(String reason) {
    if (!mounted) {
      return;
    }
    if (!_model.busy && !_stopping) {
      return;
    }
    _stopFallbackTimer?.cancel();
    _stopFallbackTimer = null;
    if (_model.busy) {
      _model.abortInFlight(notice: '$reason，本轮已中止（输入已恢复）');
    }
    setState(() => _stopping = false);
    _syncCronBusy();
    _scheduleChatFrame();
  }

  /// 看门狗：忙态还在但 agent 进程已经没了 ⇒ 立刻恢复。
  void _checkAgentAlive() {
    if (!mounted) {
      return;
    }
    if (agentRunning) {
      _agentSeenRunning = true;
      return;
    }
    if (!_model.busy && !_stopping) {
      return;
    }
    if (!_agentSeenRunning) {
      // 从没见过它在跑 ⇒ 这是「没有桥接 / 本来就没启动」，不是崩溃。
      return;
    }
    hostLogWarn('[chat] agent 进程已退出，恢复输入栏');
    _agentSeenRunning = false;
    _recoverFromAgentLoss('agent 已退出');
  }

  /// 忙态看门狗开闸（CMD-120A2，幂等：已在跑就直接返回）。
  ///
  /// 与 [_checkAgentAlive] 的分工：[_checkAgentAlive] 只看「进程死没死」，这颗管
  /// 「进程活着、但这一轮其实早就结束了」——`result` 在重启 / 审批回包的竞态里被
  /// 吞掉时事件流会彻底安静下来，界面却还挂着转圈 + 停止键。
  void _armBusyWatchdog() {
    if (_busyWatchdog != null || _disposing) {
      return;
    }
    _busyWatchdog = Timer.periodic(const Duration(seconds: 2), (_) {
      if (!mounted || !_model.busy) {
        _cancelBusyWatchdog();
        return;
      }
      // 假传输（widget 测试注入的传输层）背后没有真进程：一律不插手。
      if (!_nativeAgentMode) {
        return;
      }
      // 4 秒内还有事件进来 ⇒ 后端在正常说话，别抢它的活。
      final last = _lastAgentEventAt;
      if (last != null &&
          DateTime.now().difference(last) < const Duration(seconds: 4)) {
        return;
      }
      // 有没处理的审批卡 ⇒ 这一轮是**在等人**，不是卡死。
      if (_model.entries.any(
        (entry) => entry.kind == ChatEntryKind.approval && !entry.handled,
      )) {
        return;
      }
      final status = readAgentStatus().toLowerCase();
      if (agentRunning && !status.contains('idle') && !status.contains('exited')) {
        return;
      }
      _cancelBusyWatchdog();
      hostLogWarn('[chat] 忙态看门狗：agent 已无动静，收掉本轮的转圈');
      setState(() {
        _model.busy = false;
        _stopping = false;
      });
      _persist();
    });
  }

  /// 收闸（幂等）。
  void _cancelBusyWatchdog() {
    _busyWatchdog?.cancel();
    _busyWatchdog = null;
  }

  /// 折叠一条事件 + 记账。**事件只从 Rust 队列消费一次**（drain 或实时二选一），
  /// 所以在这里追加用量日志不会重复。
  void _consumeEvent(Map<String, dynamic> event) {
    _model.apply(event);
    // 被丢弃的「立即插入」：正文还回输入框（气泡已由模型撤回，用户直接回车重发）。
    final retracted = _model.takeDroppedSteer();
    if (retracted != null) {
      _input.value = TextEditingValue(
        text: retracted,
        selection: TextSelection.collapsed(offset: retracted.length),
      );
    }
    // 写类工具的 tool_use 在**工具执行之前**到达 ⇒ 此刻读到的就是「改动前」原文。
    _captureChanges();
    _maybeAutoApprove(event);
    _maybeNotify(event);
    _recordUsage(event);
    _deliverPreviewRequests();
    _scheduleWorkspaceChanges();
  }

  /// `_deliverWorkspaceChanges()` 的合并调度（CMD-064）。
  ///
  /// `_consumeEvent()` 既会在实时流回调里跑，也会在 `initState()` 里 drain 积压事件时
  /// **同步**跑；而落设置那条路（`_applySettings`）内部有 `setState()`。在 initState /
  /// 构建期间同步 setState 会把整块面板在构建中再次标脏。统一挪到微任务：当前同步栈
  /// 结束后才落 UI，多条事件共用一次投递。
  bool _workspaceDeliveryScheduled = false;

  void _scheduleWorkspaceChanges() {
    if (_workspaceDeliveryScheduled || _model.workspaceChanges.isEmpty) {
      return;
    }
    _workspaceDeliveryScheduled = true;
    scheduleMicrotask(() {
      _workspaceDeliveryScheduled = false;
      if (!mounted) {
        return;
      }
      _deliverWorkspaceChanges();
    });
  }

  /// agent 的 `SetWorkspace` 结果 → 持久化到 `chat_settings`（重启后仍生效），
  /// 并让预览窗跟随。`restart: false` 是刻意的：agent 自己已经切过去了，
  /// 这里再杀进程只会把当前回合腰斩。
  void _deliverWorkspaceChanges() {
    if (_model.workspaceChanges.isEmpty) {
      return;
    }
    final paths = List<String>.of(_model.workspaceChanges);
    _model.workspaceChanges.clear();
    for (final path in paths) {
      final error = _applySettings(
        {'workspace': path},
        '工作区：$path（模型请求，已批准）',
        restart: false,
      );
      if (error != null) {
        _model.addNotice('切换工作区失败：$error');
      }
    }
  }

  /// `runMode == auto` / `allowlist` 时直接替用户回「允许」，不弹卡（v1 同语义）。
  void _maybeAutoApprove(Map<String, dynamic> event) {
    if (event['type'] != 'control_request') {
      return;
    }
    final request = event['request'];
    if (request is! Map || request['subtype'] != 'can_use_tool') {
      return;
    }
    final requestId = event['request_id'];
    if (requestId is! String || requestId.isEmpty) {
      return;
    }
    final toolName = request['tool_name'] is String
        ? request['tool_name'] as String
        : '';
    final rawAnalysis = request['analysis'];
    final analysis = rawAnalysis is Map
        ? Map<String, dynamic>.from(rawAnalysis)
        : null;
    final rawInput = request['input'];
    final input = rawInput is Map ? Map<String, dynamic>.from(rawInput) : null;
    // 「始终允许」只覆盖本会话内同名的普通工具：危险 / 凭据命中与永不自动放行的
    // 工具（SetWorkspace / Cron / Task / 提问 / 计划 / 截图 / 脚本）仍然逐次询问。
    final dangerous = analysis?['dangerous'];
    final secrets = analysis?['secrets'];
    final rememberAllowed =
        _sessionAllowedTools.contains(toolName.trim()) &&
        canAlwaysAllowTool(toolName) &&
        !(dangerous is List && dangerous.isNotEmpty) &&
        !(secrets is List && secrets.isNotEmpty);
    // 白箱账本（W0）：先用同一条判定流水线定下「为什么」，自动放行与弹卡记同一种原因码。
    final why = describeBoundary(
      toolName: toolName,
      analysis: analysis,
      runMode: _settings.runMode,
    );
    if (!rememberAllowed &&
        !shouldAutoApprove(
          toolName: toolName,
          analysis: analysis,
          runMode: _settings.runMode,
        )) {
      // 弹卡前先记一条 ask；用户答复会再记一条 USER_*，两条构成完整证据链（v1 同语义）。
      _logBoundary(toolName, input, SecurityDecision.ask, why);
      return;
    }
    final toolUseId = request['tool_use_id'] is String
        ? request['tool_use_id'] as String
        : '';
    final sent = sendAgentLine(
      jsonEncode(approvalResponse(requestId, toolUseId, allow: true)),
    );
    if (!sent) {
      // 送不出去就保留卡片，让用户手动处理（不能假装已放行）。
      return;
    }
    _logBoundary(toolName, input, SecurityDecision.auto, why);
    for (final entry in _model.entries) {
      if (entry.kind == ChatEntryKind.approval &&
          entry.requestId == requestId &&
          !entry.handled) {
        entry.handled = true;
        entry.detail = '${entry.detail ?? ''}\n已自动放行（${_settings.runModeLabel}）'
            .trim();
      }
    }
  }

  /// 往白箱账本落一行（旁路；写盘失败静默）。
  ///
  /// `scope` 与 v1 同口径：有工作区就记工作区，否则 `system`。
  void _logBoundary(
    String toolName,
    Map<String, dynamic>? input,
    String decision,
    BoundaryWhy why,
  ) {
    if (toolName.trim().isEmpty) {
      return; // 没有工具名的一行在 Rust 侧会被拒；不要制造噪声
    }
    logSecurityDecision(
      tool: toolName,
      input: input,
      decision: decision,
      why: why,
      session: _model.sessionId ?? '',
      scope: _settings.workspace.isEmpty ? 'system' : _settings.workspace,
    );
  }

  /// 审批卡真的出现在界面上 / 一轮结束时响一声（与 v1 `notify_sound` 同一个音）。
  ///
  /// 自动放行不响（没有卡）；一批多条命令也只响一次（600ms 去抖）。
  void _maybeNotify(Map<String, dynamic> event) {
    final type = event['type'];
    if (type == 'control_request') {
      final hasPending = _model.entries.any(
        (entry) => entry.kind == ChatEntryKind.approval && !entry.handled,
      );
      if (!hasPending) {
        return;
      }
    } else if (type != 'result') {
      return;
    }
    final now = DateTime.now();
    final last = _lastNotifyAt;
    if (last != null &&
        now.difference(last) < const Duration(milliseconds: 600)) {
      return;
    }
    _lastNotifyAt = now;
    playNotifySound();
  }

  /// agent 的 `Preview` 工具事件 → 内嵌预览区标签（0ms，不再跨窗口排队）。
  ///
  /// 纯展示：预览区没打开时不抢焦点，只把指令排进 controller；用户下次打开
  /// 预览区时按原顺序补上（同一份 `SandboxController` 挂在 ChatPanel 状态上）。
  void _deliverPreviewRequests() {
    if (_model.previewRequests.isEmpty) {
      return;
    }
    final requests = List<Map<String, dynamic>>.of(_model.previewRequests);
    _model.previewRequests.clear();
    var wantsOpen = false;
    for (final request in requests) {
      final title = request['title'] is String
          ? (request['title'] as String).trim()
          : '';
      final kind = request['kind'] is String
          ? request['kind'] as String
          : 'file';
      final target = request['target'] is String
          ? request['target'] as String
          : '';
      if (target.isEmpty && kind != 'workspace') {
        continue;
      }
      _sandboxController.openTab(
        PreviewTabRequest(
          title: title.isEmpty ? kind : title,
          kind: kind,
          target: target,
        ),
      );
      if (request['auto'] != true) {
        wantsOpen = true;
      }
    }
    if (wantsOpen && !_previewOpen) {
      _ensurePreviewOpen();
    }
  }

  // ── 改动文件（会话内快照 / 审阅）────────────────────────────────

  /// 增量扫描 tool_use：写类工具立刻采一份「改动前」快照（工具还没执行）。
  ///
  /// 快照按**回合**分档（`turn` = 采集时已完成的助手消息条数）：回退到某一轮时，
  /// 只还原那一轮及之后改过的文件（v1 `revertFileSnapshots` 同口径）。
  ///
  /// **改动 / 预览只在 `tool_result` 成功后落地**：`tool_use` 在工具执行前就到，
  /// 拿它当「已修改」会把被拒绝 / 失败的写入也列出来。
  void _captureChanges() {
    if (_changeScanIndex > _model.entries.length) {
      // 回退 / 恢复历史会把条目截短，游标要回到能扫到的位置（重复由 id 集合挡住）。
      _changeScanIndex = 0;
    }
    // 关键：流式增量事件（每个 text/thinking delta）也会走到这里。没有新条目就
    // 直接返回，别为了「可能出现的写工具」每帧去扫一遍工作区状态。大项目根上
    // `readSandboxStatus()` 要遍历 5 万条，按事件频率调用会把 UI 线程钉死。
    if (_changeScanIndex >= _model.entries.length) {
      return;
    }
    // 下面两项都是惰性的：只有真的遇到写类工具 / 命令类工具时才付代价。
    String? workdirCache;
    String workdir() => workdirCache ??= _settings.workspace.isNotEmpty
        ? _settings.workspace
        : (readSandboxStatus()?.path ?? '');
    int? turnCache;
    int turn() => turnCache ??= _model.messages
        .where((m) => m.role == 'assistant')
        .length;
    var added = false;
    while (_changeScanIndex < _model.entries.length) {
      final entry = _model.entries[_changeScanIndex++];
      // 工具结果收口：写类工具确认成功后才记改动 / 刷预览；命令类用前后指纹做差。
      if (entry.kind == ChatEntryKind.toolResult) {
        _finalizeWriteResult(entry);
        _finalizeCommandOutput(entry);
        continue;
      }
      if (entry.kind != ChatEntryKind.toolUse) {
        continue;
      }
      final id = entry.toolUseId;
      // 命令类：执行前抓一次工作区指纹。**抓帧被预算截断就不做** —— 半份指纹
      // 比出来的差会漏报，宁可如实不列。
      if (id != null &&
          id.isNotEmpty &&
          (entry.toolName == 'Cmd' ||
              entry.toolName == 'PowerShell' ||
              entry.toolName == 'SandboxExec') &&
          !_cmdTrackedTools.contains(id) &&
          _cmdFingerprints.length < 4) {
        _cmdTrackedTools.add(id);
        final fingerprint = readWorkspaceFingerprint();
        if (fingerprint.ok && !fingerprint.truncated) {
          _cmdFingerprints[id] = fingerprint.entries;
        }
      }
      final paths = writeToolPaths(entry);
      if (paths.isEmpty) {
        continue;
      }
      if (id == null || id.isEmpty || !_snapshottedTools.add(id)) {
        continue;
      }
      final targets = <String>[];
      for (final path in paths) {
        final absolute = _absoluteAgentPath(path, workdir());
        if (snapshotChange(absolute, turn: turn(), session: _sessionKey)) {
          targets.add(absolute);
          added = true;
        }
      }
      if (targets.isNotEmpty) {
        _writeToolTargets[id] = targets;
      }
    }
    if (added && _todoOpen && _todoPage == 'files') {
      _computeChangeStats();
    }
  }

  /// agent 的工作区根：设置里的项目根优先，没有就回落到沙箱盘。
  ///
  /// 相对路径要解析成绝对路径、同一个文件的多种写法要合并，都拿它当基准
  /// （CMD-130A 的 `canonicalFileKey`）。
  String get _agentWorkspace => _settings.workspace.isEmpty
      ? (readSandboxStatus()?.path ?? '')
      : _settings.workspace;

  /// 写类工具成功收口：记文件、算 diff、刷新预览（失败 / 未执行一律不记）。
  void _finalizeWriteResult(ChatEntry result) {
    final id = result.toolUseId;
    if (id == null || id.isEmpty) {
      return;
    }
    final targets = _writeToolTargets.remove(id);
    if (targets == null || targets.isEmpty) {
      return;
    }
    if (result.text.startsWith('⚠')) {
      return; // 工具失败：文件状态未知，不冒充「已修改」
    }
    for (final absolute in targets) {
      _model.noteChangedFile(absolute, workspace: _agentWorkspace);
      _pendingChanges.add(absolute);
      _changeStats[absolute] = readChangeDiff(absolute, session: _sessionKey);
      _enqueueArtifactPreview(absolute, kind: 'change');
    }
    // CMD-130C：统计进了回合抽屉，缓存要跟着换代。
    _changeStatsRevision++;
    _sandboxController.refreshWorkspace();
    if (_todoOpen && _todoPage == 'files') {
      _computeChangeStats();
    }
  }

  /// 命令类工具收口：再抓一次指纹，把新增 / 改动的文件并进「改动文件」。
  ///
  /// **只列出来、不承诺还原**（没有前像）：这些路径进 `_cmdOutputs`，行上标「命令产出」。
  void _finalizeCommandOutput(ChatEntry entry) {
    final id = entry.toolUseId;
    if (id == null || id.isEmpty) {
      return;
    }
    final before = _cmdFingerprints.remove(id);
    if (before == null) {
      return;
    }
    final after = readWorkspaceFingerprint();
    if (!after.ok || after.truncated) {
      return;
    }
    final changed = diffWorkspaceFingerprints(before, after.entries);
    if (changed.isEmpty) {
      return;
    }
    final workspace = _settings.workspace.isEmpty
        ? (readSandboxStatus()?.path ?? '')
        : _settings.workspace;
    var added = false;
    final inlinePaths = <String>[];
    for (final relative in changed) {
      // 构建 / 缓存目录里的文件不是「AI 改的」：`cargo test`、`flutter build` 会往
      // `target/`、`build/`、`.dart_tool/` 写几万个文件，全塞进「改动文件」会把用户
      // 真正的改动淹掉，还会在 Preview 里刷出一堆标签（CMD-130A）。
      if (isBuildOrCachePath(relative)) {
        continue;
      }
      // 指纹只认 mtime + size：**读**一个文件也会刷新其中一项，`cargo test` 会重写
      // 一堆清单 / 锁文件 / 数据库。判据因此要回到「这一轮真的写过它没有」：
      //   · 写类工具（`Write` / `Edit` / `NotebookEdit` / `ApplyPatch`）在本轮写过它
      //     ⇒ 已经是真实改动，走 `_finalizeWriteResult`，这里别重复记；
      //   · 整轮没有任何写类工具碰过它 ⇒ 它只是被命令「动」了一下（编译 / 读 / 索引），
      //     不进改动文件。
      // 用户口径（2026-12-05）：一回合实际只改 3 个文件，卡里列了十几个 —— 多出来的
      // 全是这一类。
      if (!_touchedByWriteTool(relative, workspace)) {
        continue;
      }
      final absolute = _absoluteAgentPath(relative, workspace);
      final key = canonicalFileKey(absolute, workspace);
      if (key.isEmpty || !_cmdOutputs.add(key)) {
        continue;
      }
      inlinePaths.add(absolute);
      _model.noteChangedFile(absolute, workspace: workspace);
      _enqueueArtifactPreview(absolute, kind: 'file');
      added = true;
    }
    if (inlinePaths.isNotEmpty) {
      // CMD-070B：命令写出的文件也在对话流里补一张内联卡（Write / Edit 同形态）。
      _cmdOutputChanges[id] = inlinePaths;
    }
    if (added && _todoOpen && _todoPage == 'files') {
      _computeChangeStats();
    }
  }

  /// 相对路径按 agent 的 cwd（沙箱盘）解析成绝对路径；盘符 / UNC 原样返回。
  String _absoluteAgentPath(String path, String workdir) {
    final normalized = path.replaceAll('/', r'\');
    final absolute =
        RegExp(r'^[A-Za-z]:\\').hasMatch(normalized) ||
        normalized.startsWith(r'\\');
    if (absolute || workdir.isEmpty) {
      return path;
    }
    return '$workdir\\$normalized';
  }

  /// 本轮有没有写类工具真的写过 [relative]。
  ///
  /// 与 `chat_model.dart` 的 `writeToolPaths` 同一口径（那里是路径提取的唯一入口）：
  /// 只认 `Write` / `Edit` / `NotebookEdit` / `ApplyPatch` 的精确路径，命令类不推断。
  /// 比较一律过 `canonicalFileKey` —— 工具参数里的写法（相对 / 绝对 / 盘符大小写）
  /// 和工作区指纹返回的相对路径不是同一个字符串。
  bool _touchedByWriteTool(String relative, String workspace) {
    if (workspace.isEmpty) {
      return false;
    }
    final target = canonicalFileKey(
      _absoluteAgentPath(relative, workspace),
      workspace,
    );
    if (target.isEmpty) {
      return false;
    }
    for (final entry in _model.entries) {
      if (entry.kind != ChatEntryKind.toolUse) {
        continue;
      }
      for (final path in writeToolPaths(entry)) {
        if (canonicalFileKey(path, workspace) == target) {
          return true;
        }
      }
    }
    return false;
  }

  /// 打开「改动文件」页时算一次增删行数（读盘 + LCS，别放在每帧里）。
  ///
  /// 读不到 diff（没有快照 / 无桥接）不是错误：历史会话的文件照样列出来，
  /// 只是行上标「已无快照」，不假装还能还原（与「命令产出」同一条口径）。
  void _computeChangeStats() {
    // CMD-130C：增删行数会进「改动文件抽屉」，统计变了缓存必须换代。
    _changeStatsRevision++;
    for (final path in _model.changedFiles) {
      final diff = readChangeDiff(path, session: _sessionKey);
      if (diff == null) {
        _changeStats.remove(path);
        _noSnapshot.add(path);
      } else {
        _noSnapshot.remove(path);
        _changeStats[path] = diff;
      }
    }
  }

  /// 底部状态条的可见性防抖（CMD-070B）。
  ///
  /// 原因：`TodoWrite` 在回合收口前后会有一两拍短暂发来空清单（模型正在重写计划），
  /// 直接按 `isEmpty` 画/不画会让输入区上方的条「跳一下」。这里要求**连续 2 次轮询**
  /// 都为空才隐藏；一旦有内容立刻显示。签名没变时不做 `setState`，避免每秒白重建。
  void _refreshTodoStripStability() {
    // CMD-129A：先把「预填 vs 真实清单」对账，再决定这条状态条画什么。
    _reconcileSeededTodos();
    final hasContent = _hasStripContent;
    if (hasContent) {
      _stripEmptyPolls = 0;
      final signature = _stripSignature;
      if (!_stripStableVisible || signature != _stripStableSignature) {
        setState(() {
          _stripStableVisible = true;
          _stripStableSignature = signature;
        });
      }
      return;
    }
    _stripEmptyPolls++;
    if (_stripStableVisible && _stripEmptyPolls >= 2) {
      setState(() {
        _stripStableVisible = false;
        _stripStableSignature = '';
      });
    }
  }

  bool get _hasStripContent {
    // CMD-073：只要 AI 在跑，底部状态条常驻（不因待办短暂清空而闪一下）。
    if (_model.busy) {
      return true;
    }
    final hasIncompleteTodos = _model.todos.any(
      (todo) => todo.status != 'completed',
    );
    final liveTasks = _taskItems
        .where((item) => item.isPending || item.isRunning)
        .length;
    // 收口后只有「还有事要做」才保留：未审阅的改动文件 / 未完成待办 / 后台命令或任务。
    return _model.changedFiles.isNotEmpty ||
        hasIncompleteTodos ||
        _model.backgroundCommands.isNotEmpty ||
        liveTasks > 0;
  }

  String get _stripSignature {
    final todos = _model.todos
        .map((todo) => '${todo.content}:${todo.status}')
        .join('|');
    return '$todos#${_model.changedFiles.length}'
        '#${_model.backgroundCommands.length}#${_cronJobs.length}'
        '#${_taskItems.length}#$_activityCount';
  }

  /// 待办清单自身的签名（不含改动文件 / 后台命令等旁路内容）。
  String get _todoOnlySignature =>
      _model.todos.map((todo) => '${todo.content}:${todo.status}').join('|');

  static String _seedSignatureOf(List<String> items) => <String>[
    for (var i = 0; i < items.length; i++)
      '${items[i]}:${i == 0 ? 'in_progress' : 'pending'}',
  ].join('|');

  /// CMD-129A：编排派发时按收敛清单**立刻**预填待办条。
  ///
  /// 之前这条条要等 `core-agent` 第一个 `TodoWrite` SSE 才出现，用户盯着空白
  /// 输入区等十几秒；预填只是一份占位，真实清单到达即原地接管（见
  /// [_reconcileSeededTodos]）。[items] 为空 = 这次派发没有清单，撤掉占位。
  void _seedTodoStrip(List<String>? items) {
    if (items == null || items.isEmpty) {
      if (_todosSeededFromPlan) {
        _todosSeededFromPlan = false;
        _seededTodoSignature = '';
        _sawBusySinceSeed = false;
        _model.todos.clear();
      }
      return;
    }
    _seededTodoSignature = _seedSignatureOf(items);
    _todosSeededFromPlan = true;
    _sawBusySinceSeed = false;
    _model.todos
      ..clear()
      ..addAll(<TodoItem>[
        for (var i = 0; i < items.length; i++)
          TodoItem(
            content: items[i],
            status: i == 0 ? 'in_progress' : 'pending',
          ),
      ]);
    // 预填即内容：别让防抖把这条刚点亮的待办条按「空」轮询掉。
    _stripEmptyPolls = 0;
    _stripStableVisible = true;
    _stripStableSignature = _stripSignature;
  }

  /// 预填与真实清单的对账：真 `TodoWrite` 一到就交棒，回合空手收口就撤占位。
  void _reconcileSeededTodos() {
    if (!_todosSeededFromPlan) {
      return;
    }
    if (_todoOnlySignature != _seededTodoSignature) {
      _todosSeededFromPlan = false;
      _seededTodoSignature = '';
      _sawBusySinceSeed = false;
      return;
    }
    if (_model.busy) {
      _sawBusySinceSeed = true;
      return;
    }
    if (!_sawBusySinceSeed) {
      return;
    }
    // 跑完一整轮都没发过 TodoWrite ⇒ 预填不是这次的真实计划，撤掉它。
    _todosSeededFromPlan = false;
    _seededTodoSignature = '';
    _sawBusySinceSeed = false;
    _model.todos.clear();
    setState(() {});
  }

  /// 预览窗里「全部应用 / 撤销」后，抽屉靠落盘标记每秒比对一次。
  void _refreshChangeState() {
    _refreshTodoStripStability();
    if (!mounted || _model.changedFiles.isEmpty) {
      return;
    }
    final pending = <String>{
      for (final path in _model.changedFiles)
        if (isChangePending(path, session: _sessionKey)) path,
    };
    final same =
        pending.length == _pendingChanges.length &&
        pending.every(_pendingChanges.contains);
    if (same) {
      return;
    }
    setState(() {
      _pendingChanges = pending;
      _changeStats.clear();
    });
    if (_todoOpen && _todoPage == 'files') {
      _computeChangeStats();
    }
  }

  /// 预览窗「添加到对话」：同一个 `lunac_core.dll` 静态队列，`take` 即排空。
  ///
  /// 与主窗 `search_page` 的轮询共用一个队列（那边只在对话窗未开时才取），
  /// 所以不会两边都加；已存在的路径直接跳过，避免重复气泡。
  void _pollAttachments() {
    if (!mounted) {
      return;
    }
    _attachPaths(takeChatAttachments());
  }

  /// 把一批路径加进附件并插到光标处（拖放 / 粘贴文件 / 预览窗「添加到对话」共用）。
  void _attachPaths(List<String> paths) {
    if (!mounted || paths.isEmpty) {
      return;
    }
    final existing = {for (final path in _attachments) path.toLowerCase()};
    final added = <String>[
      for (final path in paths)
        if (path.isNotEmpty && existing.add(path.toLowerCase())) path,
    ];
    if (added.isEmpty) {
      return;
    }
    setState(() {
      _attachments.addAll(added);
    });
    _scrollToEnd(force: true);
  }

  /// 移除一个附件胶囊（× 按钮）。正文里手打的同路径占位符也一并删掉，
  /// 否则「胶囊没了但文件还跟着发」会让人以为移除失败。
  void _removeAttachment(String path) {
    setState(() {
      _attachments.removeWhere(
        (item) => item.toLowerCase() == path.toLowerCase(),
      );
      final token = attachToken(path);
      if (_input.text.contains(token)) {
        _input.text = _input.text.replaceAll(token, '').replaceAll('  ', ' ');
      }
    });
  }

  /// Ctrl+V：先看剪贴板里有没有文件（`CF_HDROP`），没有就按普通文本粘贴。
  ///
  /// 为什么自己粘文本：按键处理器里拿剪贴板是异步的，不能「先放行、发现是文件再撤」，
  /// 所以统一接管 —— 有文件插胶囊，没文件就把文本插到光标处（行为与默认粘贴一致）。
  Future<void> _pasteIntoInput() async {
    // 先看 Rust 侧的完整负载：CF_HDROP（复制的文件）与 CF_DIB（截图 / 图片）都能接。
    // 只读 `readClipboardFiles` 会漏掉「复制了一张图」——用户反馈的「粘贴加不了附件」
    // 就是这条路径。图片会按内容寻址落到 `temp\clipboard\`（见 clipboard_payload.rs）。
    final payload = readClipboardPayload();
    if (!mounted) {
      return;
    }
    if (payload.kind == ClipboardPayloadKind.files ||
        payload.kind == ClipboardPayloadKind.image) {
      _attachPaths(payload.paths);
      return;
    }
    // 旧桥 / 通道兜底（FFI 不可用时仍能粘文件）。
    final files = await readClipboardFiles();
    if (!mounted) {
      return;
    }
    if (files.isNotEmpty) {
      _attachPaths(files);
      return;
    }
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    final text = data?.text;
    if (!mounted || text == null || text.isEmpty) {
      return;
    }
    final selection = _input.selection;
    final base = selection.isValid
        ? selection
        : TextSelection.collapsed(offset: _input.text.length);
    final next = _input.text.replaceRange(base.start, base.end, text);
    _input.value = TextEditingValue(
      text: next,
      selection: TextSelection.collapsed(offset: base.start + text.length),
    );
  }

  // ── 定时任务（§待办 3-28.16：让 cron 进活动面板）────────────────────
  //
  // 「查看 / 下次运行时刻 / 立即运行」都在前端；**创建与删除仍归 agent**（`CronCreate` /
  // `CronDelete` 写 `ModuleData/tasks/cron.json`），前端不直接改定义文件。

  /// 刷新定时任务缓存（5 秒一次；内容没变就不 setState）。
  void _refreshCronJobs() {
    final jobs = readCronJobs().jobs;
    if (!mounted) {
      return;
    }
    if (_cronSignature(_cronJobs) == _cronSignature(jobs)) {
      return;
    }
    setState(() => _cronJobs = jobs);
  }

  /// 只比较界面上会变的东西：增删 / 启停 / 下次时间 / 上次结果。
  String _cronSignature(List<CronJob> jobs) => jobs
      .map(
        (job) =>
            '${job.id}|${job.enabled}|${job.autoDisabled}|'
            '${job.nextRunAtLocal}|${job.lastStatus}|${job.lastError}|${job.runCount}',
      )
      .join('\n');

  /// 立即跑一次（阻塞到跑完 ⇒ 桥接里已经放进 isolate）。
  ///
  /// 回合进行中禁用：定时任务是「另一个 agent 进程」，与当前回合并发跑会白白多烧一份
  /// token，也容易和文件快照互相踩。
  Future<void> _runCronNow(CronJob job) async {
    if (_cronRunning != null || _model.busy) {
      return;
    }
    setState(() => _cronRunning = job.id);
    final result = await runCronJobNow(job.id);
    if (!mounted) {
      return;
    }
    setState(() => _cronRunning = null);
    if (result.ok) {
      _model.addNotice('已运行定时任务：${_oneLine(job.prompt)}');
    } else {
      _model.addError('定时任务运行失败：${result.error}');
    }
    _refreshCronJobs();
  }

  /// 启用 / 停用一条定时任务（与设置页同一个 ABI；重新启用会清掉自动停用）。
  Future<void> _toggleCronEnabled(CronJob job) async {
    if (_cronToggling != null) {
      return;
    }
    final enabled = !job.enabled;
    setState(() => _cronToggling = job.id);
    final result = await setCronEnabled(job.id, enabled);
    if (!mounted) {
      return;
    }
    setState(() => _cronToggling = null);
    if (result.ok) {
      _model.addNotice(
        enabled
            ? '已启用定时任务：${_oneLine(job.prompt)}'
            : '已停用定时任务：${_oneLine(job.prompt)}',
      );
    } else {
      _model.addError('定时任务启停失败：${result.error}');
    }
    _refreshCronJobs();
  }

  // ── 后台任务队列（§待办 3-28.16 ①：让队列进活动面板）──────────────────
  //
  // 入队仍归 agent（`TaskEnqueue` 写 `ModuleData/tasks/queue.json`）；前端只做
  // 「看状态 / 取消 pending」，**不直接改队列文件**（与 cron 同一条分工）。

  /// 刷新任务队列缓存（5 秒一次；内容没变就不 setState）。
  void _refreshTaskQueue() {
    final items = readTaskQueue().items;
    if (!mounted) {
      return;
    }
    if (_taskSignature(_taskItems) == _taskSignature(items)) {
      return;
    }
    setState(() => _taskItems = items);
  }

  /// 只比较界面上会变的东西：状态 / 轮次 / 摘要 / 错误。
  String _taskSignature(List<TaskItem> items) => items
      .map(
        (item) =>
            '${item.id}|${item.status}|${item.round}|'
            '${item.summary}|${item.error}|${item.updatedAt}',
      )
      .join('\n');

  /// 取消一条排队中的任务（running 会被 Rust 侧按拒绝处理）。
  Future<void> _cancelTask(TaskItem item) async {
    if (_taskCancelling != null) {
      return;
    }
    setState(() => _taskCancelling = item.id);
    final result = await cancelTask(item.id);
    if (!mounted) {
      return;
    }
    setState(() => _taskCancelling = null);
    if (result.ok) {
      _model.addNotice('已取消排队任务：${_oneLine(item.prompt)}');
    } else {
      _model.addError('取消任务失败：${result.error}');
    }
    _refreshTaskQueue();
  }

  /// 新对话 / 切换历史 / 删除当前会话：扫描游标与统计一起清掉。
  ///
  /// **不清盘上的快照**（v1 `snapshots.rs` 的 per-session frames 语义）：每个会话
  /// 一份快照，切回历史会话时还要能回退它改过的文件；真正该丢的只有「会话被删了」
  /// 那一种情况，走 `pruneChangeSessions`。
  void _resetChangeTracking() {
    _changeScanIndex = 0;
    _snapshottedTools.clear();
    _writeToolTargets.clear();
    _changeStats.clear();
    _noSnapshot.clear();
    _pendingChanges = <String>{};
    // 命令产出是**会话内**的派生视图：换会话 / 新对话时一并清掉（换会话不该继承
    // 上一个会话的「命令产出」标签）。
    _cmdFingerprints.clear();
    _cmdTrackedTools.clear();
    _cmdOutputs.clear();
    _cmdOutputChanges.clear();
    // CMD-070B：换会话 / 新对话回到「只画最新 1 轮」。
    _visibleTurns = 1;
    _hiddenTurnCount = 0;
    _loadingOlderTurn = false;
    _stripStableVisible = false;
    _stripEmptyPolls = 0;
  }

  /// AI 产出 / 修改文件 → 预览队列。绝对路径原样引用，**不移动、不复制源文件**。
  /// 同一路径的标签由预览窗按 `kind:target` 去重；这里只管入队。
  void _enqueueArtifactPreview(String absolute, {required String kind}) {
    final target = absolute.trim();
    if (target.isEmpty) {
      return;
    }
    final name = target.split(RegExp(r'[\\/]')).last;
    _model.previewRequests.add({
      'title': name.isEmpty ? target : name,
      'kind': kind,
      'target': target,
      'auto': true,
    });
  }

  /// 点「改动文件」里的一行 / 对话流里的文件卡：打开左侧内嵌预览并跳到该文件。
  void _openChangePreview(String path) {
    _ensurePreviewOpen();
    _sandboxController.openChange(path);
  }

  /// 点正文 / 思考 / 工具卡 / 压缩卡里的本机文件链接：直接在左侧内嵌预览打开，
  /// **不走系统默认程序**（CMD-070B）。
  void _openFilePreview(String path) {
    final target = path.trim();
    if (target.isEmpty) {
      return;
    }
    _ensurePreviewOpen();
    _sandboxController.openFile(target);
  }

  /// 点正文 / 工具输出里的 URL：在预览区打开对应 URL 标签。
  void _openUrlPreview(String url) {
    final uri = Uri.tryParse(url);
    final title = uri == null
        ? '预览: URL'
        : (uri.path.isEmpty ? '预览: ${uri.host}' : '预览: ${uri.host}${uri.path}');
    _ensurePreviewOpen();
    _sandboxController.openTab(
      PreviewTabRequest(title: title, kind: 'url', target: url),
    );
  }

  /// 打开左侧内嵌预览（已开则保持当前标签）。
  void _ensurePreviewOpen() {
    if (_previewOpen) {
      return;
    }
    _setPreviewOpen(true);
  }

  /// 开关内嵌预览区。
  ///
  /// CMD-102：预览是**同一个 78% × 80% 窗口**里的一块内嵌画布，切换只在
  /// Flutter 内部用 200ms 动画展开 / 收起左栏，绝不 resize OS HWND。
  void _setPreviewOpen(bool open) {
    if (_previewOpen == open) {
      return;
    }
    setState(() => _previewOpen = open);
  }

  void _closeEmbeddedPreview() => _setPreviewOpen(false);

  /// 恢复上次拖出的预览区宽度（CMD-070B：`plugin_kv` 命名空间 `ai`）。
  ///
  /// 只做静态夹取；真实窗口边界由 `_buildPreviewRow` 的 `LayoutBuilder` 再夹一次，
  /// 所以这里读到离谱的旧值也不会把聊天侧挤没。
  void _restoreLayoutState() {
    final injected = widget.loadLayout?.call(_previewWidthKey);
    if (injected != null) {
      final value = double.tryParse(injected);
      if (value != null && value.isFinite) {
        _previewWidth = value.clamp(220.0, 1600.0);
      }
      return;
    }
    final stored = readPluginKv(_layoutStateId, _previewWidthKey);
    if (stored.ok && stored.found) {
      final value = stored.value;
      final width = value is num
          ? value.toDouble()
          : (value is String ? double.tryParse(value) : null);
      if (width != null && width.isFinite) {
        _previewWidth = width.clamp(220.0, 1600.0);
      }
    }
  }

  /// 拖完分隔条立刻落盘（拖的过程中不写，避免每个像素一次 FFI）。
  void _savePreviewWidth() {
    final text = '${_previewWidth.round()}';
    final injected = widget.saveLayout;
    if (injected != null) {
      injected(_previewWidthKey, text);
      return;
    }
    writePluginKv(
      id: _layoutStateId,
      key: _previewWidthKey,
      value: _previewWidth.round(),
    );
  }

  /// 预览标签里显示的相对路径：在工作区内就截掉工作区前缀。
  String _relativePathFor(String path) {
    final base = _settings.workspace.trim();
    if (base.isEmpty) {
      return path;
    }
    final normalizedBase = base
        .replaceAll('/', r'\')
        .replaceFirst(RegExp(r'\\+$'), '');
    final normalizedPath = path.replaceAll('/', r'\');
    if (normalizedPath.toLowerCase().startsWith(
      '${normalizedBase.toLowerCase()}\\',
    )) {
      return normalizedPath.substring(normalizedBase.length + 1);
    }
    return path;
  }

  /// 一轮结束（`result`）把用量追加进本地日志（v1 `appendUsageLog` 同口径）。
  /// 没有模型名时宁可漏记，也不写一条「—」的错账。
  void _recordUsage(Map<String, dynamic> event) {
    if (event['type'] != 'result') {
      return;
    }
    final usage = event['usage'];
    final model = _model.modelName;
    if (usage is! Map || model == null || model.isEmpty) {
      return;
    }
    appendUsageRecord(
      model: model,
      usage: Map<String, dynamic>.from(usage),
      sessionId: event['session_id'] is String
          ? event['session_id'] as String
          : '',
    );
  }

  void _onEvent(Map<String, dynamic> event) {
    if (!mounted) {
      return;
    }
    // CMD-120A2：记下「后端最后一次说话」的时刻，忙态看门狗据此判断真的没动静了。
    _lastAgentEventAt = DateTime.now();
    final wasBusy = _model.busy;
    // 「这一轮是用户主动停的」必须在清标志**之前**记下来：队列出队要靠它判断
    // （CMD-043：用户停止 / 暂停后不自动发下一条）。
    final wasStopping = _stopping;
    // 模型立刻吸收事件（副作用都在 `_consumeEvent` 里、必须按序执行），
    // 但重建合并到下一帧：流式时一个回合能连发几十个增量事件，每个都
    // `setState` 就是几十次整棵树重建（P1-4 / P1-6）。
    try {
      _consumeEvent(event);
    } catch (error, stack) {
      // CMD-064：折叠单条事件抛异常时，原实现会让这次回调中途退出（不落 `result`），
      // `busy` 就永远停在 true。这里记日志 + 立即恢复输入栏，保证「异常路径也发得出」。
      hostLogError('[chat] 折叠 agent 事件失败: $error\n$stack');
      _recoverFromAgentLoss('事件处理失败');
      _scheduleChatFrame();
      return;
    }
    // CMD-038：「正在停止…」的解除点。`busy` 落下 = 本回合真的收口了（无论是
    // `result{paused}`、正常完成，还是错误收尾）—— 光标必须马上回到可输入状态，
    // 否则用户会看到一个永远转下去的圈。
    if (_stopping && !_model.busy) {
      _stopping = false;
    }
    // CMD-053：这一轮真的收口了 ⇒ 兜底闸不必再开火（正常路径走的就是这里）。
    if (!_model.busy) {
      _stopFallbackTimer?.cancel();
      _stopFallbackTimer = null;
    }
    // CMD-130C：流式期间按 60ms 节流重绘，收口那一拍仍然立即刷（用户要看到终态）。
    if (_model.busy) {
      _scheduleStreamFrame();
    } else {
      _scheduleChatFrame();
    }
    // 流式忙态同步给宿主调度器：忙时定时任务记 `skipped_busy`，不排队、不并发跑 agent。
    _syncCronBusy();
    // CMD-120A2：忙态期间常驻看门狗；本轮收口就立刻收闸（不给它空转的机会）。
    if (_model.busy) {
      _armBusyWatchdog();
    } else {
      _cancelBusyWatchdog();
    }
    // `/compact` 在**空闲**时收到回执：下面两条持久化分支都不覆盖这条路径 ——
    // 它们只管「回合收口」和「流式中」，而空闲压缩既不 busy 也没收口 ⇒ 卡片只活在内存里，
    // 切会话 / 重启就没了。这里补一次立即落盘（CMD-045 修的就是这个空档）。
    if (!wasBusy && !_model.busy && isCompactionEvent(event)) {
      _persistTimer?.cancel();
      _persistTimer = null;
      _persist();
    }
    // 一轮结束（busy true → false）时立刻落盘一次，历史列表里马上能看到。
    if (wasBusy && !_model.busy) {
      _persistTimer?.cancel();
      _persistTimer = null;
      _persist();
      _speakPetReply();
      // 队列自动出队（CMD-043）：只有「干净收口」才自动发下一条。用户按停止 /
      // 暂停（`result{paused}` 或本地 `_stopping`）时保留队列，等用户自己决定 ——
      // 否则一按停止就冒出下一条提问。
      _dequeueAfterTurn(event, wasStopping: wasStopping);
      // CMD-053：回合中途改过的设置现在才真正落地 —— 这一轮已经收口，重启不会
      // 腰斩任何工作。放在出队**之后**：刚出队的那条会先发出去，重启再把它灌回
      // 新进程的历史里（`_restartAgent` 自己会 `_syncAgentHistory()`）。
      if (_pendingAgentRestart) {
        _restartAgent();
      }
    } else if (wasBusy || _model.busy) {
      // 流式中：节流落盘，防止强制结束 / 闪退把本回合整体吞掉。
      _schedulePersist();
    }
    if (wasBusy || _model.busy) {
      _scrollToEnd();
    }
  }

  /// 队列自动出队（CMD-043）。
  ///
  /// 只在「这一轮干净收口」时把首条待发送消息发出去：`result{paused}`、`is_error`、
  /// 或用户按过停止 / 暂停，都保留队列 —— 用户按下停止的意思是「先别继续」，
  /// 这时候冒出下一条提问是最糟的交互。
  void _dequeueAfterTurn(
    Map<String, dynamic> event, {
    bool wasStopping = false,
  }) {
    if (_model.queuedMessages.isEmpty) {
      return;
    }
    if (!shouldDequeueAfterTurn(
      event: event,
      wasStopping: wasStopping,
      stopping: _stopping,
    )) {
      return;
    }
    _sendNextQueued();
  }

  /// 一帧只重建一次：流式增量的 `setState` 全部合并到下一帧。
  ///
  /// 只做「要不要再刷一帧」的判断，不改任何模型数据 —— 所以后置的
  /// `_syncCronBusy` / 落盘 / 滚动逻辑照旧按事件顺序执行。
  void _scheduleChatFrame() {
    if (_chatFrameScheduled) {
      return;
    }
    _chatFrameScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _chatFrameScheduled = false;
      if (!mounted) {
        return;
      }
      setState(() {});
    });
  }

  /// 流式增量的**节流**重绘（CMD-130C）。
  ///
  /// 一个 token 一段事件，60fps 地整面板重建把 CPU / GPU 顶到 20% —— 而屏幕上真正
  /// 变化的只有最后那条正在长的消息。这里把重绘压到 ~16fps（60ms 一帧）：肉眼仍是
  /// 连续打字效果，GPU 负载掉一个数量级。
  ///
  /// 与 [_scheduleChatFrame] 分工：后者管「同一帧内合并」，这里管「跨帧降频」。
  /// 首段 / 收尾这类一次性变化仍走 `_scheduleChatFrame` 立即生效。
  static const Duration _streamFrameInterval = Duration(milliseconds: 60);
  DateTime? _lastStreamFrameAt;
  Timer? _streamFrameTimer;

  void _scheduleStreamFrame() {
    final now = DateTime.now();
    final last = _lastStreamFrameAt;
    if (last == null ||
        now.difference(last) >= _streamFrameInterval) {
      _lastStreamFrameAt = now;
      _streamFrameTimer?.cancel();
      _streamFrameTimer = null;
      _scheduleChatFrame();
      return;
    }
    if (_streamFrameTimer != null) {
      return;
    }
    final wait = _streamFrameInterval - now.difference(last);
    _streamFrameTimer = Timer(wait, () {
      _streamFrameTimer = null;
      if (!mounted || _disposing) {
        return;
      }
      _lastStreamFrameAt = DateTime.now();
      _scheduleChatFrame();
    });
  }

  /// 把「本轮是否还在流式跑」告诉宿主调度器（`cron.rs` 的 `BUSY` 标记）。
  ///
  /// 只在值变化时过 FFI：每个 stream 事件都调一次，但绝大多数是空操作。
  void _syncCronBusy() {
    if (_model.busy == _cronBusy) {
      return;
    }
    _cronBusy = _model.busy;
    setCronBusy(_cronBusy);
  }

  // ── 斜杠命令（只在输入框生效，不进模型、不写历史）────────────────
  //
  // 口径与 v1 `parseSlashCommand` 一致：trim 后首字符 `/`、命令名到第一个空白为止、
  // 大小写不敏感；**命中已知集合才拦截**，未识别的 `/xxx` 当普通文本发送。

  // 命令表（CMD-044）：会话与上下文 / 运行开关 / 工作区与工具三组。
  //
  // `fill` 是采纳后填进输入框的文本（带尾空格 = 后面还能补子命令）；
  // `name` 是**规范名**，`aliases` 里的写法由 [_canonicalSlash] 折算过来。
  static const List<_SlashItem> _slashItems = [
    // ── 会话与上下文 ──────────────────────────────────────────────
    _SlashItem(
      '/new',
      'new',
      '新建对话（清空当前上下文）',
      aliases: ['clear'],
      category: '会话与上下文',
    ),
    _SlashItem(
      '/sessions',
      'sessions',
      '打开 / 切换历史对话',
      aliases: ['resume'],
      category: '会话与上下文',
    ),
    _SlashItem('/fork', 'fork', '从当前对话分叉一条新会话', category: '会话与上下文'),
    _SlashItem('/compact ', 'compact', '立即压缩上下文（可跟关注点）', category: '会话与上下文'),
    _SlashItem(
      '/undo',
      'undo',
      '回退最近一轮提问（需确认）',
      aliases: ['rewind'],
      category: '会话与上下文',
    ),
    _SlashItem('/export', 'export', '导出当前会话为 Markdown', category: '会话与上下文'),
    _SlashItem('/btw ', 'btw', '侧对话：另开一条只读通道顺手问一句（可跟问题）', category: '会话与上下文'),
    _SlashItem('/status', 'status', '输出当前状态摘要', category: '会话与上下文'),
    _SlashItem(
      '/cost',
      'cost',
      '本会话 Token 与缓存命中',
      aliases: ['usage'],
      category: '会话与上下文',
    ),
    // ── 运行开关（原「更多设置」里的开关都挪到这里）────────────────
    _SlashItem('/mode ', 'mode', '查看 / 切换命令审批方式', category: '运行开关'),
    _SlashItem(
      '/profile ',
      'profile',
      '查看 / 切换权限档位（会重启 AI）',
      aliases: ['permissions'],
      category: '运行开关',
    ),
    _SlashItem('/think ', 'think', '查看 / 开关深度思考', category: '运行开关'),
    _SlashItem(
      '/second-review ',
      'second-review',
      '查看 / 开关第二模型预审',
      aliases: ['review-guard'],
      category: '运行开关',
    ),
    _SlashItem(
      '/skill-memory ',
      'skill-memory',
      '查看 / 开关技能记忆',
      category: '运行开关',
    ),
    _SlashItem('/ptc ', 'ptc', '查看 / 开关脚本批处理', category: '运行开关'),
    _SlashItem('/fold ', 'fold', '查看 / 切换细节折叠时机', category: '运行开关'),
    // ── 工作区、工具与工作流 ──────────────────────────────────────
    _SlashItem(
      '/workspace ',
      'workspace',
      '查看 / 打开 / 选择工作区',
      category: '工作区、工具与工作流',
    ),
    _SlashItem(
      '/tools ',
      'tools',
      '查看 / 启停工具黑名单（会重启 AI）',
      category: '工作区、工具与工作流',
    ),
    _SlashItem('/mcp', 'mcp', '打开远端 mcp.json', category: '工作区、工具与工作流'),
    _SlashItem('/skills', 'skills', '列出已安装技能', category: '工作区、工具与工作流'),
    _SlashItem('/persona ', 'persona', '查看 / 恢复内置人格', category: '工作区、工具与工作流'),
    _SlashItem('/memory ', 'memory', '查看 / 清空长期记忆', category: '工作区、工具与工作流'),
    _SlashItem(
      '/security ',
      'security',
      '安全记录 / 导出账本 / 预演命令',
      category: '工作区、工具与工作流',
    ),
    _SlashItem('/diff', 'diff', '查看本轮改动文件', category: '工作区、工具与工作流'),
    _SlashItem('/review', 'review', '让 AI 审查工作区代码', category: '工作区、工具与工作流'),
    _SlashItem(
      '/init',
      'init',
      '让 AI 扫描工作区并整理 AGENTS.md',
      category: '工作区、工具与工作流',
    ),
    _SlashItem('/goal ', 'goal', '查看 / 创建长期任务（定时任务）', category: '工作区、工具与工作流'),
    _SlashItem('/help ', 'help', '列出全部命令或查看单条', category: '帮助'),
  ];

  /// 规范名 + 全部别名 ⇒ 规范名（`/clear` → `new`）。未知名字不进表。
  ///
  /// 名字带 `Alias` 是为了避开同名的实例字段 `_slashIndex`（候选菜单里当前高亮那一行）。
  static final Map<String, String> _slashAliasIndex = {
    for (final item in _slashItems) item.name: item.name,
    for (final item in _slashItems)
      for (final alias in item.aliases) alias: item.name,
  };

  /// 把命令表按分组排成 `标题 → 条目`（帮助文本与候选菜单共用一份）。
  static List<({String category, List<_SlashItem> items})> get _slashGroups {
    final order = <String>[];
    final buckets = <String, List<_SlashItem>>{};
    for (final item in _slashItems) {
      if (!buckets.containsKey(item.category)) {
        order.add(item.category);
        buckets[item.category] = <_SlashItem>[];
      }
      buckets[item.category]!.add(item);
    }
    return [
      for (final category in order)
        (category: category, items: buckets[category]!),
    ];
  }

  static _SlashItem? _slashItemOf(String name) {
    for (final item in _slashItems) {
      if (item.name == name) {
        return item;
      }
    }
    return null;
  }

  /// 光标前文本是否处于「命令位置」；是则返回待过滤的命令名前缀（小写）。
  ///
  /// 单行输入框：整段文本即光标前文本（`^\s*\/\S*$`，出现空格即收起菜单）。
  static final RegExp _slashPattern = RegExp(r'^\s*/(\S*)$');

  static String? _slashQuery(String text) {
    // 快径（CMD-043）：绝大多数按键的文本不是命令。先扫掉前导空白，第一个有效字符
    // 不是 `/` 就直接返回 —— 长段落打字时连正则都不用启动（也不 copy 字符串）。
    var index = 0;
    while (index < text.length) {
      final unit = text.codeUnitAt(index);
      if (unit != 0x20 && unit != 0x09 && unit != 0x0A && unit != 0x0D) {
        break;
      }
      index++;
    }
    if (index >= text.length || text.codeUnitAt(index) != 0x2F) {
      return null;
    }
    final match = _slashPattern.firstMatch(text);
    return match?.group(1)?.toLowerCase();
  }

  void _onInputChanged() {
    // CMD-101：普通打字（不是 `/` 开头、当前也没有命令候选）立刻返回 ——
    // 这个监听器每次按键都会触发，而绝大多数输入都与斜杠菜单无关；继续往下
    // 走只会白白分配字符串 / 列表并触发一次 `setState` 判定。
    final text = _input.text;
    if (!text.startsWith('/') && _slashMatches.isEmpty) {
      return;
    }
    // 同上：不在命令位置就直接不碰状态（原先每次按键都要正反各判一遍）。
    final query = _slashQuery(text);
    final matches = query == null
        ? const <_SlashItem>[]
        : [
            for (final item in _slashItems)
              if (item.matches(query)) item,
          ];
    if (!mounted) {
      return;
    }
    if (matches.isEmpty && _slashMatches.isEmpty) {
      return;
    }
    setState(() {
      _slashMatches = matches;
      if (_slashIndex >= matches.length) {
        _slashIndex = 0;
      }
      _slashHidden = false;
    });
  }

  KeyEventResult _onInputKey(FocusNode node, KeyEvent event) {
    // CMD-101：按住字母键时系统会持续发 `KeyRepeatEvent`。普通字符本来就是
    // 输入框自己消费的，这里直接放行，避免重复跑下面的快捷键分支。
    if (event is KeyRepeatEvent) {
      return KeyEventResult.ignored;
    }
    // 剪贴板里可能是**文件**（资源管理器里 Ctrl+C 复制文件）：Flutter 默认粘贴只认
    // 文本，这里整段接管 —— 有文件就插胶囊，没有文件再按文本粘到光标处。
    if (event is KeyDownEvent &&
        HardwareKeyboard.instance.isControlPressed &&
        event.logicalKey == LogicalKeyboardKey.keyV) {
      unawaited(_pasteIntoInput());
      return KeyEventResult.handled;
    }
    // 输入框最多 8 行：Enter = 发送，Shift+Enter = 换行；中文输入法组词中的
    // Enter 交给 IME（否则选词会被误当成发送）。
    if (event is KeyDownEvent &&
        event.logicalKey == LogicalKeyboardKey.enter &&
        !HardwareKeyboard.instance.isShiftPressed) {
      if (_input.value.composing.isValid) {
        return KeyEventResult.ignored;
      }
      if (!_slashHidden && _slashMatches.isNotEmpty) {
        _adoptSlash();
      } else {
        _send();
      }
      return KeyEventResult.handled;
    }
    if (event is! KeyDownEvent || _slashHidden || _slashMatches.isEmpty) {
      return KeyEventResult.ignored;
    }
    final key = event.logicalKey;
    if (key == LogicalKeyboardKey.escape) {
      setState(() => _slashHidden = true);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowDown ||
        key == LogicalKeyboardKey.arrowUp) {
      final delta = key == LogicalKeyboardKey.arrowDown ? 1 : -1;
      setState(() {
        final count = _slashMatches.length;
        _slashIndex = (_slashIndex + delta + count) % count;
      });
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.tab) {
      _adoptSlash();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  /// 采纳候选：把输入框整体替换成命令、光标置尾，**不执行**（再按一次 Enter 才发送）。
  void _adoptSlash() {
    if (_slashMatches.isEmpty) {
      return;
    }
    final item = _slashMatches[_slashIndex.clamp(0, _slashMatches.length - 1)];
    _input.value = TextEditingValue(
      text: item.fill,
      selection: TextSelection.collapsed(offset: item.fill.length),
    );
    setState(() => _slashHidden = true);
    _inputFocus.requestFocus();
  }

  /// 解析 `/name args`；不认识 → null（不拦截）。别名在这儿折算成规范名。
  static ({String name, List<String> args})? _parseSlash(String text) {
    if (!text.startsWith('/')) {
      return null;
    }
    final body = text.substring(1);
    final match = RegExp(r'\s').firstMatch(body);
    final raw = (match == null ? body : body.substring(0, match.start))
        .toLowerCase();
    final name = _slashAliasIndex[raw];
    if (name == null) {
      return null;
    }
    final rest = match == null ? '' : body.substring(match.start + 1);
    return (
      name: name,
      args: rest.split(RegExp(r'\s+')).where((arg) => arg.isNotEmpty).toList(),
    );
  }

  void _runSlash(String name, List<String> args) {
    switch (name) {
      case 'help':
        _model.addNotice(_slashHelpText(args.isEmpty ? null : args.first));
      case 'new':
        _restart();
        _model.addNotice('已新建对话：上下文已清空，之前的会话仍在历史里。');
      case 'sessions':
        if (!_historyOpen) {
          _toggleHistory();
        }
      // 已经打开就不动：面板上它就是「切换历史」的入口。
      case 'fork':
        _slashFork();
      case 'compact':
        _slashCompact(args);
      case 'undo':
        if (_model.busy) {
          _model.addNotice('当前回合还在进行，先停止再回退。');
        } else if (!_model.messages.any((message) => message.role == 'user')) {
          _model.addNotice('没有可回退的用户提问。');
        } else {
          _pendingConfirm = 'rewind';
        }
      case 'export':
        _slashExportMarkdown();
      case 'btw':
        _slashBtw(args);
      case 'status':
        _model.addNotice(_slashStatusText());
      case 'cost':
        _model.addNotice(_slashCostText());
      case 'mode':
        _slashMode(args);
      case 'profile':
        _slashProfile(args);
      case 'think':
        _slashFlag(
          command: '/think',
          key: 'thinking',
          label: '深度思考',
          current: _settings.thinking,
          args: args,
        );
      case 'second-review':
        _slashFlag(
          command: '/second-review',
          key: 'secondReview',
          label: '第二模型预审',
          current: _settings.secondReview,
          args: args,
        );
      case 'skill-memory':
        _slashFlag(
          command: '/skill-memory',
          key: 'skillMemory',
          label: '技能记忆',
          current: _settings.skillMemory,
          args: args,
        );
      case 'ptc':
        _slashFlag(
          command: '/ptc',
          key: 'ptcMode',
          label: '脚本批处理',
          current: _settings.ptcMode,
          args: args,
        );
      case 'fold':
        _slashFold(args);
      case 'workspace':
        _slashWorkspace(args);
      case 'tools':
        _slashTools(args);
      case 'mcp':
        _slashMcp();
      case 'skills':
        _model.addNotice(_slashSkillsText());
      case 'persona':
        _slashPersona(args);
      case 'memory':
        final sub = args.isEmpty ? '' : args.first.toLowerCase();
        if (sub.isEmpty || sub == 'show') {
          final text = readMemoryText();
          _model.addNotice(
            text.trim().isEmpty ? '长期记忆为空。' : '长期记忆（当前内容）：\n$text',
          );
        } else if (sub == 'clear') {
          _pendingConfirm = 'memory_clear';
        } else {
          _model.addNotice('用法：/memory 查看长期记忆；/memory clear 清空。');
        }
      case 'security':
        _slashSecurity(args);
      case 'diff':
        setState(() {
          _todoPage = 'files';
          _todoOpen = true;
        });
        _computeChangeStats();
        _model.addNotice(
          _model.changedFiles.isEmpty
              ? '本轮还没有改过文件（抽屉里也没有可看的改动）。'
              : '已打开「改动文件」抽屉：${_model.changedFiles.length} 个文件。',
        );
      case 'review':
        _slashPrompt(
          '请审查当前工作区的代码改动：先读 diff 与相关上下文，'
              '按正确性 / 安全 / 可维护性给出结构化问题清单，不要直接改文件。',
          '审查请求',
        );
      case 'init':
        _slashPrompt(
          '请扫描当前工作区（结构、构建脚本、约定），然后创建或更新根目录的 AGENTS.md：'
              '写清常用命令、目录职责与改动时必须遵守的约定。',
          '工作区扫描请求',
        );
      case 'goal':
        // 定义在 `ModuleData/tasks/cron.json`，由 agent 的 `CronCreate` 写入、
        // 宿主调度器执行；本命令只负责「查看清单」与「代用户发起创建」。
        if (args.isEmpty) {
          final jobs = readCronJobs().jobs;
          final lines = <String>[
            '长期任务（定时任务，由宿主按本地时间调度）：',
            if (jobs.isEmpty)
              '（还没有定义）'
            else
              for (final job in jobs)
                '· ${job.scheduleText} — ${job.prompt}'
                    '${job.enabled ? '' : '（已停用）'}',
            '',
            '用法：/goal <任务描述>（例如：/goal 每天早上 9 点汇总昨天的改动）',
          ];
          _model.addNotice(lines.join('\n'));
          break;
        }
        _slashPrompt('请用 CronCreate 创建一个长期任务：${args.join(' ')}', '创建请求');
    }
    setState(() {});
    _scrollToEnd(force: true);
  }

  /// `/help`：按分组列出全部命令；带参数时只讲那一条。
  String _slashHelpText(String? topic) {
    final lines = <String>['控制台命令（只在此输入框生效，不会发送给模型）：'];
    final wanted = topic?.trim().toLowerCase().replaceFirst('/', '') ?? '';
    if (wanted.isNotEmpty) {
      final canonical = _slashAliasIndex[wanted];
      final item = canonical == null ? null : _slashItemOf(canonical);
      if (item == null) {
        return '没有命令/$wanted。输入 /help 看全部命令。';
      }
      lines
        ..add('')
        ..add('/${item.name} — ${item.description}')
        ..add('分组：${item.category}');
      if (item.aliases.isNotEmpty) {
        lines.add('别名：${item.aliases.map((a) => '/$a').join(' ')}');
      }
      return lines.join('\n');
    }
    for (final group in _slashGroups) {
      lines
        ..add('')
        ..add('${group.category}：');
      for (final item in group.items) {
        final alias = item.aliases.isEmpty
            ? ''
            : '（${item.aliases.map((a) => '/$a').join(' ')}）';
        lines.add('  ${item.fill.trim()} — ${item.description}$alias');
      }
    }
    return lines.join('\n');
  }

  /// 开关类命令（`/think` `/second-review` `/skill-memory` `/ptc`）的统一口径：
  /// 不带参数就报当前值，`on|off` 才真的写盘并重启 agent。
  ///
  /// **为什么必须重启**：这四项都在 spawn 时以环境变量传给 agent
  /// （`LUNAC_SECOND_REVIEW` / `LUNAC_SKILL_MEMORY` / `LUNAC_PTC`），
  /// 不重启就只是改了配置文件、行为没变 —— 那才是假命令。
  void _slashFlag({
    required String command,
    required String key,
    required String label,
    required bool current,
    required List<String> args,
  }) {
    final sub = args.isEmpty ? '' : args.first.toLowerCase();
    if (sub.isEmpty) {
      _model.addNotice('$label：${current ? '开' : '关'}。用法：$command on|off');
      return;
    }
    if (sub != 'on' && sub != 'off') {
      _model.addNotice('用法：$command [on|off]');
      return;
    }
    final want = sub == 'on';
    if (want == current) {
      _model.addNotice('$label已经是${want ? '开' : '关'}，未改动。');
      return;
    }
    final error = _applySettings({
      key: want,
    }, '$label已${want ? '开启' : '关闭'}（AI 已重启）');
    _model.addNotice(error ?? '$label已${want ? '开启' : '关闭'}（AI 已重启）。');
  }

  /// `/mode`：命令审批方式。`auto` 必须显式带 `confirm` —— 与「AI 设置 · 权限」里的
  /// 二次确认门同一条口径，只是换成打出来才算数。
  void _slashMode(List<String> args) {
    final sub = args.isEmpty ? '' : args.first.toLowerCase();
    if (sub.isEmpty) {
      _model.addNotice(
        '命令审批方式：${_settings.runModeLabel}（${_settings.runModeHint}）\n'
        '用法：/mode ask|allowlist|auto（切 auto 需 /mode auto confirm）',
      );
      return;
    }
    final next = switch (sub) {
      'ask' || 'manual' => 'manual',
      'allowlist' || 'white' => 'allowlist',
      'auto' => 'auto',
      _ => '',
    };
    if (next.isEmpty) {
      _model.addNotice(
        '用法：/mode ask|allowlist|auto（切 auto 需 /mode auto confirm）',
      );
      return;
    }
    if (next == 'auto' && !args.any((arg) => arg.toLowerCase() == 'confirm')) {
      _model.addNotice('切到自动审批后工具调用不再询问。确认请再发一次：/mode auto confirm');
      return;
    }
    if (next == _settings.runMode) {
      _model.addNotice('命令审批方式已经是「${_settings.runModeLabel}」，未改动。');
      return;
    }
    final error = _applySettings({
      'runMode': next,
    }, '命令审批方式：${_settings.runModeLabel}');
    _model.addNotice(error ?? '命令审批方式已切到「${_settings.runModeLabel}」。');
  }

  /// `/profile`：权限档位。会重启 AI（agent 的边界在 spawn 时定）。
  void _slashProfile(List<String> args) {
    final sub = args.isEmpty ? '' : args.first.toLowerCase();
    if (sub.isEmpty) {
      _model.addNotice(
        '权限：${_settings.profileLabel}\n'
        '用法：/profile safe|project|full（只读 / 工作区 / 系统，保存后重启 AI）',
      );
      return;
    }
    final next = switch (sub) {
      'safe' || 'read' || 'readonly' => 'safe',
      'project' || 'workspace' => 'project',
      'full' || 'system' => 'full',
      _ => '',
    };
    if (next.isEmpty) {
      _model.addNotice('用法：/profile safe|project|full');
      return;
    }
    if (next == _settings.profile) {
      _model.addNotice('权限已经是「${_settings.profileLabel}」，未改动。');
      return;
    }
    final error = _applySettings({
      'profile': next,
    }, '权限：${_settings.profileLabel}（AI 已重启）');
    _model.addNotice(error ?? '权限已切到「${_settings.profileLabel}」（AI 已重启）。');
  }

  /// `/fold`：折叠时机。与「AI 设置」里的同名开关同一出口 —— 纯界面偏好，**不重启 agent**。
  void _slashFold(List<String> args) {
    final sub = args.isEmpty ? '' : args.first.toLowerCase();
    if (sub.isEmpty) {
      _model.addNotice('细节折叠：${_settings.foldTimingLabel}。用法：/fold reply|next');
      return;
    }
    final wanted = switch (sub) {
      'reply' || 'end' => 'reply',
      'next' || 'message' || 'nextmessage' => 'nextMessage',
      _ => '',
    };
    if (wanted.isEmpty) {
      _model.addNotice('用法：/fold reply|next（回复结束 / 下一条消息）');
      return;
    }
    if (wanted == _settings.foldTiming) {
      _model.addNotice('细节折叠已经是「${_settings.foldTimingLabel}」，未改动。');
      return;
    }
    final error = _applySettings(
      {'foldTiming': wanted},
      wanted == 'nextMessage' ? '细节折叠：等下一条消息' : '细节折叠：回复结束',
      restart: false,
    );
    _model.addNotice(error ?? '细节折叠已切到「${_settings.foldTimingLabel}」。');
  }

  /// `/workspace`：查看 / 打开 / 选择 / 恢复默认。
  void _slashWorkspace(List<String> args) {
    final sub = args.isEmpty ? '' : args.first.toLowerCase();
    final path = _settings.workspace;
    if (sub.isEmpty || sub == 'show') {
      _model.addNotice(
        '工作区：${path.isEmpty ? '未知路径' : path}'
        '${_settings.workspaceConfigured ? '（已启用工作区锁）' : '（默认，未启用工作区锁）'}\n'
        '用法：/workspace open|pick|reset',
      );
      return;
    }
    switch (sub) {
      case 'open':
        if (!openPath(path) && path.isNotEmpty) {
          _model.addNotice('打开目录失败：$path');
        }
      case 'pick':
        unawaited(_pickWorkspaceFromChat());
      case 'reset':
        if (!_settings.workspaceConfigured) {
          _model.addNotice('当前已经是默认工作区，未改动。');
          break;
        }
        final error = _applySettings({'workspace': ''}, '工作区：已恢复默认');
        _model.addNotice(error ?? '工作区已恢复默认（AI 已重启）。');
      default:
        _model.addNotice('用法：/workspace open|pick|reset');
    }
  }

  /// `/tools`：查看清单，或按名字启停黑名单（保存后重启 AI）。
  void _slashTools(List<String> args) {
    final candidates = _settings.toolCandidates;
    final sub = args.isEmpty ? '' : args.first.toLowerCase();
    if (candidates.isEmpty) {
      _model.addNotice('工具清单不可用（Rust 桥未加载）。');
      return;
    }
    if (sub.isEmpty || sub == 'list') {
      final blacklist = _settings.toolBlacklist;
      final on = [
        for (final name in candidates)
          if (!blacklist.contains(name)) name,
      ];
      final off = [
        for (final name in candidates)
          if (blacklist.contains(name)) name,
      ];
      _model.addNotice(
        '工具（启用 ${on.length} / 禁用 ${off.length}）：\n'
        '${on.join(' ')}\n'
        '${off.isEmpty ? '' : '已禁用：${off.join(' ')}\n'}'
        '用法：/tools enable <名称> | /tools disable <名称>',
      );
      return;
    }
    final name = args.length > 1 ? args[1] : '';
    if ((sub != 'enable' && sub != 'disable') || name.isEmpty) {
      _model.addNotice(
        '用法：/tools list | /tools enable <名称> | /tools disable <名称>',
      );
      return;
    }
    // 名字大小写不敏感：用户从清单里抄过来常常首字母大写。
    final match = candidates.firstWhere(
      (candidate) => candidate.toLowerCase() == name.toLowerCase(),
      orElse: () => '',
    );
    if (match.isEmpty) {
      _model.addNotice('没有这个工具：$name。输入 /tools list 看清单。');
      return;
    }
    final disable = sub == 'disable';
    if (disable == _settings.toolBlacklist.contains(match)) {
      _model.addNotice('$match 已经是${disable ? '禁用' : '启用'}状态，未改动。');
      return;
    }
    final error = _applySettings({
      'toolBlacklist': _blacklistWith(match, disable),
    }, '已保存，AI Agent 已重启');
    _model.addNotice(error ?? '已${disable ? '禁用' : '启用'} $match（AI 已重启）。');
  }

  /// 在现有黑名单上加减一个名字，保留用户手写、不在候选表里的名字。
  List<String> _blacklistWith(String name, bool disable) {
    final candidates = _settings.toolCandidates;
    final next = <String>[
      for (final entry in _settings.toolBlacklist)
        if (!candidates.contains(entry)) entry,
      for (final entry in candidates)
        if (entry != name && _settings.toolBlacklist.contains(entry)) entry,
      if (disable) name,
    ];
    return next;
  }

  /// `/workspace pick`：斜杠命令里选目录。选完仍走 `_applySettings` 那条路
  /// （回合进行中会延后重启）。
  Future<void> _pickWorkspaceFromChat() async {
    final picked = await pickFolderDialog(
      context,
      title: '选择 AI 工作区目录',
      initialPath: _settings.workspace,
    );
    if (picked == null || picked.isEmpty) {
      return; // 用户取消
    }
    final error = _applySettings({'workspace': picked}, '工作区：$picked');
    _model.addNotice(error ?? '工作区已切到 $picked（AI 已重启）。');
  }

  /// `/mcp`：把远端 `mcp.json` 准备好并打开。没有图形编辑器（写错一个字段整份失效）。
  void _slashMcp() {
    final result = ensureMcpConfigFile();
    if (result.path.isEmpty) {
      _model.addNotice('打不开 mcp.json：${result.error}');
      return;
    }
    final opened = openPath(result.path);
    _model.addNotice(
      '${opened ? '已打开' : '配置文件在这里（打开失败，可手动定位）'}：${result.path}\n'
      '项目级 .mcp.json 随工作区走，改完需重启 AI。',
    );
  }

  /// `/skills`：列出已装技能（内置 + 外置）。
  String _slashSkillsText() {
    final snapshot = listSkills();
    if (snapshot.error.isNotEmpty) {
      return '技能清单不可用：${snapshot.error}';
    }
    if (snapshot.entries.isEmpty) {
      return '还没有技能（目录：<exe 根>\\skills）。';
    }
    final lines = <String>['已安装技能 ${snapshot.entries.length} 个：'];
    for (final entry in snapshot.entries) {
      final tags = <String>[
        if (entry.builtin) '内置',
        if (entry.fork) '子代理',
        if (!entry.valid) 'SKILL.md 读不了',
      ];
      lines.add(
        '· ${entry.title}${tags.isEmpty ? '' : '（${tags.join(' / ')}）'}'
        '${entry.description.isEmpty ? '' : ' — ${entry.description}'}',
      );
    }
    return lines.join('\n');
  }

  /// `/persona`：查看或恢复内置人格（**不打印正文**，只给字数与哈希口径）。
  void _slashPersona(List<String> args) {
    final sub = args.isEmpty ? '' : args.first.toLowerCase();
    if (sub.isEmpty || sub == 'show') {
      final text = _settings.persona.trim();
      _model.addNotice(
        text.isEmpty
            ? '人格：内置默认（没有自定义正文）。'
            : '人格：自定义 ${text.length} 字（正文在「AI 设置 → 人格」里改，'
                  '这里不打印）。',
      );
      return;
    }
    if (sub != 'reset') {
      _model.addNotice('用法：/persona [show|reset]');
      return;
    }
    final error = savePersona('');
    if (error != null) {
      _model.addNotice(error);
      return;
    }
    setState(() => _settings = readChatSettings());
    _restartAgent();
    _model.addNotice('人格已恢复内置默认（AI 已重启）。');
  }

  /// `/security`：最近判定 / 导出账本 / 预演一条命令（只判定，不执行）。
  void _slashSecurity(List<String> args) {
    final sub = args.isEmpty ? '' : args.first.toLowerCase();
    if (sub.isEmpty || sub == 'show') {
      final rows = readRecentSecurityDecisions();
      final lines = <String>[
        '边界账本（最近 ${rows.length} 条，本地记录，不上传）：',
        if (rows.isEmpty)
          '（还没有记录）'
        else
          for (final row in rows.take(10))
            '· ${row.ts.replaceFirst('T', ' ').replaceFirst('Z', '')} '
                '${row.decision} ${row.tool} ${row.reasonCode}'
                '${row.target.isEmpty ? '' : ' ${row.target}'}',
        '',
        '用法：/security show|export|check <命令>',
      ];
      _model.addNotice(lines.join('\n'));
      return;
    }
    switch (sub) {
      case 'export':
        _model.addNotice(_exportSecurity());
      case 'check':
        final command = args.length > 1 ? args.sublist(1).join(' ') : '';
        if (command.isEmpty) {
          _model.addNotice('用法：/security check <命令>（只判定，不执行）');
          return;
        }
        unawaited(_slashSecurityCheck(command));
      default:
        _model.addNotice('用法：/security show|export|check <命令>');
    }
  }

  /// `/security check`：跑判定流水线并把结论写进对话流（**不执行命令**）。
  Future<void> _slashSecurityCheck(String command) async {
    const toolName = 'Cmd';
    final scanned = await analyzeCommand(command);
    if (!mounted) {
      return;
    }
    final why = describeBoundary(
      toolName: toolName,
      analysis: scanned.analysis,
      runMode: _settings.runMode,
    );
    final auto = shouldAutoApprove(
      toolName: toolName,
      analysis: scanned.analysis,
      runMode: _settings.runMode,
    );
    _model.addNotice(
      '判定：${auto ? '自动放行' : '会弹卡确认'} · ${why.code} · '
      '${reasonTextFor(why.code, why.detail)}\n'
      '命令：$command\n'
      '${scanned.error == null ? '静态分析来自 agent（与审批同一套规则）。' : '静态分析不可用（${scanned.error}），只按运行方式判。'}',
    );
    setState(() {});
    _scrollToEnd(force: true);
  }

  /// `/status`：一行一项的当前状态摘要（不猜：不知道的就写不知道）。
  String _slashStatusText() {
    final config = readAiConfig();
    final provider = config['provider'] is String
        ? config['provider'] as String
        : '';
    final model =
        _model.modelName ??
        (config['model'] is String ? config['model'] as String : '');
    final water = _model.contextWaterLevel;
    final waterText = water == null
        ? '未知'
        : '${(water * 100).toStringAsFixed(0)}%'
              '（${_model.lastContextTokens} / ${_model.contextLimit} tokens）';
    return [
      '会话：${_model.sessionId ?? '未开始'}',
      '模型：${model.isEmpty ? '未知' : model}'
          '${provider.isEmpty ? '' : '（$provider）'}',
      '权限：${_settings.profileLabel} · 审批：${_settings.runModeLabel}',
      '工作区：${_settings.workspace.isEmpty ? '未知' : _settings.workspace}'
          '${_settings.workspaceConfigured ? '' : '（默认）'}',
      '思考：${_settings.thinking ? '开' : '关'}'
          ' · 第二模型预审：${_settings.secondReview ? '开' : '关'}'
          ' · 技能记忆：${_settings.skillMemory ? '开' : '关'}'
          ' · 脚本批处理：${_settings.ptcMode ? '开' : '关'}',
      '细节折叠：${_settings.foldTimingLabel}',
      '上下文水位：$waterText',
      'Token：命中 ${_model.hitTokens} / 未命中 ${_model.missTokens}'
          ' · 输出 ${_model.totalOutputTokens}',
    ].join('\n');
  }

  /// `/cost`：本会话的 token / 缓存命中（数字来自 `result.usage` 的累计）。
  String _slashCostText() {
    if (_model.requestCount <= 0 && _model.hitTokens + _model.missTokens == 0) {
      return '本会话还没有用量记录（发一条消息后再看）。';
    }
    final input = _model.hitTokens + _model.missTokens;
    final hitRate = input > 0
        ? (_model.hitTokens * 100 / input).toStringAsFixed(1)
        : '0.0';
    final lines = <String>[
      '本会话用量（${_model.requestCount} 次请求）：',
      '输入 ${_model.inputTokens} / 输出 ${_model.outputTokens} tokens',
      '缓存命中 ${_model.hitTokens}（$hitRate%）· 未命中 ${_model.missTokens}'
          '（其中缓存写入 ${_model.cacheCreateTokens}）',
      '条目裁剪 ${_model.elidedItems} · 丢弃 ${_model.droppedItems}',
    ];
    if (_model.subagentRequests > 0) {
      lines.add('子代理$_subagentUsageLabel（其中）');
    }
    return lines.join('\n');
  }

  /// 二次确认后的实际执行（`/undo` 与 `/memory clear`）。
  void _confirmPending() {
    final pending = _pendingConfirm;
    if (pending == null) {
      return;
    }
    setState(() => _pendingConfirm = null);
    switch (pending) {
      case 'rewind':
        final kept = _keptAssistantCountBeforeLastUser();
        final removed = _model.rewindLastUser();
        if (removed == null) {
          _model.addNotice('回退失败：没有可回退的用户提问。');
        } else {
          _input.value = TextEditingValue(
            text: removed,
            selection: TextSelection.collapsed(offset: removed.length),
          );
          sendAgentLine(
            jsonEncode(
              setHistoryPayload([
                for (final message in _model.messages)
                  {'role': message.role, 'content': message.content},
              ]),
            ),
          );
          // 与消息气泡上的「回退到此处」同一条语义：文件也回到那一刻。
          _revertFilesSince(kept);
          // CMD-130C：历史改了，缓存的回合行整体作废。
          _bumpTurnCacheEpoch();
          _persist();
        }
      case 'memory_clear':
        if (clearMemoryText()) {
          _model.addNotice('已清空长期记忆。');
        } else {
          _model.addError('清空长期记忆失败（详情见日志）。');
        }
    }
    setState(() {});
    _scrollToEnd(force: true);
  }

  void _send() {
    final raw = _input.text;
    final text = raw.trim();
    // §待办 3-28.18：正文里的 `[[file:…]]` 占位符就是附件锚点，按出现顺序取。
    final tokenPaths = attachmentPathsIn(raw);
    final paths = <String>[];
    for (final path in [...tokenPaths, ..._attachments]) {
      if (!paths.contains(path)) {
        paths.add(path);
      }
    }
    if (text.isEmpty && paths.isEmpty) {
      return;
    }
    // 斜杠命令：命中已知集合才拦截（未识别的 `/xxx` 照常当文本发送）。
    final slash = _parseSlash(text);
    if (slash != null) {
      _input.clear();
      _runSlash(slash.name, slash.args);
      return;
    }
    // 占位符 → 可读片段，位置保持不动；早期没有占位符的附件补在末尾（不丢文件）。
    var body = expandAttachmentTokens(raw).trim();
    final extras = [
      for (final path in _attachments)
        if (!tokenPaths.contains(path)) path,
    ];
    for (final path in extras) {
      body = body.isEmpty
          ? attachSegment(path)
          : '$body\n${attachSegment(path)}';
    }
    if (body.isEmpty) {
      body = '请分析这些文件。';
    }
    // 生成中按「排队」发送（CMD-043）：**不入对话流、不写 stdin** —— 先落到待发送
    // 队列，由输入框上方的卡片展示；回合干净收口后才自动发出。原先这里直接
    // `addUser` + `sendAgentLine`，会插进正在跑的回合、把任务抽屉的轮次打乱。
    if (_model.busy && !_insertWhileBusy) {
      _model.enqueueMessage(body, attachments: paths);
      _input.clear();
      _attachments.clear();
      setState(() {});
      return;
    }
    // CMD-128：空闲 + 非斜杠命令时先过一遍意图编排 —— 一句话里塞了好几件事
    // 就先收敛成微工单卡片，别直接当成一条普通提问发出去。
    if (!_model.busy && !text.startsWith('/')) {
      // 已有一张待下发的卡片：这条补充并进同一张卡，倒计时回到起点。
      if (_orchestrator.activePlan != null) {
        _orchestrator.absorbFollowUp(body, paths);
        _input.clear();
        _attachments.clear();
        setState(() {});
        return;
      }
      if (classifyPromptIntent(body, attachmentCount: paths.length) ==
          IntentTrack.orchestrated) {
        _orchestrator.stage(
          body,
          paths,
          onDispatch: (String prompt, List<String> files) {
            if (mounted) {
              // CMD-129A：清单在 `executeNow` 里随提示词一起钉好，这里同时
              // 把它交给面板预填待办条（同一份 items，前后端一个事实源）。
              //
              // CMD-127A：`prompt` 是内部提示词，气泡只显示清单；用户原话
              // 只进悬浮浮窗（`lastDispatchedOriginal`）。
              final orchestrated = _orchestrator.lastDispatchWasOrchestrated;
              _dispatchMessage(
                prompt,
                files,
                seedTodos: _orchestrator.lastDispatchedTodoItems,
                microOrder: orchestrated
                    ? _orchestrator.lastDispatchedTodoItems
                    : const <String>[],
                microOriginal: orchestrated
                    ? _orchestrator.lastDispatchedOriginal
                    : '',
              );
            }
          },
        );
        _input.clear();
        _attachments.clear();
        setState(() {});
        return;
      }
    }
    _dispatchMessage(body, paths, steerInsert: _model.busy && _insertWhileBusy);
  }

  /// 真正把一条消息交给模型与 agent（空闲发送 / 立即插话 / 队列自动出队共用）。
  ///
  /// 集中在这里的理由：队列出队必须与手发**完全同一条链路**（落盘、vision 缺省、
  /// 失败提示一处都不能少），否则自动发出去的那条提问会漏写历史。
  ///
  /// [clearInput] = 这条消息来自输入框（手发）时为真；队列出队时为假 ——
  /// 用户在这条消息排队期间可能又敲了新内容，自动发送**绝不能**把它清掉。
  void _dispatchMessage(
    String body,
    List<String> paths, {
    bool steerInsert = false,
    bool clearInput = true,
    List<String>? seedTodos,
    List<String> microOrder = const <String>[],
    String microOriginal = '',
  }) {
    // CMD-129A：编排派发时把收敛出来的清单立刻钉到待办条上（不等第一个
    // `TodoWrite` SSE），随后由真实清单原地接管。
    _seedTodoStrip(seedTodos);
    // CMD-127A：微工单派发时 `body` 是下发给模型的完整提示词，气泡只显示
    // `microOrder` 清单，原始输入留给悬浮浮窗（用户 2026-12-05 口径）。
    _model.addUser(
      body,
      steerInsert: steerInsert,
      microOrder: microOrder,
      microOriginal: microOriginal,
    );
    // 先落盘再发：即使发送过程中进程被强制结束，用户这条提问也已经在历史里。
    _persist();
    // vision 缺省 = 开（与 v1 `storage::default_vision` 一致）。
    final vision = readAiConfig()['vision'] != false;
    final sent = sendAgentLine(
      jsonEncode(
        userMessagePayload(
          body,
          attachments: paths,
          vision: vision,
          steerInsert: steerInsert,
        ),
      ),
    );
    if (!sent) {
      _model.addError('发送失败：agent 未启动（点击右上角「重试」）');
    } else {
      _agentSeenRunning = true;
      // 真发出去了 ⇒ 背后确实是原生 agent（看门狗从此刻起才该管事）。
      _nativeAgentMode = true;
    }
    // CMD-120A2：用户刚发出去的一条 = 新一轮开始，看门狗随即开闸。
    if (_model.busy) {
      _armBusyWatchdog();
    }
    if (clearInput) {
      _input.clear();
      _attachments.clear();
    }
    if (mounted) {
      setState(() {});
    }
    _syncCronBusy();
    _scrollToEnd(force: true);
  }

  /// 斜杠命令代用户发起的一条「请求」（`/review` `/init` `/goal <描述>`）。
  ///
  /// 走 [_dispatchMessage] 同一条链路：忙时进排队队列（不插进正在跑的回合），
  /// 空闲时直接发。绝不绕过队列自己 `addUser` + `sendAgentLine`。
  void _slashPrompt(String body, String label) {
    if (_model.busy) {
      _model.enqueueMessage(body);
      _model.addNotice('回合进行中：$label已排入待发送队列，收口后自动发出。');
      return;
    }
    _dispatchMessage(body, const []);
  }

  /// `/compact [关注点]`：立即压缩一次上下文。
  ///
  /// CMD-045 起协议带 `focus`（`{"type":"compact","focus":"…"}`）：那段文字只影响摘要
  /// **倾向**（哪一段多写、哪些标识符必须留住），不改五段结构 —— 所以这里如实说
  /// 「按 xxx 重点压缩」，不再让用户把它写进下一条提问。
  void _slashCompact(List<String> args) {
    if (!agentRunning) {
      _model.addError('压缩请求发送失败：agent 未启动');
      return;
    }
    final focus = compactionFocus(args);
    _model.markCompactRequested(focus: focus);
    if (!sendAgentLine(jsonEncode(compactPayload(focus: focus)))) {
      _model.addError('压缩请求发送失败（agent 未就绪）');
      return;
    }
  }

  /// `/btw [问题]`：打开侧对话（CMD-046）。
  ///
  /// 为什么不在主对话里问：侧对话是一条**独立进程 + 严格只读**的通道 —— 它不进主
  /// 线程的 history（不污染上下文），也不会因为主线正在跑回合而排队。带问题时面板
  /// 打开后立刻发出去；不带问题时只打开面板等输入。
  void _slashBtw(List<String> args) {
    final question = btwQuestion(args);
    final wasOpen = _sideOpen;
    _ensurePreviewOpen();
    _sandboxController.openSideChat();
    setState(() => _sideOpen = true);
    // 不带问题时只开面板：这是用户显式敲了命令行，一条旁注不算噪音。
    // 带问题时**不**再往主对话刷 —— 那条回答会出现在侧栏里，主对话里再复述一遍
    // 就是拿侧对话的引用污染主线（Dart 侧不改 `_model` 的原则）。
    if (question.isEmpty) {
      if (!wasOpen) {
        _model.addNotice('已打开侧对话（只读）：顺手问一句，不会打断当前对话。');
      }
      return;
    }
    _sidePending.value = question;
  }

  /// `/export`：把当前会话导出成 Markdown，落在沙箱盘的 `exports/` 下。
  ///
  /// 为什么不像 `.jsonl` 那样走宿主：宿主的导出是**脱敏 + 截断**的轨迹格式，
  /// 用作「贴给别人看」太重。这里只写正文（用户提问 / 回答 / 旁注与报错），
  /// 落盘走预览根的既有闸门（`<exe 根>/sandbox/workspace`，同名不覆盖）。
  void _slashExportMarkdown() {
    final base = _slashMarkdownBase();
    if (base == null) {
      _model.addNotice('本会话还没有可导出的内容（先发一条消息）。');
      return;
    }
    final text = _slashMarkdownText();
    // 沙箱盘同名不覆盖 ⇒ 撞名就带序号重试（最多 20 次，超出如实报失败）。
    var result = sandboxWriteFile('$base.md', text);
    var attempt = 1;
    while (!result.ok && result.error.contains('同名') && attempt < 20) {
      result = sandboxWriteFile('$base-$attempt.md', text);
      attempt++;
    }
    _model.addNotice(
      result.ok ? '已导出 Markdown：${result.path}' : '导出失败：${result.error}',
    );
  }

  /// 导出用的相对路径前缀（`exports/session-<id>-<本地时间>`）；没有内容时 null。
  String? _slashMarkdownBase() {
    final id = _model.sessionId;
    if (id == null || _model.messages.isEmpty) {
      return null;
    }
    final stamp = _model.createdAt ?? DateTime.now();
    String two(int value) => value.toString().padLeft(2, '0');
    return 'exports/session-$id-'
        '${stamp.year}${two(stamp.month)}${two(stamp.day)}-'
        '${two(stamp.hour)}${two(stamp.minute)}${two(stamp.second)}';
  }

  /// Markdown 正文：只写对话本身（不写工具入参 / 输出，避免把环境细节带出去）。
  String _slashMarkdownText() {
    final created = _model.createdAt;
    final lines = <String>[
      '# 会话 ${_model.sessionId ?? ''}',
      '',
      if (created != null) '导出时间：${DateTime.now().toString().split('.').first}',
      if (created != null) '创建时间：${created.toString().split('.').first}',
      if (_model.modelName != null) '模型：${_model.modelName}',
      '',
    ];
    for (final entry in _model.entries) {
      switch (entry.kind) {
        case ChatEntryKind.user:
          lines
            ..add('## 我')
            ..add('')
            ..add(entry.text.trim())
            ..add('');
        case ChatEntryKind.assistant:
          lines
            ..add('## AI')
            ..add('')
            ..add(entry.text.trim())
            ..add('');
        case ChatEntryKind.notice:
          lines
            ..add('> ${entry.text.trim()}')
            ..add('');
        case ChatEntryKind.error:
          lines
            ..add('> 错误：${entry.text.trim()}')
            ..add('');
        case ChatEntryKind.compaction:
          // 压缩卡片进 Markdown：它是那段被丢掉历史的**唯一**替身，
          // 导出时不带它，读导出件的人会以为中间什么都没发生。
          lines
            ..add(
              '> ${entry.text.trim().isEmpty ? '上下文已压缩' : entry.text.trim()}',
            )
            ..add('');
        default:
          // 思考 / 工具卡 / 审批卡 / 文件卡都不进 Markdown：它们属于过程证据，
          // 已经由 `.jsonl` 轨迹导出负责。
          break;
      }
    }
    return '${lines.join('\n').trimRight()}\n';
  }

  /// `/fork`：从当前对话最后一条回答分叉一条新会话（原会话不动）。
  void _slashFork() {
    if (_model.busy) {
      _model.addNotice('回合进行中，先停止再分叉。');
      return;
    }
    ChatEntry? last;
    for (final entry in _model.entries.reversed) {
      if (entry.kind == ChatEntryKind.assistant &&
          entry.text.trim().isNotEmpty) {
        last = entry;
        break;
      }
    }
    if (last == null) {
      _model.addNotice('还没有可分叉的回答（先聊一轮）。');
      return;
    }
    _forkFrom(last);
  }

  /// 队列里的一条「立即插话发送」：出队后按当前忙态决定 steer / 普通发送。
  ///
  /// 只有队列里全是这一条时清空输入框；用户同时还在敲新内容时不能连坐。
  void _steerQueued(QueuedChatMessage item) {
    final removed = _model.removeQueued(item.id);
    if (removed == null) {
      return;
    }
    _dispatchMessage(
      removed.text,
      removed.attachments,
      steerInsert: _model.busy,
      clearInput: _model.queuedMessages.isEmpty && _input.text.isEmpty,
    );
  }

  /// 队列里的一条「放回输入框编辑」：出队并还原正文与附件（不发送）。
  void _editQueuedBack(QueuedChatMessage item) {
    final removed = _model.removeQueued(item.id);
    if (removed == null) {
      return;
    }
    for (final path in removed.attachments) {
      if (!_attachments.contains(path)) {
        _attachments.add(path);
      }
    }
    _input.value = TextEditingValue(
      text: removed.text,
      selection: TextSelection.collapsed(offset: removed.text.length),
    );
    setState(() {});
    _inputFocus.requestFocus();
  }

  /// 队列里的一条「取消发送」。
  void _cancelQueued(QueuedChatMessage item) {
    if (_model.removeQueued(item.id) == null) {
      return;
    }
    setState(() {});
  }

  /// 清空待发送队列。
  void _clearQueued() {
    if (_model.queuedMessages.isEmpty) {
      return;
    }
    _model.clearQueue();
    setState(() {});
  }

  /// 队列卡片上的「发送下一条」：手动发首条（停止 / 暂停后由用户决定）。
  void _sendNextQueued() {
    final item = _model.takeNextQueued();
    if (item == null) {
      return;
    }
    _dispatchMessage(
      item.text,
      item.attachments,
      steerInsert: _model.busy,
      // 队列消息不是输入框里的内容，不许把用户正在敲的草稿清掉。
      clearInput: false,
    );
  }

  void _stopTurn() {
    // CMD-038：按下去就**立刻**给反馈（不等后端收口）。原先这里只发一条 `pause`
    // 就返回，界面在下一帧什么都没变 —— 用户以为没点上，连点几次。
    if (_stopping) {
      return; // 已经在停：重复点击不再重复发 pause
    }
    setState(() => _stopping = true);
    sendAgentLine(jsonEncode(pausePayload()));
    // CMD-053 兜底：`pause` 只是**请求**，真正的收口在 `result`。若 agent 卡在一个
    // 同步长调用里（30 分钟的网络请求 / 不响应取消的子进程），那条 `result` 可能永远
    // 不来 —— 4 秒之后无条件恢复：杀掉那个进程、把模型里这一轮掐干净、重开一个。
    // 这是「宁可多跑一次重启，也不能让界面永久卡死」的取舍。
    _stopFallbackTimer?.cancel();
    _stopFallbackTimer = Timer(const Duration(seconds: 4), () {
      _stopFallbackTimer = null;
      if (!mounted || !_stopping) {
        return;
      }
      _forceStopRecover();
    });
  }

  /// 停止 4 秒后仍未收口时的强制恢复（CMD-053）。
  ///
  /// 与 `_restartAgent()` 的差别只有一处顺序：先把 `_stopping` 落下再重启 ——
  /// 否则 `_restartAgent` 里的 `abortInFlight` 与这里各清一半，界面会闪一下。
  void _forceStopRecover() {
    _pendingAgentRestart = false;
    _model.abortInFlight(notice: '已强制停止当前回合');
    setState(() => _stopping = false);
    stopAgent();
    _start();
    if (_model.messages.isNotEmpty) {
      _syncAgentHistory();
    }
  }

  /// 面板内的一句即时提示（不写进对话流）。
  void _showTransient(String text) {
    ScaffoldMessenger.maybeOf(context)?.showSnackBar(
      SnackBar(content: Text(text), duration: const Duration(seconds: 2)),
    );
  }

  /// 回退后把 agent 的上下文同步成界面剩下的消息（v1 `set_history` 同形）。
  void _syncAgentHistory() {
    sendAgentLine(
      jsonEncode(
        setHistoryPayload([
          for (final message in _model.messages)
            {'role': message.role, 'content': message.content},
        ]),
      ),
    );
  }

  /// v1 消息动作条「回退到此处」：第一次点只上膛，第二次才执行（不可撤销）。
  ///
  /// 与 v1 一致：除了回退对话与 agent 上下文，还会把**这次回退点之后**改过的磁盘文件
  /// 一起还原（快照按回合分档，见 `_captureChanges`）。
  void _rewindTo(ChatEntry entry) {
    if (!identical(_armedRewind, entry)) {
      setState(() => _armedRewind = entry);
      return;
    }
    if (_model.busy) {
      _showTransient('回合进行中，先停止再回退');
      return;
    }
    final kept = _keptAssistantCount(entry);
    final removed = _model.rewindTo(entry);
    if (removed == null) {
      setState(() => _armedRewind = null);
      return;
    }
    // CMD-130C：历史被砍掉了，已缓存的回合行必须整体作废。
    _bumpTurnCacheEpoch();
    _syncAgentHistory();
    _revertFilesSince(kept);
    _persist();
    setState(() => _armedRewind = null);
  }

  /// 回退点之前**已完成的助手消息条数**（v1 `keptAssistantCountFor` 同口径）。
  int _keptAssistantCount(ChatEntry entry) {
    var count = 0;
    for (final item in _model.entries) {
      if (identical(item, entry)) {
        break;
      }
      if (item.kind == ChatEntryKind.assistant) {
        count++;
      }
    }
    return count;
  }

  /// 最后一条用户提问之前已完成的助手消息条数（`/rewind` 用）。
  int _keptAssistantCountBeforeLastUser() {
    ChatEntry? last;
    for (final item in _model.entries) {
      if (item.kind == ChatEntryKind.user) {
        last = item;
      }
    }
    return last == null ? 0 : _keptAssistantCount(last);
  }

  /// 回退到第 [kept] 回合之前：把该回合及之后改过的文件还原（v1 `revertFileSnapshots`）。
  void _revertFilesSince(int kept) {
    final result = revertChangesSince(kept, session: _sessionKey);
    if (result.paths.isEmpty) {
      return;
    }
    setState(() {
      for (final path in result.paths) {
        if (isChangePending(path, session: _sessionKey)) {
          continue;
        }
        _model.changedFiles.removeWhere(
          (item) => item.toLowerCase() == path.toLowerCase(),
        );
        _pendingChanges.removeWhere(
          (item) => item.toLowerCase() == path.toLowerCase(),
        );
        _changeStats.removeWhere(
          (key, _) => key.toLowerCase() == path.toLowerCase(),
        );
      }
    });
    _showTransient(
      result.failed > 0
          ? '文件回退有 ${result.failed} 条失败（见日志）'
          : '已回退 ${result.paths.length} 个文件的改动',
    );
  }

  /// §待办 3-28.6：从这条回答分叉 —— 新建一条会话（到这条回答为止的正文），原会话不动。
  ///
  /// 与「回退到此处」的区别：回退会**删掉**原会话后面的内容；分叉把当前这段复制出去，
  /// 原会话保持逐字节不变，两条可以各自继续跑。
  void _forkFrom(ChatEntry entry) {
    if (_model.busy) {
      _showTransient('回合进行中，先停止再分叉');
      return;
    }
    final sessions = loadChatHistoryMeta();
    final snapshot = _model.forkSnapshotAt(
      entry,
      existingTitles: {for (final session in sessions) session.title},
    );
    if (snapshot == null) {
      _showTransient('这条回答不在会话正文里（可能还在流式），无法分叉');
      return;
    }
    // 原会话先落盘，再写分支 —— 这样分支里永远不会有原会话「之后」的内容。
    _persist();
    if (!saveChatHistory(snapshot)) {
      _showTransient('分叉失败：历史写入不可用');
      return;
    }
    final branch = ChatHistorySession.fromJson(snapshot);
    if (branch == null) {
      _showTransient('分叉失败：分支记录无法读回');
      return;
    }
    setState(() => _historyMeta = loadChatHistoryMeta());
    _restoreSession(branch);
    _model.addNotice('已从这条回答分叉成新会话「${branch.title}」；原会话未改动，可在历史里切回。');
    _persist();
    setState(() {});
  }

  /// v1 消息动作条「重试」：回退对话到这条提问并原样重发。
  ///
  /// **只动对话，不动磁盘上的文件**（用户 2026-12-05 口径更正）。
  ///
  /// 原先这里跟「回退到此处」共用一条路径，会顺手调 `_revertFilesSince(kept)` ——
  /// 那一步把该回合之后改过的文件**按快照写回旧内容**。用户按一下「重试」，工作区
  /// 就被整体倒回上一个版本，连已经提交进 git 的改动都被覆写。重试的语义是「这句话
  /// 再问一次」，不是「撤销这次改动」，两者不该共用文件回退。
  ///
  /// 想还原文件仍然有明确入口：气泡上的「回退到此处」与 `/undo`，它们保持原行为。
  void _retryFrom(ChatEntry entry) {
    if (_model.busy) {
      _showTransient('回合进行中，先停止再重试');
      return;
    }
    final removed = _model.rewindTo(entry);
    if (removed == null) {
      setState(() => _armedRewind = null);
      return;
    }
    // 历史被砍掉了，已缓存的回合行必须整体作废（否则界面还画着被删的那几轮）。
    _bumpTurnCacheEpoch();
    _syncAgentHistory();
    _persist();
    setState(() => _armedRewind = null);
    _input.text = removed;
    _send();
  }

  /// 当前绑定的工作区（`config/chat.json:workspace`，空串 = 默认沙箱）。
  String get _activeWorkspace => _settings.workspace.trim();

  /// 把当前会话落一次盘（按 `sessionId` 覆盖，幂等）。
  ///
  /// [markResumable] = true 时即使这一刻模型不忙，也写 `status: resumable` +
  /// `interruptedPrompt`（窗口关闭时由 `dispose()` 使用）。
  void _persist({bool markResumable = false, bool notify = true}) {
    final snapshot = _model.historyJson(
      workspace: _activeWorkspace,
      markResumable: markResumable,
    );
    if (snapshot == null) {
      return;
    }
    final saved = saveChatHistory(snapshot);
    // CMD-098：每次落盘后刷新左侧栏 / 会话树的元数据（无桥时是空表）。
    if (saved && notify) {
      _reloadSessionMeta();
    }
  }

  /// 重新读会话元数据；[notify] = false 时只更新字段（initState / dispose 用）。
  void _reloadSessionMeta({bool notify = true}) {
    final next = loadChatHistoryMeta();
    if (!notify || !mounted || _disposing) {
      _historyMeta = next;
      return;
    }
    setState(() => _historyMeta = next);
  }

  /// 按**指定模型**落一份盘（并行会话用；`_persist` 只落当前模型）。
  ///
  /// 为什么要这个重载：切走的会话模型不在 `_model` 上，关窗时却必须一并落盘 ——
  /// 否则那条会话在后台跑完的内容会随进程消失（用户切回来看到的还是旧快照）。
  void _persistModel(
    ChatModel model, {
    bool markResumable = false,
    bool notify = true,
  }) {
    final snapshot = model.historyJson(
      workspace: _activeWorkspace,
      markResumable: markResumable,
    );
    if (snapshot == null) {
      return;
    }
    final saved = saveChatHistory(snapshot);
    if (saved && notify) {
      _reloadSessionMeta();
    }
  }

  /// 待落盘的**快照**队列（CMD-131）。
  ///
  /// 整份历史序列化 + 写盘 + `loadChatHistoryMeta()` 都是同步 FFI。压在「新建对话」
  /// 的点击栈里，用户就得等全部写完才看得到清空后的界面 —— 会话越长越像死机，这正是
  /// 「新建对话卡很久」。现在点击栈里只做一次序列化（无磁盘 I/O），写盘和元数据重读
  /// 推到首帧之后。
  ///
  /// 存快照而不是模型引用：`_restart` 会把 `_activeModel` 清空，存引用等于存一份空历史。
  final List<Map<String, dynamic>> _pendingPersists = <Map<String, dynamic>>[];

  void _queuePersistSnapshot(Map<String, dynamic> snapshot) {
    _pendingPersists.add(snapshot);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || _disposing) {
        return;
      }
      _flushPendingPersists();
      // 唯一的元数据刷新：`_flushPendingPersists` 内部不 notify，避免每次写盘
      // 各读一遍全量历史。
      _reloadSessionMeta();
    });
  }

  void _flushPendingPersists() {
    if (_pendingPersists.isEmpty) {
      return;
    }
    final pending = List<Map<String, dynamic>>.of(_pendingPersists);
    _pendingPersists.clear();
    for (final snapshot in pending) {
      saveChatHistory(snapshot);
    }
  }

  /// 正在跑的会话 id：本进程里模型忙 = 当前会话；落盘状态 `running` 也算。
  Set<String> get _runningSessionIds {
    final ids = <String>{};
    final current = _model.sessionId;
    if (_model.busy && current != null && current.isNotEmpty) {
      ids.add(current);
    }
    for (final meta in _historyMeta) {
      if (meta.status == 'running') {
        ids.add(meta.id);
      }
    }
    return ids;
  }

  /// 当前回合的实时活动（CMD-102）。
  ///
  /// 只读 `ChatModel` 已有的 `busy` / `pendingApprovals` / `runningTools` /
  /// `entries`，不新增状态源：侧栏与工作区会话树显示的动作永远和对话流一致。
  String _currentSessionActivity() {
    if (_model.pendingApprovals.isNotEmpty) {
      return 'waiting_approval';
    }
    if (!_model.busy) {
      return 'idle';
    }
    final running = _model.runningTools;
    if (running.isNotEmpty) {
      final name = (running.last.toolName ?? '').toLowerCase();
      if (name.contains('write') ||
          name.contains('edit') ||
          name.contains('patch') ||
          name.contains('notebook')) {
        return 'editing';
      }
      if (name.contains('glob') ||
          name.contains('grep') ||
          name.contains('search') ||
          name.contains('find') ||
          name.contains('web') ||
          name == 'read' ||
          name.contains('list')) {
        return 'searching';
      }
      if (name.contains('cmd') ||
          name.contains('shell') ||
          name.contains('powershell') ||
          name.contains('bash') ||
          name.contains('exec') ||
          name.contains('terminal')) {
        return 'running_cmd';
      }
      return 'thinking';
    }
    // 没有还在跑的工具：思考流 / 正文流都算「思考中」。
    for (final entry in _model.entries.reversed) {
      if (entry.kind == ChatEntryKind.thinking) {
        return 'thinking';
      }
      if (entry.kind == ChatEntryKind.assistant && entry.text.trim().isNotEmpty) {
        return 'thinking';
      }
      if (entry.kind == ChatEntryKind.user) {
        break;
      }
    }
    return 'thinking';
  }

  /// 分发给会话栏 / 工作区会话树的实时活动表（CMD-102）。
  ///
  /// 当前会话用真实回合状态；其它「运行中」会话没有本进程的模型对象，
  /// 只能按后台运行给一个中性的 `thinking`。
  Map<String, String> get _sessionActivities {
    final ids = _runningSessionIds;
    if (ids.isEmpty) {
      return const {};
    }
    final current = _model.sessionId;
    final currentActivity = _currentSessionActivity();
    return {
      for (final id in ids)
        id: id == current ? currentActivity : 'thinking',
    };
  }

  /// 把当前会话拍成内存快照（切走 / 新建前调用，草稿与附件一并保留）。
  void _captureParallelSession() {
    final id = _model.sessionId;
    if (id == null || id.isEmpty || _model.messages.isEmpty) {
      return;
    }
    final firstUser = _model.messages.firstWhere(
      (message) => message.role == 'user',
      orElse: () => _model.messages.first,
    );
    var title = firstUser.content.trim();
    if (title.length > 32) {
      title = '${title.substring(0, 32)}…';
    }
    if (title.isEmpty) {
      title = '未命名对话';
    }
    _parallelSessions[id] = _SessionSnapshot(
      session: ChatHistorySession(
        id: id,
        title: title,
        createdAt: _model.createdAt,
        updatedAt: DateTime.now(),
        messages: [
          for (final message in _model.messages)
            ChatHistoryMessage(message.role, message.content),
        ],
        steps: _model.stepsJson(),
        turnDurations: List<int>.of(_model.turnDurationsMs),
        promptTimeline: List<PromptSnapshot>.of(_model.promptTimeline),
        workspace: _activeWorkspace,
        status: _model.busy ? 'running' : 'completed',
        modifiedFiles: List<String>.of(_model.changedFiles),
      ),
      draft: _input.text,
      attachments: List<String>.of(_attachments),
    );
  }

  /// 左侧常驻会话栏（预览收起时贴在 `_buildPreviewRow()` 最左侧）。
  Widget _buildSessionSidebar({double width = 224}) {
    return ChatSessionSidebar(
      sessions: _historyMeta,
      activeSessionId: _model.sessionId,
      runningSessionIds: _runningSessionIds,
      sessionActivities: _sessionActivities,
      onSelectSession: _selectSessionById,
      onNewSession: _newSession,
      onOpenSettings: _openAiSettings,
      onResumeSession: _resumeSession,
      onDeleteSession: _deleteSessionById,
      onCollapse: () => setState(() => _sidebarOpen = false),
      width: width,
    );
  }

  /// 切换会话：优先用内存快照（草稿 / 附件 / 展开状态不丢），否则从 `chat.db` 读。
  void _selectSessionById(String id) {
    if (id.isEmpty || id == _model.sessionId) {
      return;
    }
    // 用户 2026-12-05 口径：当前会话在跑也可以切走 —— 它留在自己的槽位里继续跑，
    // 切回来时把它「后台攒下的事件」一次性灌回界面（见 `AgentChannel._pending`）。
    final wasBusy = _model.busy;
    // 先落盘当前会话，再拍内存快照（快照只服务本次进程的快速切换）。
    _persist(notify: false);
    _captureParallelSession();
    if (wasBusy) {
      _detachBusySessionForParallelRun();
    }
    // 目标会话如果本身就有一条独占槽位（之前被切走过且还在跑），回到它那条。
    _rebindSlotForSession(id);
    final cached = _parallelSessions[id];
    if (cached != null) {
      _applySessionSnapshot(cached);
    } else {
      final session = loadChatHistorySession(id);
      if (session == null) {
        _showTransient('读取历史会话失败（记录可能已被删除）');
        return;
      }
      _restoreSession(session);
    }
    _reloadSessionMeta();
  }

  /// 把面板重新绑到某条会话的模型与槽位（它若已有独占槽位就回到那条）。
  void _rebindSlotForSession(String id) {
    final model = _models[id];
    if (model != null) {
      _activeModel = model;
    } else if (_activeModel.sessionId == id) {
      // 已经是当前模型（不动）。
    } else {
      // 还没为这条会话建过模型：给它一份干净的，历史由 `_restoreSession` 灌入。
      _activeModel = ChatModel();
    }
    final slot = _slotBySessionId[id] ?? 'main';
    _activeSlot = slot;
    bindChatSlot(slot);
    // 切回一条**还在跑**的并行会话：它后台攒下的事件由 `bindChatSlot` 灌回流里，
    // 这里把进程状态也对齐一次（进程可能已经在后台退出了）。
    if (slot != 'main' && !agentRunning) {
      _start();
    }
  }

  /// 把内存快照灌回模型（连同草稿与附件）。
  void _applySessionSnapshot(_SessionSnapshot snapshot) {
    _restoreSession(snapshot.session);
    setState(() {
      _input.text = snapshot.draft;
      _input.selection = TextSelection.collapsed(
        offset: snapshot.draft.length,
      );
      _attachments
        ..clear()
        ..addAll(snapshot.attachments);
    });
  }

  /// 新对话（左侧栏 / 会话树的「+ 新对话」）：保留当前会话后清空模型。
  void _newSession() {
    // 用户 2026-12-05 口径：回合进行中**也**允许新建对话 —— 旧会话留在它自己的
    // agent 进程里继续跑，新会话换一条独立槽位，两边上下文与改动文件互不可见。
    final wasBusy = _model.busy;
    // CMD-131：以前这里是同步 `_persist` + `_captureParallelSession` + `_restart`
    // （`_restart` 里又一次 `_persist`），三次整份历史序列化 + 三次写盘 + 元数据重读
    // 全压在点击栈里。会话越长点击越像死机。现在只把**当前模型登记进待落盘队列**，
    // 写盘推到首帧之后；`_restart` 不再重复落盘（它落的是即将被清空的旧内容）。
    final snapshot = _model.historyJson(
      workspace: _activeWorkspace,
      markResumable: _model.busy,
    );
    if (snapshot != null) {
      _queuePersistSnapshot(snapshot);
    }
    _captureParallelSession();
    if (wasBusy) {
      _detachBusySessionForParallelRun();
    }
    _bindSlotForNewSession();
    _restart(persist: false);
    // 会话元数据也是同步 FFI（整份历史索引一次读完）。点击栈里只挂一次首帧后的刷新，
    // 与落盘队列共用同一个 postFrame，避免「点一下就顿一下」。
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && !_disposing) {
        _reloadSessionMeta();
      }
    });
  }

  /// 让「正在跑的那条会话」继续在自己独占的槽位里跑，面板不再消费它的事件。
  ///
  /// 只做三件事：把正在跑的进程**按它原来的槽位名**登记给这条会话、把它的模型
  /// 存进 `_models`、把面板的当前模型换成一份全新的空模型。
  ///
  /// 为什么不是「先 stopAgent 再新开」：那会把正在跑的回合连根杀掉（用户要的正是
  /// 让它跑完）。所以这里换的是**面板消费哪条通道**，不是进程的生死。
  ///
  /// 为什么不给旧会话「改名」到新槽位：Rust 的槽位就是进程的键，改名等于换一个
  /// 空槽 —— 正在跑的那条进程会立刻变成没人认领的孤儿。旧会话就留在它原来的
  /// 名字上（通常是 `main`），新会话去占一条新的 `chat<N>`。
  void _detachBusySessionForParallelRun() {
    final id = _model.sessionId;
    if (id == null || id.isEmpty) {
      return;
    }
    // 旧会话留占它**当前**的槽位（进程已经在那儿跑），把模型存档。
    _slotBySessionId[id] = _activeSlot;
    _models[id] = _model;
    // 旧会话的通道继续在后台收事件（`deactivate` 只是不推给界面，轮询不停）。
    if (_activeSlot != 'main') {
      chatChannelFor(_activeSlot).deactivate();
    }
    _activeModel = ChatModel();
  }

  /// 给「即将新建的会话」挑一条槽位。
  ///
  /// `main` 没被别的会话占着就用 `main`：省一条常驻进程，也让绝大多数用户的
  /// 行为与改动前完全一致（只有真的并发时才多开一条）。
  void _bindSlotForNewSession() {
    final mainTaken = _slotBySessionId.values.any((slot) => slot == 'main');
    if (!mainTaken) {
      _activeSlot = 'main';
      bindChatSlot('main');
      return;
    }
    final slot = _allocateChatSlot();
    _usedChatSlots.add(slot);
    _activeSlot = slot;
    bindChatSlot(slot);
  }

  /// 分配一条新槽位名（只增不减，避免复用仍被旧进程占着的名字）。
  String _allocateChatSlot() {
    while (true) {
      final slot = 'chat${_nextChatSlotNumber++}';
      if (!_usedChatSlots.contains(slot)) {
        return slot;
      }
    }
  }

  /// 断点续跑：读回会话 + 中断提问，自动发一条干净的继续指令。
  Future<void> _resumeSession(String id) async {
    if (id.isEmpty) {
      return;
    }
    if (_model.busy) {
      if (id == _model.sessionId) {
        return;
      }
      // 用户 2026-12-05 口径：当前会话在跑也允许切走 —— 它留在自己的槽位里继续跑。
      _detachBusySessionForParallelRun();
    }
    if (id != _model.sessionId) {
      _persist(notify: false);
      _captureParallelSession();
      _rebindSlotForSession(id);
      final session = loadChatHistorySession(id);
      if (session == null) {
        _showTransient('读取历史会话失败（记录可能已被删除）');
        return;
      }
      _restoreSession(session);
    }
    final session = loadChatHistorySession(id);
    final prompt = session?.interruptedPrompt.trim() ?? '';
    if (prompt.isEmpty) {
      _reloadSessionMeta();
      return;
    }
    final text = '请从上次中断处继续未完成的任务：$prompt';
    setState(() {
      _input.text = text;
      _input.selection = TextSelection.collapsed(offset: text.length);
    });
    _send();
    _reloadSessionMeta();
  }

  /// 删除会话（侧栏 / 树只传 id，元数据在这里查）。
  void _deleteSessionById(String id) {
    final meta = _historyMeta.firstWhere(
      (item) => item.id == id,
      orElse: () => ChatHistoryMeta(
        id: id,
        title: '未命名对话',
        createdAt: null,
        updatedAt: null,
        messageCount: 0,
      ),
    );
    _parallelSessions.remove(id);
    _deleteSession(meta);
  }

  /// 流式期间节流落盘：900ms 内最多一次，避免每个 delta 都序列化 `steps`。
  ///
  /// 触发点在 `_onEvent`（思考 / 正文 / 工具卡都算），因此即使进程被强制结束，
  /// 最多丢最后 0.9 秒的输出；用户提问由 `_send` 同步落盘，不会丢。
  void _schedulePersist() {
    if (_persistTimer?.isActive ?? false) {
      return;
    }
    _persistTimer = Timer(const Duration(milliseconds: 900), () {
      _persistTimer = null;
      _persist();
    });
  }

  /// 桌宠开着且语音可用时，用本轮最后一段正文朗读（规则见 `pet_voice.rs`）。
  ///
  /// 只在回合结束调一次；不读思考 / 工具输出，最多截 500 字，避免长文朗读
  /// 拖住交互。宠物没开、语音关着、服务没起时 Rust 会直接跳过或只记日志。
  void _speakPetReply() {
    if (!readPetStatus().open) {
      return;
    }
    String? reply;
    for (final entry in _model.entries.reversed) {
      if (entry.kind == ChatEntryKind.user) {
        break;
      }
      if (entry.kind == ChatEntryKind.assistant &&
          entry.text.trim().isNotEmpty) {
        reply = entry.text.trim();
        break;
      }
    }
    if (reply == null) {
      return;
    }
    if (reply.length > 500) {
      reply = reply.substring(0, 500);
    }
    speakPetVoice(reply);
  }

  /// 打开 / 收起工作区内嵌预览区（跟随项目选择；默认是 `<exe 根>/sandbox/workspace`）。
  ///
  /// Route A：预览不再是独立的沙箱顶层窗，而是 AI 窗左侧的一块内嵌面板 ——
  /// 独立窗里窗口本身向左扩，主搜索窗内嵌时只是在面板里多一栏。
  Future<void> _openSandbox() async {
    final opening = !_previewOpen;
    _setPreviewOpen(opening);
    if (opening) {
      _sandboxController.refreshWorkspace();
    }
  }

  // ── AI 设置面板（CMD-059）────────────────────────────────────────
  //
  // 原来的「更多设置」浮层四页（权限 / 工作区 / 工具 / 人格）已经搬进
  // `AiSettingsPanel`（`ai_settings_panel.dart`）：它同时承接了原来「设置 → AI」的
  // 模型 / 技能 / 用量与成本。对话面板这边只剩三件事：打开 / 关闭、保存后重读、
  // 以及「什么时候允许重启 agent」—— 那个判断只有这里能做（CMD-053）。

  /// 打开 AI 设置（默认「模型」；顶栏「管理人格…」传 `persona`）。
  void _openAiSettings({String tab = 'model'}) {
    setState(() {
      _settings = readChatSettings();
      _moreTab = tab;
      _moreOpen = true;
    });
  }

  void _closeMore() {
    setState(() => _moreOpen = false);
  }

  /// AI 设置浮层（CMD-063）：压暗遮罩 + 居中的 75% × 75% 卡片。
  ///
  /// 尺寸用**本面板**的 `constraints`（不是 `MediaQuery`）：对话面板既可能是 640 的
  /// 内嵌档、也可能在 1280 的独立窗口里，按屏幕算会溢出或飘到面板外。
  /// 夹取的下界是「实在放不下时的兜底」：窗口比 520×400 还小时按可用空间收，
  /// 保证小窗里也不出 overflow。
  Widget _buildAiSettingsOverlay() {
    return LayoutBuilder(
      builder: (context, constraints) {
        final maxW = constraints.maxWidth;
        final maxH = constraints.maxHeight;
        final width = (maxW * 0.75)
            .clamp(math.min(520.0, maxW), maxW)
            .toDouble();
        final height = (maxH * 0.75)
            .clamp(math.min(400.0, maxH), maxH)
            .toDouble();
        return Stack(
          children: [
            Positioned.fill(
              child: GestureDetector(
                key: const ValueKey('chat-ai-settings-barrier'),
                behavior: HitTestBehavior.opaque,
                onTap: _closeMore,
                child: ColoredBox(color: LunacColors.scrim),
              ),
            ),
            Center(
              child: SizedBox(
                width: width,
                height: height,
                child: AiSettingsPanel(
                  key: const ValueKey('chat-ai-settings'),
                  onClose: _closeMore,
                  initialTab: _moreTab,
                  debugPersonas: widget.debugPersonas,
                  onSettingsChanged: _reloadChatSettings,
                  onRequestAgentRestart: _requestAgentRestart,
                ),
              ),
            ),
          ],
        );
      },
    );
  }

  void _reloadSettings() {
    _settings = readChatSettings();
    _refreshPanelBackdrop();
  }

  /// AI 设置面板改完配置后的回调：重读一遍（背景图 / 审批档位等都在里面）。
  void _reloadChatSettings() {
    if (!mounted) {
      return;
    }
    _reloadAiModels();
    _reloadPersonas();
    _reloadSettings();
  }

  /// 重读 `ai.json` 的多模型清单（输入栏选择器 / AI 设置保存后都走这里）。
  void _reloadAiModels() {
    final config = readAiConfig();
    _aiModels = aiModelProfiles(config);
    _activeAiProfile = activeAiModel(config);
  }

  /// 思考力度的中文名（输入栏 / 选择器共用；空 = 跟随 chat.json 旧开关）。
  String _effortLabel(String effort) => switch (effort) {
    'off' => '关闭',
    'low' => '低',
    'medium' => '中',
    'high' => '高',
    _ => _settings.thinking ? '中' : '关闭',
  };

  /// 输入栏当前模型名：保存的名字优先，其次模型 id；没配置时退回 `system/init`。
  String get _activeModelLabel {
    final profile = _activeAiProfile;
    final name = profile?.name.trim() ?? '';
    if (name.isNotEmpty) {
      return name;
    }
    final model = profile?.model.trim() ?? '';
    if (model.isNotEmpty) {
      return model;
    }
    final reported = _model.modelName?.trim() ?? '';
    return reported.isEmpty ? '未配置模型' : reported;
  }

  /// 保存当前激活模型 + 思考力度，并让下一回合生效（回合中则延后重启）。
  void _saveActiveModel({String? effort}) {
    final profile = _activeAiProfile;
    if (profile == null) {
      return;
    }
    final models = List<AiModelProfile>.of(_aiModels);
    final nextEffort = effort ?? profile.thinkingEffort;
    final index = models.indexWhere((item) => item.id == profile.id);
    final updated = AiModelProfile(
      id: profile.id,
      name: profile.name,
      provider: profile.provider,
      url: profile.url,
      key: profile.key,
      model: profile.model,
      thinkingEffort: nextEffort,
      vision: profile.vision,
    );
    if (index >= 0) {
      models[index] = updated;
    } else {
      models.add(updated);
    }
    final reason = saveAiConfig({
      'savedModels': [for (final item in models) item.toJson()],
      'activeModelId': updated.id,
      // 顶层字段同步生效模型：老宿主 / 老配置文件仍读这四个键。
      'provider': updated.provider,
      'url': updated.url,
      'key': updated.key,
      'model': updated.model,
      'thinkingEffort': updated.thinkingEffort,
    });
    if (reason != null) {
      _model.addError('切换模型失败：$reason');
      if (mounted) {
        setState(() {});
      }
      return;
    }
    _reloadAiModels();
    _applyAiConfigRestart();
    if (mounted) {
      setState(() {});
    }
  }

  /// 切换模型 / 思考力度后的生效点：空闲立刻重启，回合中延后（CMD-053）。
  void _applyAiConfigRestart() {
    if (_model.busy) {
      _pendingAgentRestart = true;
      _showTransient('模型已保存，当前回合结束后自动重启生效');
      return;
    }
    _restartAgent();
  }

  /// 点击输入栏模型选择器：列出 `savedModels`，每个模型带四档思考力度。
  Future<void> _showInputModelPicker() async {
    _reloadAiModels();
    final profiles = _aiModels;
    if (profiles.isEmpty) {
      return;
    }
    final activeId = _activeAiProfile?.id ?? '';
    await showDialog<void>(
      context: context,
      barrierColor: LunacColors.scrim,
      builder: (dialogContext) {
        return StatefulBuilder(
          builder: (context, setDialogState) {
            final active = _activeAiProfile;
            return AlertDialog(
              key: const ValueKey('chat-model-picker'),
              backgroundColor: LunacColors.surface,
              contentPadding: const EdgeInsets.fromLTRB(14, 12, 14, 10),
              title: Text(
                '模型与思考力度',
                style: TextStyle(
                  color: LunacColors.text,
                  fontSize: 13,
                  fontWeight: FontWeight.w600,
                ),
              ),
              content: SizedBox(
                width: 460,
                child: SingleChildScrollView(
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      for (final profile in profiles)
                        _buildInputModelRow(
                          profile,
                          active: profile.id ==
                              (active?.id.isNotEmpty == true
                                  ? active!.id
                                  : activeId),
                          onActivate: () {
                            setState(() {
                              _activeAiProfile = profile;
                            });
                            _saveActiveModel();
                            Navigator.of(dialogContext).pop();
                          },
                          onEffort: (effort) {
                            setState(() {
                              _activeAiProfile = profile;
                            });
                            _saveActiveModel(effort: effort);
                            Navigator.of(dialogContext).pop();
                          },
                        ),
                      const SizedBox(height: 4),
                      Text(
                        '切换后下一回合生效；回合进行中会在收口后自动重启。',
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 10.5,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              actions: [
                TextButton(
                  onPressed: () => Navigator.of(dialogContext).pop(),
                  child: const Text('关闭'),
                ),
              ],
            );
          },
        );
      },
    );
  }

  /// 模型选择器里的一行：模型名 / 供应商，四档思考力度与「当前」徽标同排。
  Widget _buildInputModelRow(
    AiModelProfile profile, {
    required bool active,
    required VoidCallback onActivate,
    required ValueChanged<String> onEffort,
  }) {
    final name = profile.name.trim().isNotEmpty
        ? profile.name.trim()
        : (profile.model.trim().isEmpty ? profile.id : profile.model.trim());
    final effort = profile.thinkingEffort;
    return Container(
      key: ValueKey('chat-model-option-${profile.id}'),
      margin: const EdgeInsets.only(bottom: 6),
      padding: const EdgeInsets.fromLTRB(10, 8, 8, 8),
      decoration: BoxDecoration(
        color: active
            ? LunacColors.accent.withValues(alpha: 0.10)
            : LunacColors.background,
        border: Border.all(
          color: active ? LunacColors.accent : LunacColors.border,
        ),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Row(
        children: [
          Expanded(
            child: InkWell(
              borderRadius: BorderRadius.circular(6),
              onTap: onActivate,
              child: Row(
                children: [
                  Icon(
                    active
                        ? Icons.radio_button_checked
                        : Icons.radio_button_unchecked,
                    size: 14,
                    color: active ? LunacColors.accent : LunacColors.textMuted,
                  ),
                  const SizedBox(width: 7),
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
                            fontWeight: active
                                ? FontWeight.w600
                                : FontWeight.w400,
                          ),
                        ),
                        Text(
                          '${profile.provider.isEmpty ? '自定义' : profile.provider} · '
                          '${_effortLabel(effort)}',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: LunacColors.textMuted,
                            fontSize: 10.5,
                          ),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
          const SizedBox(width: 8),
          // CMD-101：4 档力度与「当前」徽标在同一条水平线上，力度紧贴徽标左侧。
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              for (final option in const [
                ('off', '关闭'),
                ('low', '低'),
                ('medium', '中'),
                ('high', '高'),
              ])
                Padding(
                  padding: const EdgeInsets.only(left: 4),
                  child: InkWell(
                    key: ValueKey(
                      'chat-model-effort-${profile.id}-${option.$1}',
                    ),
                    borderRadius: BorderRadius.circular(999),
                    onTap: () => onEffort(option.$1),
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 7,
                        vertical: 3,
                      ),
                      decoration: BoxDecoration(
                        color: effort == option.$1
                            ? LunacColors.accent.withValues(alpha: 0.18)
                            : LunacColors.surface,
                        border: Border.all(
                          color: effort == option.$1
                              ? LunacColors.accent
                              : LunacColors.border,
                        ),
                        borderRadius: BorderRadius.circular(999),
                      ),
                      child: Text(
                        option.$2,
                        style: TextStyle(
                          color: effort == option.$1
                              ? LunacColors.text
                              : LunacColors.textDim,
                          fontSize: 10.5,
                        ),
                      ),
                    ),
                  ),
                ),
              if (active) ...[
                const SizedBox(width: 6),
                Container(
                  key: ValueKey('chat-model-active-${profile.id}'),
                  padding: const EdgeInsets.symmetric(
                    horizontal: 6,
                    vertical: 1,
                  ),
                  decoration: BoxDecoration(
                    color: LunacColors.accent.withValues(alpha: 0.16),
                    borderRadius: BorderRadius.circular(999),
                  ),
                  child: Text(
                    '当前',
                    style: TextStyle(
                      color: LunacColors.accent,
                      fontSize: 10,
                    ),
                  ),
                ),
              ],
            ],
          ),
        ],
      ),
    );
  }

  /// AI 设置面板请求重启 agent（技能 / 人格 / 工具改动之后）。
  ///
  /// 交给 `_applySettings` 现有那条路：它已经处理了「回合进行中不杀 agent」。
  void _requestAgentRestart({bool immediate = false, String? notice}) {
    if (_model.busy) {
      // CMD-053：回合进行中绝不腰斩 agent；设置保存在盘上，收口后自动重启。
      _pendingAgentRestart = true;
      _showTransient(notice ?? 'AI 设置已保存，回合结束后自动重启生效');
      return;
    }
    _restartAgent();
    _showTransient(notice ?? 'AI 已重启');
  }

  /// 保存设置并重启 agent（这几项都只在 spawn 时生效，v1 同语义）。
  ///
  /// 返回 null = 成功（已落盘 + agent 已重启），否则是可读的失败原因。斜杠命令
  /// （`/think` `/mode` `/profile` `/tools` …）拿这个返回值往对话流里回话 ——
  /// 失败原因不写进界面状态，只回给命令。
  String? _applySettings(
    Map<String, Object?> patch,
    String okMessage, {
    bool restart = true,
  }) {
    final error = saveChatSettings(patch);
    if (error != null) {
      return error;
    }
    // CMD-053：回合进行中**不许**杀 agent。这些设置都只在 spawn 时读，所以「现在重启」
    // 与「这一轮跑完再重启」的最终效果一模一样，但后者不会把用户正跑到一半的工作
    // （工具调用、子代理、写了一半的文件）一起抹掉。等 `_onEvent` 看到 busy 落下再重启。
    final defer = restart && _model.busy;
    if (defer) {
      _pendingAgentRestart = true;
    }
    setState(() {
      _reloadSettings();
    });
    if (!restart) {
      _model.addNotice(okMessage);
      return null;
    }
    if (defer) {
      _model.addNotice('设置已保存，将在当前回合结束后自动重启生效');
      setState(() {});
      return null;
    }
    _restartAgent();
    return null;
  }

  /// 重启常驻 agent（不换会话、不重开面板）。
  ///
  /// CMD-053 的三条硬约束（缺一条就会留下卡死的界面）：
  ///   · 先清 `_pendingAgentRestart` 与兜底闸 —— 这次重启本身就是它们的执行者，
  ///     留着会让 4 秒后 / 下一轮收口时再重启一次；
  ///   · `_model.busy` 还挂着时必须先 `abortInFlight()`：旧进程马上被杀，那条
  ///     `result` 永不回来，`busy` 会**永久**留在 true（输入栏永远「正在停止…」）；
  ///   · 新进程起来后把已有对话回灌给它，否则重启一次就等于把上下文清空。
  void _restartAgent() {
    // CMD-038：旧进程被杀，那条 `result{paused}` 永远不会回来了 —— 标志必须当场清。
    _pendingAgentRestart = false;
    _stopFallbackTimer?.cancel();
    _stopFallbackTimer = null;
    if (_model.busy) {
      _model.abortInFlight(notice: '已重启 AI 会话');
    }
    stopAgent();
    setState(() => _stopping = false);
    _start();
    // 新起的 `agent.exe` 手里没有任何上下文；不灌一次，用户既有的对话在模型眼里
    // 就是「不存在」，下一条提问会像是第一次开口。
    if (_model.messages.isNotEmpty) {
      _syncAgentHistory();
    }
  }

  /// 展开 / 收起历史列表（面板内切换，不新开窗口）。
  void _toggleHistory() {
    if (_historyOpen) {
      // 关掉就清空搜索词：下次打开回到完整列表，不会莫名其妙只剩几条。
      _historySearch.clear();
      setState(() {
        _historyOpen = false;
        _historyQuery = '';
      });
      // 回到对话流时列表是重新挂上的，滚动位置要等这一帧布局完再判定。
      WidgetsBinding.instance.addPostFrameCallback((_) => _onScrollChanged());
      return;
    }
    setState(() {
      _historyMeta = loadChatHistoryMeta();
      _historyOpen = true;
      _moreOpen = false;
      _armedRewind = null;
    });
  }

  /// 点历史行：只在这一刻读取完整 payload，避免首屏解析全部会话。
  void _restoreSessionById(ChatHistoryMeta meta) {
    final session = loadChatHistorySession(meta.id);
    if (session == null) {
      _showTransient('读取历史会话失败（记录可能已被删除）');
      return;
    }
    _restoreSession(session);
  }

  /// 恢复一份历史会话：先落盘当前会话，再替换界面条目并回灌 agent 上下文。
  void _restoreSession(ChatHistorySession session) {
    _persist();
    // 改动快照只活在本次进程（v1 同语义），切会话时一起清掉；
    // 但过程快照（思考 / 工具卡 / 已修改的文件）随会话落盘，这里要按回合插回去。
    _resetChangeTracking();
    // CMD-130C：切会话必须立刻放掉渲染缓存（跨会话留 Widget 子树就是内存泄漏）。
    _bumpTurnCacheEpoch();
    clearChatMarkdownCache();
    setState(() {
      _model.restore(
        id: session.id,
        messages: [
          for (final message in session.messages)
            ChatMessage(message.role, message.content),
        ],
        createdAt: session.createdAt,
        steps: session.steps,
        turnDurations: session.turnDurations,
        promptTimeline: session.promptTimeline,
      );
      _seedChangedFilesFromSteps(session.steps);
      _historyOpen = false;
      _armedRewind = null;
      // CMD-131：恢复历史同样窗口化，起点给 [_restoredInitialTurns] 轮
      // （以前直接画全部回合 —— 长会话切回来的卡顿就出在这里）。
      _visibleTurns = _restoredInitialTurns;
      _hiddenTurnCount = 0;
      // CMD-045R：换会话同样清空展开集合。旧会话的 seq 若留在里面，新会话的滚动会被
      // 一个根本不存在的展开卡片压住（非 force 滚动一路被 return 掉）。
      _expandedCompactionSeqs.clear();
    });
    if (!agentRunning) {
      _start();
    }
    // 只换历史、不触发模型调用（协议见 docs/flutter-migration.md）。
    //
    // CMD-045：把恢复出来的**最后一次压缩摘要**一并带过去。`chat.db` 里存的是压缩后的
    // 可见对话，摘要本身不在 messages 里 —— 不带过去，用户看到卡片、模型却完全不知道
    // 那段历史，接着干活就把已确定过的事重做一遍。
    final compactionSummary = _model.latestCompactionSummary;
    sendAgentLine(
      jsonEncode(
        setHistoryPayload([
          for (final message in session.messages)
            {'role': message.role, 'content': message.content},
        ], compactionSummary: compactionSummary),
      ),
    );
    _scrollToEnd(force: true);
  }

  /// 历史会话的「更改文件」列表：从过程快照里的写类工具重建（v1 `SessionStep.path` 同口径）。
  ///
  /// 只还原**列表**：这些文件有没有可回退的快照由 `_computeChangeStats` 现查，查不到就
  /// 标「已无快照」—— 不把「列出来」当成「还能还原」（`forbidden.md` §禁用 1）。
  void _seedChangedFilesFromSteps(List<dynamic> steps) {
    final workdir = _settings.workspace;
    for (final path in changedFilesFromSteps(
      steps,
      resolve: (path) => _absoluteAgentPath(path, workdir),
    )) {
      _model.noteChangedFile(path, workspace: workdir);
    }
    // 历史会话也要把「AI 改过的文件」放回预览活动流（绝对路径原样引用）。
    // 只补最近 8 个：恢复历史不是「把 200 个文件全读一遍」，那会把 UI 线程钉住。
    for (final path in _model.changedFiles.take(8)) {
      _enqueueArtifactPreview(path, kind: 'file');
    }
    _deliverPreviewRequests();
  }

  void _deleteSession(ChatHistoryMeta session) {
    if (!deleteChatHistory(session.id)) {
      return;
    }
    // 会话没了 ⇒ 它在 temp/change-review 下的文件副本也不该留着（v1 `prune_frames`）。
    final survivors = [
      for (final item in loadChatHistoryMeta()) item.id,
      if (_model.sessionId != null && _model.sessionId != session.id)
        _model.sessionId!,
    ];
    pruneChangeSessions(survivors);
    final wasCurrent = _model.sessionId == session.id;
    setState(() {
      _historyMeta = [
        for (final item in _historyMeta)
          if (item.id != session.id) item,
      ];
    });
    if (wasCurrent) {
      // 删的是当前这条：把对话区按「新对话」重置 —— 否则抽屉关掉后，
      // 界面还留着已经删掉的那段内容（用户 2026-11-14 报障）。
      //
      // 不能先 `_persist()`：那会把刚删掉的会话原样写回去。
      stopAgent();
      _resetChangeTracking();
      setState(() {
        _model.clear();
        _historyOpen = false;
        _armedRewind = null;
        _startError = null;
      });
      _start();
    }
    // CMD-098：删除后重读一次元数据，左侧栏 / 会话树不会留下幽灵会话。
    _reloadSessionMeta();
  }

  /// 会话轨迹（§待办 3-28.12）：把一条已落盘的会话拍平成 NDJSON 事件行，只读预览，
  /// 需要时再导出成 `.jsonl`。
  ///
  /// 三件事刻意不做：**不发请求**（导出 ≠ 重放）、**不在前端脱敏**（宿主 `mask_secrets` 是
  /// 唯一规则）、**不在前端截断**（单字段 4000 字 / 2000 行 / 预览 256 KiB 都由宿主管）。
  void _showSessionTrace(ChatHistorySession session) =>
      _showTrace('轨迹：${session.title}', _sessionForExport(session));

  /// 历史列表只有元数据；看轨迹时才按 id 读完整会话。
  void _showSessionTraceMeta(ChatHistoryMeta meta) {
    final session = loadChatHistorySession(meta.id);
    if (session == null) {
      _showTransient('读取历史会话失败（记录可能已被删除）');
      return;
    }
    _showSessionTrace(session);
  }

  void _showTrace(String title, Map<String, Object?> session) {
    final trace = readSessionTrace(session);
    // §待办 3-28.12 ①：SYSTEM / CONTEXT 两栏（只有字符数与哈希，没有正文）。
    final system = session['system'];
    final systemChars = system is Map && system['chars'] is num
        ? (system['chars'] as num).toInt()
        : 0;
    final systemSha = system is Map && system['sha256'] is String
        ? system['sha256'] as String
        : '';
    final contextBlock = session['context'];
    final contextPresent =
        contextBlock is Map && contextBlock['present'] == true;
    final contextChars = contextBlock is Map && contextBlock['chars'] is num
        ? (contextBlock['chars'] as num).toInt()
        : 0;
    final contextSha = contextBlock is Map && contextBlock['sha256'] is String
        ? contextBlock['sha256'] as String
        : '';
    // §待办 3-28.12 ①：逐轮时间线的摘要（明细就在下面的轨迹里）。
    final timelineRaw = session['promptTimeline'];
    final snapshots = <PromptSnapshot>[
      for (final item in (timelineRaw is List ? timelineRaw : const []))
        ?PromptSnapshot.fromJson(item),
    ];
    String? timelineSummary;
    if (snapshots.isNotEmpty) {
      final systemHashes = snapshots
          .map((snapshot) => snapshot.systemSha)
          .where((sha) => sha.isNotEmpty)
          .toSet();
      final injected = snapshots
          .where((snapshot) => snapshot.contextPresent)
          .length;
      timelineSummary =
          '逐轮快照 ${snapshots.length} 条（第 ${snapshots.first.turn}–${snapshots.last.turn} 轮）'
          ' · SYSTEM ${systemHashes.length} 种哈希 · CONTEXT 注入 $injected 次'
          ' · 逐轮明细见下方轨迹';
    }
    String? note;
    showDialog<void>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setDialogState) => AlertDialog(
          backgroundColor: LunacColors.background,
          title: Text(
            title,
            style: TextStyle(color: LunacColors.text, fontSize: 13.5),
          ),
          content: SizedBox(
            width: 720,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Text(
                  trace.ok
                      ? '${trace.count} 行 · ${trace.bytes} 字节'
                            '${trace.truncated ? ' · 已截断（单字段 4000 字 / 2000 行上限）' : ''}'
                            ' · 已脱敏（密钥 / Bearer 都打码）'
                      : (trace.error.isEmpty ? '读不了这条会话的轨迹' : trace.error),
                  style: TextStyle(
                    color: trace.ok
                        ? LunacColors.textMuted
                        : LunacColors.danger,
                    fontSize: 11,
                    height: 1.4,
                  ),
                ),
                const SizedBox(height: 8),
                // §待办 3-28.12 ①：SYSTEM / CONTEXT 两栏（只有字符数与哈希，正文不发）。
                Row(
                  children: [
                    Expanded(
                      child: _traceColumn(
                        'SYSTEM',
                        systemSha.isEmpty
                            ? '没有上报（老版本 agent / 本会话还没聊过）'
                            : '$systemChars 字符 · sha256 '
                                  '${_shortHash(systemSha)}',
                      ),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: _traceColumn(
                        'CONTEXT',
                        contextPresent
                            ? '$contextChars 字符 · sha256 '
                                  '${_shortHash(contextSha)}'
                            : '本轮没有注入长期记忆',
                      ),
                    ),
                  ],
                ),
                if (timelineSummary != null) ...[
                  const SizedBox(height: 6),
                  Text(
                    timelineSummary,
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10.5,
                      height: 1.4,
                    ),
                  ),
                ],
                const SizedBox(height: 8),
                Container(
                  height: 340,
                  padding: const EdgeInsets.all(8),
                  decoration: BoxDecoration(
                    color: LunacColors.surface,
                    borderRadius: BorderRadius.circular(6),
                    border: Border.all(color: LunacColors.divider),
                  ),
                  child: SingleChildScrollView(
                    child: SelectableText(
                      trace.ok ? trace.lines.join('\n') : '',
                      style: TextStyle(
                        color: LunacColors.textDim,
                        fontSize: 10.5,
                        height: 1.45,
                        fontFamily: 'Consolas',
                        fontFamilyFallback: const ['Courier New', 'monospace'],
                      ),
                    ),
                  ),
                ),
                if (note != null)
                  Padding(
                    padding: const EdgeInsets.only(top: 8),
                    child: SelectableText(
                      note!,
                      style: TextStyle(
                        color: note!.startsWith('已导出')
                            ? LunacColors.textMuted
                            : LunacColors.danger,
                        fontSize: 11,
                        height: 1.4,
                      ),
                    ),
                  ),
              ],
            ),
          ),
          actions: [
            LunacButton(label: '关闭', onPressed: () => Navigator.of(ctx).pop()),
            LunacButton(
              label: '导出 .jsonl',
              tone: LunacButtonTone.primary,
              onPressed: trace.ok
                  ? () {
                      final result = exportSessionJsonl(session);
                      setDialogState(() {
                        note = result.ok
                            ? '已导出：${result.path}（${result.count} 行'
                                  '${result.truncated ? '，已截断' : ''}）'
                            : result.error;
                      });
                    }
                  : null,
            ),
          ],
        ),
      ),
    );
  }

  /// 导出 / 预览用的会话形状：与 `chat_history` 落盘的一致（steps 原样透传）。
  Map<String, Object?> _sessionForExport(ChatHistorySession session) => {
    'id': session.id,
    'title': session.title,
    'createdAt': session.createdAt?.millisecondsSinceEpoch,
    'updatedAt': session.updatedAt?.millisecondsSinceEpoch,
    'messages': [
      for (final message in session.messages)
        {'role': message.role, 'content': message.content},
    ],
    'steps': session.steps,
    if (session.turnDurations.isNotEmpty)
      'turnDurations': session.turnDurations,
    // §待办 3-28.12 ①：逐轮 SYSTEM / CONTEXT 时间线（只有哈希与字符数）。
    if (session.promptTimeline.isNotEmpty)
      'promptTimeline': [
        for (final snapshot in session.promptTimeline) snapshot.toJson(),
      ],
    // §待办 3-28.12 ①：SYSTEM / CONTEXT 两栏（只有哈希与字符数，没有正文）。
    if (session.systemSha.isNotEmpty)
      'system': {'chars': session.systemChars, 'sha256': session.systemSha},
    if (session.contextPresent)
      'context': {
        'present': true,
        'chars': session.contextChars,
        'sha256': session.contextSha,
      },
  };

  /// 轨迹弹窗的两栏（SYSTEM / CONTEXT）：小标题 + 一行说明。
  Widget _traceColumn(String title, String detail) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
    decoration: BoxDecoration(
      color: LunacColors.surface,
      borderRadius: BorderRadius.circular(6),
      border: Border.all(color: LunacColors.divider),
    ),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          title,
          style: TextStyle(
            color: LunacColors.textMuted,
            fontSize: 10,
            letterSpacing: 0.8,
            fontWeight: FontWeight.w600,
          ),
        ),
        const SizedBox(height: 2),
        Text(
          detail,
          style: TextStyle(
            color: LunacColors.textDim,
            fontSize: 10.5,
            height: 1.4,
          ),
        ),
      ],
    ),
  );

  String _shortHash(String hash) =>
      hash.length <= 12 ? hash : hash.substring(0, 12);

  /// 历史行的时间：近期用相对时间，超过 30 天直接给日期。
  String _relativeTime(DateTime? time) {
    if (time == null) {
      return '未知时间';
    }
    final diff = DateTime.now().difference(time);
    if (diff.inMinutes < 1) {
      return '刚刚';
    }
    if (diff.inHours < 1) {
      return '${diff.inMinutes} 分钟前';
    }
    if (diff.inDays < 1) {
      return '${diff.inHours} 小时前';
    }
    if (diff.inDays < 30) {
      return '${diff.inDays} 天前';
    }
    final local = time.toLocal();
    final month = local.month.toString().padLeft(2, '0');
    final day = local.day.toString().padLeft(2, '0');
    return '${local.year}-$month-$day';
  }

  void _respond(
    ChatEntry entry,
    bool allow, {
    Map<String, Object?>? updatedInput,
    String? note,
    String? message,
    bool rememberTool = false,
  }) {
    final requestId = entry.requestId;
    if (requestId == null || entry.handled) {
      return;
    }
    final sent = sendAgentLine(
      jsonEncode(
        approvalResponse(
          requestId,
          entry.toolUseId ?? '',
          allow: allow,
          updatedInput: updatedInput,
          message: message,
        ),
      ),
    );
    if (!sent) {
      // 不标记 handled：卡片留着，用户可以重试；否则会变成「点了没反应」。
      _model.addNotice('审批没有送达 agent（进程未启动或已退出），请点右上角「重试」后再试。');
      setState(() {});
      // CMD-080：输入卡更高之后，旁注可能落在视口下沿之外；点完审批必须让用户
      // 立刻看见「没送达」的反馈，所以这里主动滚到末尾一次。
      _scrollToEnd(force: true);
      return;
    }
    if (allow && rememberTool && canAlwaysAllowTool(entry.toolName)) {
      _sessionAllowedTools.add(entry.toolName!.trim());
    }
    setState(() {
      entry.handled = true;
      final label =
          note ?? (allow ? (rememberTool ? '已允许（本会话始终允许）' : '已允许') : '已拒绝');
      entry.detail = '${entry.detail ?? ''}\n$label'.trim();
    });
    // 白箱账本（W0）：用户点的那一下单独记一条（与弹卡前的 ask 组成完整链）。
    _logBoundary(
      entry.toolName ?? '',
      entry.input,
      allow ? SecurityDecision.allow : SecurityDecision.deny,
      (code: allow ? 'USER_ALLOW' : 'USER_DENY', detail: ''),
    );
  }

  /// `AskUserQuestion` 的结构化回包：`allow` + `updatedInput.answers`。
  ///
  /// `answers` 的键是题目原文、值是字符串或字符串数组（与 core-agent
  /// `ask_user_question()` 的读取口径一致）。回执只显示用户的选择，不留原始 JSON。
  void _respondAsk(ChatEntry entry, Map<String, Object?> answers) {
    final requestId = entry.requestId;
    if (requestId == null || entry.handled || answers.isEmpty) {
      return;
    }
    final sent = sendAgentLine(
      jsonEncode(
        approvalResponse(
          requestId,
          entry.toolUseId ?? '',
          allow: true,
          updatedInput: {'answers': answers},
        ),
      ),
    );
    if (!sent) {
      _model.addNotice('审批没有送达 agent（进程未启动或已退出），请点右上角「重试」后再试。');
      setState(() {});
      _scrollToEnd(force: true);
      return;
    }
    setState(() {
      entry.handled = true;
      entry.askAnswers = answers;
      entry.detail = '';
    });
    _logBoundary(entry.toolName ?? '', entry.input, SecurityDecision.allow, (
      code: 'USER_ALLOW',
      detail: '',
    ));
  }

  /// 批量答复一组命令审批（全部允许 / 全部取消）。
  ///
  /// agent 是**按序**逐个阻塞等回包的（见 core-agent `await_approval`），所以每一条都要答，
  /// 少答一条整批就会一直挂着。
  void _respondAll(Iterable<ChatEntry> targets, bool allow) {
    final label = allow ? '已允许' : '已拒绝';
    var failed = false;
    for (final entry in targets) {
      final requestId = entry.requestId;
      if (requestId == null || entry.handled) {
        continue;
      }
      final sent = sendAgentLine(
        jsonEncode(
          approvalResponse(requestId, entry.toolUseId ?? '', allow: allow),
        ),
      );
      if (!sent) {
        _model.addNotice('审批没有送达 agent（进程未启动或已退出），请点右上角「重试」后再试。');
        failed = true;
        break;
      }
      entry.handled = true;
      entry.detail = '${entry.detail ?? ''}\n$label'.trim();
      // 白箱账本（W0）：批量答复按条记（每条都能独立复盘）。
      _logBoundary(
        entry.toolName ?? '',
        entry.input,
        allow ? SecurityDecision.allow : SecurityDecision.deny,
        (code: allow ? 'USER_ALLOW' : 'USER_DENY', detail: ''),
      );
    }
    setState(() {});
    if (failed) {
      _scrollToEnd(force: true);
    }
  }

  /// 新对话：停掉旧进程 → 清空模型 → 重新拉起（v1 的「新会话」同语义）。
  void _restart({bool persist = true}) {
    // CMD-131：`_newSession` 已经把当前模型排进待落盘队列，这里再同步写一遍
    // 就是同一份内容落两次盘（而且是压在新会话首帧之前）。显式传 false。
    if (persist) {
      _persist();
    }
    stopAgent();
    _resetChangeTracking();
    // CMD-130C：换会话 / 新建对话必须清掉缓存，否则上一会话的 Widget 子树与
    // Markdown 解析结果会一直留在内存里。
    _bumpTurnCacheEpoch();
    clearChatMarkdownCache();
    setState(() {
      _model.clear();
      _historyOpen = false;
      _startError = null;
      _armedRewind = null;
      // CMD-038：新对话没有「正在停止」这回事（旧回合的收口事件已经不会被消费）。
      _stopping = false;
      // CMD-045R：展开集合是**按会话**的序号账本，新对话必须清空 —— 留着旧 seq
      // 会让新会话里同号的卡片莫名是展开态，还会一直压住自动跟随滚动。
      _expandedCompactionSeqs.clear();
    });
    _start();
  }

  /// 用户是否正在「跟随底部」（CMD-064）。
  ///
  /// 流式增量每来一段都会 `_scrollToEnd()`。原来只有「距底 > 160px」才不跟随，
  /// 于是用户往上翻 100px 读刚才那段时，下一个 token 就把他拽回底部。现在改成一道
  /// 显式开关：用户任何一次**主动**滚动只要离开底部 > 24px 就立刻停跟随，直到他自己
  /// 滚回底部 24px 以内才恢复。程序化 `animateTo` 不产生 `UserScrollNotification`，
  /// 所以不会自己把自己关掉。
  bool _autoScroll = true;

  /// CMD-105：距底超过这么多像素就浮出「回到底部」按钮。
  static const double _scrollToBottomRevealDistance = 120;

  /// 对话流当前是否停在底部之外（驱动输入卡上方的浮动回底按钮）。
  bool _showScrollToBottom = false;

  // ── CMD-130C 渲染一次缓存 ────────────────────────────────────────
  //
  // 已完成回合成品（抽屉 / 思考块 / 命令组 / 大总结）在**内容不变**时不必重建：
  // 滚动、侧栏刷新、输入框敲字都会整树重建，把几十个 `_ToolGroup` / `_TaskDrawer`
  // 重新搭一遍是纯浪费。
  //
  // 键按 spec 造型：`sessionId:turnIndex:revision`。revision 把**所有会影响这一回合
  // 子树内容的面板级状态**都折进去（见 [_flowRevision]）—— 这一条是必须的：
  // Widget 实例被复用时 Flutter 会跳过整棵子树的重建，任何没进键的状态都会变成
  // 「界面不刷新」的假死（实测：压缩卡的展开集合没进键，点了没反应）。
  //
  // 内存有上界（最多留 [_turnWidgetCacheMax] 个回合）。
  final Map<String, Widget> _turnWidgetCache = <String, Widget>{};
  int _turnCacheEpoch = 0;
  static const int _turnWidgetCacheMax = 24;

  /// 影响对话流子树的「内容版本号」：条目数 / 展开集合 / 窗口化轮数 / 改动统计。
  ///
  /// **不许**把流式增量本身放进来（否则每段 token 都换代，缓存等于没有）——
  /// 正在跑的那一回合压根不进缓存。
  String _flowRevision() {
    final expanded = _expandedCompactionSeqs.toList()..sort();
    // **不含 `entries.length`**：流式过程中它每个增量事件都会变，一旦进键，正在
    // 长的那一轮每来一段 token 就把**所有已完成回合**的折叠行判成新内容并重建
    // —— 长会话「跑起来 / 切回来就卡」的主因。缓存只服务 `mergeProcess` 那一行
    // （折叠态、惰性子节点），内容只跟「哪些块被并进来」与展开集合有关，
    // 与别处新增了多少条目无关。
    return '${expanded.join('.')}'
        '|$_visibleTurns'
        '|${_model.restored}'
        '|$_changeStatsRevision'
        '|$_turnCacheEpoch';
  }

  int _changeStatsRevision = 0;

  /// Markdown 正文块的成品缓存（同一段正文 + 同一套回调 = 同一棵子树）。
  final Map<String, Widget> _markdownFrameCache = <String, Widget>{};

  /// 让整份渲染缓存换代（历史可能变了）。
  void _bumpTurnCacheEpoch() {
    _turnCacheEpoch++;
    _changeStatsRevision++;
    _turnWidgetCache.clear();
    _markdownFrameCache.clear();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    // CMD-130C：窗口不可见时不该有任何循环动画 / 轮询在跑。
    final visible =
        state == AppLifecycleState.resumed ||
        state == AppLifecycleState.inactive;
    chatWindowVisible.value = visible;
    if (!visible) {
      // 轮询也跟着停：这些计时器读的都是本地小文件，但一秒好几次 × 多个计时器
      // 在最小化时纯属白烧。
      _changeTimer?.cancel();
      _attachTimer?.cancel();
      _cronTimer?.cancel();
      _taskTimer?.cancel();
      return;
    }
    _resumeTimers();
  }

  /// 窗口回到前台时重建那些被 `didChangeAppLifecycleState` 停掉的计时器。
  void _resumeTimers() {
    _changeTimer ??= Timer.periodic(
      const Duration(seconds: 1),
      (_) => _refreshChangeState(),
    );
    _attachTimer ??= Timer.periodic(
      const Duration(seconds: 1),
      (_) => _pollAttachments(),
    );
    _cronTimer ??= Timer.periodic(
      const Duration(seconds: 5),
      (_) => _refreshCronJobs(),
    );
    _taskTimer ??= Timer.periodic(
      const Duration(seconds: 5),
      (_) => _refreshTaskQueue(),
    );
  }

  /// CMD-124D3C：滚到顶部自动补更早回合时的一次性闸门 —— 避免「一次滚动
  /// 通知 = 连补好几轮」，也让 `_loadOlderTurn` 自己的 post-frame 先跑完
  /// （它负责把阅读位置钉住），再由这里的回调决定还要不要继续补。
  bool _autoLoadingEarlier = false;

  /// CMD-124E：认定「已经贴到顶部」的像素容差（自动补更早回合用）。
  static const double _earlierTurnsLoadSlop = 40;

  /// `_scroll` 的监听：只在「露不露按钮」真的翻转时 setState，滚动过程中
  /// 不重建整个面板。
  void _onScrollChanged() {
    if (!mounted || _disposing) {
      return;
    }
    // CMD-124E：这里**不再**触发自动补历史 —— 控制器在首帧布局时就会回调一次
    // （此时 `pixels == 0`、用户根本没有滚动），会被误判成「已经贴到顶部」而把
    // 隐藏的回合一次补完。自动补只认用户真正向上的滚动信号
    // （[_onEarlierTurnsScroll]）。
    final show = _isAwayFromBottom();
    if (show == _showScrollToBottom) {
      return;
    }
    setState(() => _showScrollToBottom = show);
  }

  /// 顶部自动加载：与「加载更早对话」按钮走同一条链路（[_loadOlderTurn]）。
  ///
  /// 只在「已经贴到顶部 40px 内且还有隐藏回合」时触发一次；回调里的递归
  /// 调用保证一轮接一轮地补，直到补完或用户把视口挪离顶部。
  void _maybeAutoLoadEarlier() {
    if (_autoLoadingEarlier || _hiddenTurnCount <= 0 || !_scroll.hasClients) {
      return;
    }
    final position = _scroll.position;
    if (!position.hasContentDimensions ||
        position.pixels > _earlierTurnsLoadSlop) {
      return;
    }
    _autoLoadingEarlier = true;
    // 先让 `_loadOlderTurn` 注册它自己的回调（清闸 + 补偏移），再注册这里的：
    // 顺序反了就会在 `_loadingOlderTurn` 还没落下时重入，原地打转。
    _loadOlderTurn();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _autoLoadingEarlier = false;
      if (!mounted || _disposing) {
        return;
      }
      _maybeAutoLoadEarlier();
    });
  }

  /// CMD-124E：**只有用户真的往上滚**才自动补更早回合。
  ///
  /// 挂在滚动控制器上的判定会把首帧布局（`pixels == 0`、用户还没滚动）当成
  /// 「贴到顶部」，默认只剩 1 轮的窗口化视图会立刻被补满。这里只认两种真正的
  /// 向上滚动信号：
  ///   · `ScrollUpdateNotification` 的负 `scrollDelta`（手指上划）；
  ///   · 已经在顶部还继续上拖产生的负 `overscroll`（`pixels == 0` 的拖拽）。
  /// 布局纠偏产生的 `delta == 0`、向下滚动 / 向下 overscroll 一律不触发。
  bool _onEarlierTurnsScroll(ScrollNotification notification) {
    if (_hiddenTurnCount <= 0 || notification.metrics.axis != Axis.vertical) {
      return false;
    }
    if (notification.metrics.pixels > _earlierTurnsLoadSlop) {
      return false;
    }
    final bool upward;
    if (notification is ScrollUpdateNotification) {
      upward = (notification.scrollDelta ?? 0) < 0;
    } else if (notification is OverscrollNotification) {
      upward = notification.overscroll < 0;
    } else {
      return false;
    }
    if (upward) {
      _maybeAutoLoadEarlier();
    }
    return false;
  }

  bool _isAwayFromBottom() {
    if (!_scroll.hasClients) {
      return false;
    }
    final position = _scroll.position;
    if (!position.hasContentDimensions) {
      return false;
    }
    return position.maxScrollExtent - position.pixels >
        _scrollToBottomRevealDistance;
  }

  /// 「回到底部」：平滑滚到最新一条，并恢复自动跟随。
  void _scrollToBottom() {
    _autoScroll = true;
    if (!_scroll.hasClients) {
      return;
    }
    _scroll.animateTo(
      _scroll.position.maxScrollExtent,
      duration: const Duration(milliseconds: 220),
      curve: Curves.easeOutCubic,
    );
  }

  /// 用户主动滚动：离开底部即停跟随，回到 24px 内再恢复。
  bool _onUserScroll(UserScrollNotification notification) {
    if (notification.metrics.axis != Axis.vertical) {
      return false;
    }
    // CMD-124E：补历史的触发搬到 [_onEarlierTurnsScroll]（只认向上的滚动增量）。
    // 这里只负责「用户动了滚动条就停跟随」。
    _autoScroll = autoScrollAfterUserScroll(
      maxScrollExtent: notification.metrics.maxScrollExtent,
      pixels: notification.metrics.pixels,
      idle: notification.direction == ScrollDirection.idle,
      current: _autoScroll,
    );
    return false;
  }

  void _scrollToEnd({bool force = false}) {
    // 强制跳转（刚发消息 / 刚恢复 / 审批没送达）时先把当前滚动位置贴到**此刻**
    // 的底部：新增的那一条下一帧就会落在视口内，而不是等动画跑完才被懒列表建出来。
    // 对测试也友好：只 `pump()` 一帧的可视断言同样能看到最新旁注。
    if (force && _scroll.hasClients) {
      final position = _scroll.position;
      if (position.hasContentDimensions) {
        position.jumpTo(position.maxScrollExtent);
      }
    }
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) {
        return;
      }
      // 有展开的压缩卡片 ⇒ 用户正在那张卡片里读。流式增量每帧都会走到这里，
      // 这时候跟着滚会把五段摘要一路顶出视口，展开就等于没展开。
      // `force: true`（用户刚发消息 / 刚恢复会话）仍然照滚 —— 那是明确的跳转意图。
      if (!force && _expandedCompactionSeqs.isNotEmpty) {
        return;
      }
      // CMD-064：用户往上翻过 ⇒ 流式增量一律不跟随（见 `_onUserScroll`）。
      if (!force && !_autoScroll) {
        return;
      }
      final position = _scroll.position;
      if (!force && position.maxScrollExtent - position.pixels > 160) {
        _autoScroll = false; // 用户正在往回翻，别抢滚动条
        return;
      }
      if (position.maxScrollExtent - position.pixels <= kAutoScrollBottomSlop) {
        _autoScroll = true;
      }
      _scroll.animateTo(
        position.maxScrollExtent,
        duration: const Duration(milliseconds: 160),
        curve: Curves.easeOut,
      );
    });
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    // CMD-101：按住键产生的重复事件一律放行（Esc / 方向键只需要在首次按下时处理）。
    if (event is KeyRepeatEvent) {
      return KeyEventResult.ignored;
    }
    if (event is KeyDownEvent &&
        event.logicalKey == LogicalKeyboardKey.escape) {
      if (_armedRewind != null) {
        setState(() => _armedRewind = null);
        return KeyEventResult.handled;
      }
      if (_moreOpen) {
        _closeMore();
        return KeyEventResult.handled;
      }
      if (_pendingConfirm != null) {
        setState(() => _pendingConfirm = null);
        return KeyEventResult.handled;
      }
      if (_historyOpen) {
        setState(() => _historyOpen = false);
        return KeyEventResult.handled;
      }
      // 关面板会把带焦点的输入框一起卸载：放到当前按键派发之后再做，
      // 否则 focus_manager 会在迭代中看到列表被改（日志里的 `Concurrent modification`）。
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) {
          widget.onClose();
        }
      });
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    return Focus(
      focusNode: _panelFocus,
      onKeyEvent: _onKey,
      child: Container(
        decoration: BoxDecoration(
          color: LunacColors.surface,
          border: Border.all(color: LunacColors.border),
          // CMD-101：独立插件窗的外缘 10px 圆角（与 Win11 DWM 圆角同形）；
          // 内嵌在主窗里时顶边与上层贴合，保持直角。预览 / 对话之间的竖向
          // 粘合线（`chat-preview-splitter`）始终是直角，不跟着圆。
          borderRadius: BorderRadius.vertical(
            top: Radius.circular(widget.windowControls == null ? 0.0 : 10.0),
            bottom: const Radius.circular(10),
          ),
        ),
        foregroundDecoration: BoxDecoration(
          border: Border(top: BorderSide(color: LunacColors.divider)),
        ),
        clipBehavior: Clip.antiAlias,
        child: Stack(
          children: [
            // AI 对话背景：自定义背景图铺在面板内部（严格跟随本面板的圆角 / 裁剪），
            // 标题栏 / 输入栏 / 正文都浮在它上面。
            Positioned.fill(child: _buildPanelBackdrop()),
            _buildPreviewRow(),
            // CMD-059：「更多设置」浮层没了，改挂整面 AI 设置面板（分类抽屉 +
            // 模型 / 权限 / 工作区 / 工具 / 技能 / 人格 / 用量与成本）。
            // CMD-063：从「铺满面板的整页」改成居中浮起的模态卡片（75% × 75%）+
            // 一层可点关闭的压暗遮罩 —— 整页铺满时它跟主对话长得一样，用户分不清
            // 自己还在不在对话里。
            if (_moreOpen) Positioned.fill(child: _buildAiSettingsOverlay()),
          ],
        ),
      ),
    );
  }

  /// Route A：左侧内嵌预览区 + 主对话（预览关闭时只有主对话）。
  ///
  /// CMD-102：左侧只有一栏，宽度在「会话栏 12.5%」与「预览工作区 75%」之间用
  /// 200ms `Curves.easeOutCubic` 平滑过渡；整个动画只在 Flutter 内部布局，
  /// 不调用任何 OS 窗口扩缩 API。预览区宽度仍可拖（5px 分隔条），
  /// 且始终给聊天侧留出可用宽度 —— 极窄窗口优先保住主对话，预览最多占 75%。
  Widget _buildPreviewRow() {
    return LayoutBuilder(
      builder: (context, constraints) {
        final maxWidth = constraints.maxWidth;
        final showRail = _sidebarOpen && maxWidth >= 760;
        // 12.5%（2000 宽 ≈ 250px）；窄窗保底 200px，避免图标按钮挤成一条缝。
        final railWidth = (maxWidth * 0.125).clamp(200.0, 280.0).toDouble();
        final upper = math.max(
          220.0,
          // 预览最多 75%，同时给聊天侧留出至少 320px —— 输入卡的工具条在更窄的
          // 主对话里会挤到溢出（1100 宽窗口下 75% 只剩 270px）。
          math.min(maxWidth * 0.75, maxWidth - 320),
        );
        final previewWidth = _previewWidth.clamp(220.0, upper).toDouble();
        // 预览收起且没有左栏时**不再**早退成「裸主对话」：那条捷径会让正文子树的
        // 祖先链深度在开 / 合之间变化（Row > Expanded 有无一层的差别），Flutter 只能
        // 把 ListView 整棵重挂，新的 `ScrollPosition` 从 0 开始 —— 用户看到的就是
        // 「每次打开预览工作区，对话被强制滚到最上方」。始终走同一条 Row 结构后，
        // `Expanded` 里的主对话会被 `updateChildren` 的从尾对齐规则原地复用。
        final targetWidth = _previewOpen
            ? previewWidth
            : (showRail ? railWidth : 0.0);
        final leftWidth = _previewOpen ? previewWidth : railWidth;
        final Widget? left;
        if (_previewOpen) {
          left = RepaintBoundary(
            child: SandboxPanel(
              key: const ValueKey('chat-embedded-preview'),
              embedded: true,
              controller: _sandboxController,
              onClose: _closeEmbeddedPreview,
              aiBusy: _model.busy,
              sideChatBuilder: _buildEmbeddedSideChat,
              applyWorkspace: _applyPreviewWorkspace,
              // CMD-098：预览展开时独立会话栏（0px）让位，会话改由工作区
              // 左树的三级结构承载。
              sessions: _historyMeta,
              activeSessionId: _model.sessionId,
              runningSessionIds: _runningSessionIds,
              sessionActivities: _sessionActivities,
              onSelectSession: _selectSessionById,
              onNewSession: _newSession,
              onResumeSession: _resumeSession,
              onDeleteSession: _deleteSessionById,
            ),
          );
        } else if (showRail) {
          left = RepaintBoundary(
            child: _buildSessionSidebar(width: railWidth),
          );
        } else {
          left = null;
        }
        // CMD-105：主对话列与分隔条在进入动画前只建一次。`TweenAnimationBuilder`
        // 每帧只改左侧 `SizedBox.width`，同一个 widget 实例命中 Flutter 的
        // 「identical child ⇒ 跳过重建」快径，200ms 过渡里对话树 / 文件树都不重建。
        final Widget mainPane = RepaintBoundary(
          child: _buildMainWithSide(),
        );
        final Widget? splitter =
            _previewOpen ? _buildPreviewSplitter() : null;
        return TweenAnimationBuilder<double>(
          tween: Tween<double>(end: targetWidth),
          duration: _splitAnimationDuration,
          curve: ChatPanel.previewSplitAnimationCurve,
          builder: (context, animatedWidth, _) {
            return Row(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                SizedBox(
                  width: animatedWidth,
                  child: left == null
                      ? null
                      : ClipRect(
                          // 固定约束：动画帧里子树的 constraints 不变，SandboxPanel
                          // 的整棵文件树不会逐帧 re-layout，只被外层 ClipRect 揭开。
                          child: OverflowBox(
                            alignment: Alignment.centerLeft,
                            minWidth: leftWidth,
                            maxWidth: leftWidth,
                            child: left,
                          ),
                        ),
                ),
                ?splitter,
                Expanded(child: mainPane),
              ],
            );
          },
        );
      },
    );
  }

  /// 预览区与主对话之间的 5px 分隔条（左右拖改预览宽度）。
  Widget _buildPreviewSplitter() {
    return MouseRegion(
      cursor: SystemMouseCursors.resizeLeftRight,
      child: GestureDetector(
        key: const ValueKey('chat-preview-splitter'),
        behavior: HitTestBehavior.opaque,
        onHorizontalDragUpdate: (details) {
          if (!mounted) {
            return;
          }
          setState(() {
            _previewWidth = (_previewWidth + details.delta.dx).clamp(
              220.0,
              1600.0,
            );
          });
        },
        onHorizontalDragEnd: (_) => _savePreviewWidth(),
        child: Container(
          width: 5,
          alignment: Alignment.center,
          child: Container(width: 1, color: LunacColors.border),
        ),
      ),
    );
  }

  /// 主对话列（CMD-073：侧对话已内嵌到左侧预览标签，不再与主对话分栏）。
  Widget _buildMainWithSide() {
    return LayoutBuilder(
      builder: (context, constraints) {
        // CMD-105：宽屏（> 1040）且没有展开预览时，正文 / 输入卡 / 用量条收进
        // 1400px 的阅读宽度并居中；窄屏或预览展开时保持 100% 宽。
        final centered = !_previewOpen && constraints.maxWidth > 1040;
        // 矮窗口（主搜索窗上限 640 / 审批 dock 很高）退回紧凑输入卡：6 行的
        // 大输入卡会把对话区挤到没有高度，这里以「还留得下正文」为先。
        final tightHeight = constraints.maxHeight < 760;
        // CMD-109：宽窗口径用**整个面板**的宽高判断（欢迎块自己的
        // `LayoutBuilder` 拿到的只是扣掉标题栏 / 输入卡的正文区，不足以代表窗口）。
        final opticalWelcome = !_previewOpen &&
            constraints.maxWidth >= 640 &&
            constraints.maxHeight >= 760;
        // CMD-131：**祖先链深度必须恒定**。以前 `centered` 为 false 时这里直接返回
        // `child`，为 true 时包成 `Align > SizedBox`；预览区一开一合就切换 `centered`，
        // 正文的祖先链因此多 / 少两层，Flutter 只能把 ListView 整棵重挂 —— 新的
        // `ScrollPosition` 从 0 起算，表现就是「打开预览工作区，对话被强制滚到最上方」。
        // 现在两种情形走同一个形状，只改宽度，子树被原地复用、偏移量不丢。
        Widget reading(Widget child, {bool fill = false}) {
          return Align(
            alignment: Alignment.topCenter,
            child: SizedBox(
              width: centered
                  ? math.min(ChatPanel.kReadingMaxWidth, constraints.maxWidth)
                  : constraints.maxWidth,
              height: fill ? double.infinity : null,
              child: child,
            ),
          );
        }

        return RepaintBoundary(
          child: Column(
            children: [
              _buildHeader(),
              // 用户 2026-11-20 口径：产出文件常驻对话顶端（不再在末尾）。
              // CMD-124D2：耗时 / 失败搬回回合末尾的指标条 —— 顶部那条只剩产出，
              // 不再在回答上方悬一条与正文无关的 `耗时 … · N 次失败`。
              if (_startError == null &&
                  !_historyOpen &&
                  _model.entries.isNotEmpty)
                _buildOutputStrip(),
              Expanded(
                child: reading(
                  // CMD-105：滚离底部时浮出「回到底部」按钮，贴在输入卡正上方。
                  Stack(
                    fit: StackFit.expand,
                    children: [
                      _buildBody(opticalWelcome: opticalWelcome),
                      if (_showScrollToBottom &&
                          !_historyOpen &&
                          _model.entries.isNotEmpty)
                        Positioned(
                          // CMD-120A1：水平居中 —— 与居中的 1400px 输入卡同轴，
                          // 不再贴在右侧去盖住工具卡的展开箭头。
                          left: 0,
                          right: 0,
                          bottom: 12,
                          child: Center(child: _buildScrollToBottomButton()),
                        ),
                      // CMD-124：提醒浮出件贴顶栏下沿浮着，**不参与布局** —— 用
                      // `Positioned` 而不是往 Column 里塞，弹 toast 时正文一行不挪。
                      if (_advisory.activeToast != null && !_advisoryOpen)
                        Positioned(
                          top: 6,
                          left: 16,
                          right: 16,
                          child: Align(
                            alignment: Alignment.topCenter,
                            child: AdvisoryToastBanner(controller: _advisory),
                          ),
                        ),
                      if (_advisoryOpen)
                        Positioned(
                          top: 6,
                          left: 16,
                          right: 16,
                          child: AdvisoryQuestionnaireOverlay(
                            controller: _advisory,
                            initialSeverity: _advisoryInitialSeverity,
                            onClose: () => setState(() => _advisoryOpen = false),
                          ),
                        ),
                    ],
                  ),
                  fill: true,
                ),
              ),
              // 待发送队列卡片（CMD-043）：紧贴输入栏上方，只在有排队消息时出现。
              if (_startError == null &&
                  !_historyOpen &&
                  _model.queuedMessages.isNotEmpty)
                reading(
                  _QueuedMessagesCard(
                    items: _model.queuedMessages,
                    busy: _model.busy,
                    paused: !_model.busy,
                    onSteer: _steerQueued,
                    onEditBack: _editQueuedBack,
                    onCancel: _cancelQueued,
                    onClear: _clearQueued,
                    onSendNext: _sendNextQueued,
                  ),
                ),
              if (_startError == null && !_historyOpen)
                reading(_buildInputBar(tightHeight: tightHeight)),
            ],
          ),
        );
      },
    );
  }

  /// CMD-105：输入卡上方的圆形「回到底部」按钮。
  Widget _buildScrollToBottomButton() {
    return Tooltip(
      message: '回到底部',
      child: Material(
        key: const ValueKey('chat-scroll-to-bottom'),
        color: LunacColors.surfaceRaised,
        elevation: 6,
        shadowColor: Colors.black54,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(18),
          side: BorderSide(
            color: LunacColors.accent.withValues(alpha: 0.35),
          ),
        ),
        child: InkWell(
          customBorder: const CircleBorder(),
          onTap: _scrollToBottom,
          child: SizedBox(
            width: 36,
            height: 36,
            child: Icon(
              Icons.arrow_downward,
              size: 16,
              color: LunacColors.textDim,
            ),
          ),
        ),
      ),
    );
  }

  /// 标题栏的侧对话入口：图标 + 「忙着但已收起」时的一颗小点。
  ///
  /// 那颗点只说明「侧对话还在回答」，不带任何统计数字（`forbidden.md` §60）——
  /// 收起状态下用户唯一需要知道的就是「它有没有在跑」。
  Widget _buildSideToggle() {
    // 忙态点由 controller 驱动：本面板不重建时那颗点也得自己亮 / 灭。
    // 图标必须在 builder 里建 —— 传成 `child` 的话 widget 实例不变，Flutter 会跳过重建。
    return ListenableBuilder(
      listenable: _sideController,
      builder: (context, _) {
        final accent = _sideOpen ? LunacColors.accent : LunacColors.textDim;
        final showDot = _sideController.busy && !_sideOpen;
        return Stack(
          clipBehavior: Clip.none,
          children: [
            // CMD-105：和第 4 颗「预览」一样走悬停展开（静默只露图标，
            // 悬停从左中点描边并展开「侧对话」标签）。
            HoverRevealActionButton(
              key: const ValueKey('chat-side-toggle'),
              icon: Icons.splitscreen_outlined,
              label: '侧对话',
              tooltip: _sideOpen ? '收起侧对话（只读）' : '侧对话：顺手问一句（只读）',
              active: _sideOpen,
              iconColor: accent,
              labelColor: _sideOpen ? LunacColors.accent : null,
              onPressed: _toggleSideChat,
            ),
            if (showDot)
              Positioned(
                right: 4,
                top: 2,
                child: Container(
                  key: const ValueKey('chat-side-busy-dot'),
                  width: 6,
                  height: 6,
                  decoration: BoxDecoration(
                    color: LunacColors.accent,
                    shape: BoxShape.circle,
                  ),
                ),
              ),
          ],
        );
      },
    );
  }

  /// 输入卡左上角的人格切换器：`[badge] 当前 AI 人格 ▾`（CMD-101 从顶栏搬入）。
  ///
  /// 只列 `ai` / `both` 作用域的预设；`管理人格…` 直接把 AI 设置定位到「人格」栏。
  Widget _buildPersonaSwitcher() {
    final active = _personaStore.activeAi;
    final name = active == null ? '' : active.name.trim();
    final label = name.isEmpty ? '默认人格' : name;
    return Builder(
      builder: (buttonContext) => Tooltip(
        message: '切换 AI 人格',
        child: InkWell(
          key: const ValueKey('chat-header-persona-switcher'),
          borderRadius: BorderRadius.circular(6),
          onTap: () => _openPersonaMenu(buttonContext),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 4),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(
                  Icons.badge_outlined,
                  size: 15,
                  color: LunacColors.textDim,
                ),
                const SizedBox(width: 4),
                Flexible(
                  child: Text(
                    label,
                    key: const ValueKey('chat-header-persona-name'),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.text,
                      fontSize: 11.5,
                      fontWeight: FontWeight.w500,
                    ),
                  ),
                ),
                Icon(
                  Icons.arrow_drop_down,
                  size: 16,
                  color: LunacColors.textMuted,
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Future<void> _openPersonaMenu(BuildContext buttonContext) async {
    final presets = _personaStore.forScope('ai');
    final activeId = _personaStore.activeAiId;
    final box = buttonContext.findRenderObject() as RenderBox?;
    final overlay =
        Overlay.of(context).context.findRenderObject() as RenderBox?;
    final position = box != null && overlay != null
        ? RelativeRect.fromRect(
            Rect.fromPoints(
              box.localToGlobal(Offset.zero, ancestor: overlay),
              box.localToGlobal(
                box.size.bottomRight(Offset.zero),
                ancestor: overlay,
              ),
            ),
            Offset.zero & overlay.size,
          )
        : const RelativeRect.fromLTRB(16, 48, 16, 16);
    final selected = await showMenu<String>(
      context: context,
      color: LunacColors.surface,
      position: position,
      items: [
        for (final preset in presets)
          PopupMenuItem<String>(
            key: ValueKey('chat-header-persona-item-${preset.id}'),
            value: 'persona:${preset.id}',
            height: 34,
            child: Row(
              children: [
                SizedBox(
                  width: 18,
                  child: preset.id == activeId
                      ? Icon(
                          Icons.check,
                          size: 14,
                          color: LunacColors.accent,
                        )
                      : null,
                ),
                const SizedBox(width: 4),
                Flexible(
                  child: Text(
                    preset.name.trim().isEmpty ? preset.id : preset.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(color: LunacColors.text, fontSize: 12),
                  ),
                ),
                const SizedBox(width: 8),
                if (_personaEffortLabelOf(preset.thinkingEffort).isNotEmpty) ...[
                  Text(
                    '思考 ${_personaEffortLabelOf(preset.thinkingEffort)}',
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10,
                    ),
                  ),
                  const SizedBox(width: 6),
                ],
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 5,
                    vertical: 1,
                  ),
                  decoration: BoxDecoration(
                    color: LunacColors.accent.withValues(alpha: 0.14),
                    borderRadius: BorderRadius.circular(999),
                  ),
                  child: Text(
                    preset.scope == 'both' ? '通用' : 'AI',
                    style: TextStyle(
                      color: LunacColors.accent,
                      fontSize: 9,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
              ],
            ),
          ),
        if (presets.isEmpty)
          PopupMenuItem<String>(
            enabled: false,
            height: 32,
            child: Text(
              '暂无人格预设',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11.5),
            ),
          ),
        const PopupMenuDivider(),
        PopupMenuItem<String>(
          key: const ValueKey('chat-header-persona-manage'),
          value: 'manage',
          height: 34,
          child: Row(
            children: [
              Icon(
                Icons.settings_outlined,
                size: 14,
                color: LunacColors.textDim,
              ),
              const SizedBox(width: 6),
              Text(
                '管理人格…',
                style: TextStyle(color: LunacColors.text, fontSize: 12),
              ),
            ],
          ),
        ),
      ],
    );
    if (selected == null || !mounted) {
      return;
    }
    if (selected == 'manage') {
      _openAiSettings(tab: 'persona');
      return;
    }
    final id = selected.substring('persona:'.length);
    for (final preset in _personaStore.personas) {
      if (preset.id == id) {
        _activatePersonaPreset(preset);
        return;
      }
    }
  }

  /// 切换 AI 人格：空对话直接重启生效；已有回合只提示「新对话生效」，
  /// 绝不静默作废当前回合的 prompt cache。
  void _activatePersonaPreset(PersonaPreset preset) {
    final name = preset.name.trim().isEmpty ? preset.id : preset.name.trim();
    if (_personaStore.activeAiId == preset.id) {
      return;
    }
    final error = widget.debugPersonas == null
        ? activatePersona(scope: 'ai', id: preset.id)
        : null;
    if (error != null) {
      _showTransient('切换人格失败：$error');
      return;
    }
    final store = widget.debugPersonas == null
        ? readPersonas()
        : PersonaStore(
            activeAiId: preset.id,
            activePetId: _personaStore.activePetId,
            personas: _personaStore.personas,
          );
    final empty = _model.messages.isEmpty;
    setState(() => _personaStore = store);
    if (empty) {
      if (widget.autoStart) {
        _restartAgent();
      }
      _showTransient('已切换人格为「$name」');
      return;
    }
    _showTransient('已切换人格为「$name」，新对话生效');
  }

  void _reloadPersonas() {
    _personaStore = widget.debugPersonas ?? readPersonas();
  }

  /// 人格预设的默认思考力度（空 = 跟随模型，不额外显示）。
  String _personaEffortLabelOf(String effort) => switch (effort.trim()) {
    'off' => '关闭',
    'low' => '低',
    'medium' => '中',
    'high' => '高',
    _ => '',
  };

  Widget _buildHeader() {
    // CMD-101：统一 40px 顶栏 + 整宽细分隔线，和左侧会话栏头对齐。
    return Container(
      key: const ValueKey('chat-header'),
      height: 40,
      padding: const EdgeInsets.only(left: 6, right: 6),
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: LunacColors.divider)),
      ),
      child: LayoutBuilder(
        builder: (context, constraints) {
          return Row(
            children: [
              // 独立窗里「返回」= 关窗口，窗口栏的关闭键已经承担；内嵌时才画返回。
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
              // CMD-124：左上角「AI 助手」胶囊 —— 空态只是一行字，有提醒才长成
              // 胶囊 + 徽标（悬停浮出按严重程度分类的跨表）。
              AiHeaderAdvisoryButton(
                controller: _advisory,
                onOpenPanel: () => setState(() {
                  _advisoryInitialSeverity = null;
                  _advisoryOpen = !_advisoryOpen;
                }),
                onOpenSeverity: (severity) => setState(() {
                  _advisoryInitialSeverity = severity;
                  _advisoryOpen = true;
                }),
              ),
              const SizedBox(width: 4),
              // CMD-101：标题用 Expanded 吃掉全部剩余宽度（不再是 Flexible + Spacer）。
              // 旧写法中 Flexible 与 Spacer 各分一半剩余空间，Spacer 只填自己那一半，
              // 右侧 6 颗按钮便被推到了「中间偏右」——按钮看起来居中的根因就在这里。
              // CMD-124D2：`widget.title` 不再画 —— 左上角的 AI 助手胶囊已经写着
              // 「AI 助手」，再跟一颗同名标题就是同一行字重复两遍。标题仍由调用方
              // 传入（窗口标题 / 无障碍文案继续用它），只是不在这里成字。
              // 占位换成 Spacer：宽窗时右侧按钮依旧贴右，窄窗（内嵌预览 233px）
              // 行为完全不变，不再需要 compactTitle 分支。
              const Spacer(),
              // CMD-098：预览收起时，会话栏被手动收起 / 窄窗自动收起后，
              // 标题栏这颗开关把它再打开（预览展开时由工作区会话树接管）。
              if (!_previewOpen && !_historyOpen)
                IconButton(
                  key: const ValueKey('chat-session-rail-toggle'),
                  tooltip: _sidebarOpen ? '收起会话栏' : '展开会话栏',
                  icon: const Icon(Icons.view_sidebar_outlined, size: 17),
                  color: _sidebarOpen ? LunacColors.accent : LunacColors.textDim,
                  visualDensity: VisualDensity.compact,
                  onPressed: () => setState(() => _sidebarOpen = !_sidebarOpen),
                ),
              // CMD-105：预览入口也换成悬停展开按钮（静默 28px 图标，悬停
              // 从左中点描边并让出「预览」二字）；展开态保持强调色高亮。
              HoverRevealActionButton(
                key: const ValueKey('chat-preview-toggle'),
                icon: Icons.terminal,
                label: '预览',
                tooltip: _previewOpen ? '收起工作区预览' : '受控工作区（AI 的工作目录）',
                active: _previewOpen,
                iconColor:
                    _previewOpen ? LunacColors.accent : LunacColors.textDim,
                labelColor: _previewOpen ? LunacColors.accent : null,
                onPressed: _openSandbox,
              ),
              // 输入栏在 agent 起不来时整条隐藏（v2 的失败态），这时历史入口退到
              // 标题栏 —— 否则用户没有路打开「对话记录」。正常态下它和 v1 一样在
              // 输入栏里。
              if (_startError != null && !_historyOpen)
                IconButton(
                  tooltip: '聊天历史',
                  icon: const Icon(Icons.history, size: 17),
                  color: LunacColors.textDim,
                  visualDensity: VisualDensity.compact,
                  onPressed: _toggleHistory,
                ),
              // 侧对话入口（CMD-046）：标题栏常驻，和 `/btw` 同一条命令。
              // 这里是**开关**（CMD-046R ③）：再点一次收起，不往主对话刷旁注。
              if (!_historyOpen) _buildSideToggle(),
              if (widget.windowControls != null) ...[
                const SizedBox(width: 4),
                widget.windowControls!,
              ],
            ],
          );
        },
      ),
    );
  }

  Widget _buildBody({bool opticalWelcome = false}) {
    if (_historyOpen) {
      return _buildHistory();
    }
    final error = _startError;
    if (error != null) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(Icons.cloud_off, size: 28, color: LunacColors.textMuted),
              const SizedBox(height: 10),
              Text(
                error,
                textAlign: TextAlign.center,
                style: TextStyle(
                  color: LunacColors.textDim,
                  fontSize: 13,
                  height: 1.5,
                ),
              ),
              const SizedBox(height: 6),
              Text(
                '需要 agent.exe；点下方的「AI 设置」填 Base URL / API Key 后即可对话。',
                textAlign: TextAlign.center,
                style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
              ),
              const SizedBox(height: 12),
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  LunacButton(
                    label: '重试',
                    tone: LunacButtonTone.primary,
                    onPressed: _start,
                  ),
                  // AI 没配置是最常见的启动失败：给一个直达「模型」栏的入口，
                  // 而不是让用户自己去找设置在哪。
                  const SizedBox(width: 8),
                  LunacButton(
                    key: const ValueKey('chat-start-ai-settings'),
                    label: 'AI 设置',
                    compact: true,
                    tone: LunacButtonTone.secondary,
                    onPressed: () => setState(() => _moreOpen = true),
                  ),
                ],
              ),
            ],
          ),
        ),
      );
    }
    // v1 的会话日志第一行永远是一条系统提示（`chat.new_conversation_msg`：
    // 「新对话 · {mode}」，`.chat-msg-system` 居中 / 0.72rem / text-dim / 0.6 透明）。
    if (_model.entries.isEmpty) {
      _hiddenTurnCount = 0;
      return _buildWelcomeState(opticalOffset: opticalWelcome);
    }
    // v1 的工具结果并进对应的工具卡（`<details class="tool-card">` 里的 `tool-out`），
    // 不单独占一行；配对键就是 `tool_use_id`。
    final results = <String, ChatEntry>{};
    final toolIds = <String>{};
    final toolById = <String, ChatEntry>{};
    for (final entry in _model.entries) {
      switch (entry.kind) {
        case ChatEntryKind.toolUse:
          if (entry.toolUseId != null) {
            toolIds.add(entry.toolUseId!);
            toolById[entry.toolUseId!] = entry;
          }
        case ChatEntryKind.toolResult:
          if (entry.toolUseId != null) {
            results[entry.toolUseId!] = entry;
          }
        default:
          break;
      }
    }
    // 2026-11-21（用户口径）：对话流固定成
    //   小待办任务 → 命令 → 小总结输出 → 小待办任务 → … → 大总结输出 → 产出物
    //
    // 分节优先用 `TaskPhase`（默认工具）显式给出的边界；老会话 / 模型没调用时退回
    // TodoWrite 的阶段边界；再没有就一轮一个任务条。任务条标题在开节时冻结，
    // 后来的 TodoWrite 改名不会再改上一次任务的名字。
    final last = _model.entries.last;
    final lastText = _lastAssistantText();

    final blocks = <Widget>[];
    // CMD-070B：与 `blocks` 平行的元数据（回合号 / 类型 / 步骤数）。
    //   user    = 提问气泡（新回合开始）
    //   final   = 回合的最终输出（有大总结 ⇔ 回合已完成）
    //   process = 执行过程（任务抽屉：思考 / 命令 / 子任务）
    //   artifact= 内联文件卡（产出物，不折进「执行过程」）
    //   other   = 通知 / 压缩卡 / 审批
    final blockTurns = <int>[];
    final blockKinds = <String>[];
    final blockSteps = <int>[];
    var processTurn = 0;
    void addBlock(Widget widget, String kind, {int steps = 0}) {
      blocks.add(widget);
      blockTurns.add(processTurn);
      blockKinds.add(kind);
      blockSteps.add(steps);
    }

    final group = <ChatEntry>[];
    final approvals = <ChatEntry>[];
    final sectionBody = <Object>[];
    final sectionTools = <ChatEntry>[];
    var sectionSlot = -1;
    var sectionSerial = 0;
    var sectionKey = 0;
    var sectionTitle = '';
    var sectionThinking = 0;
    var sectionCompactions = 0;
    var sectionPending = 0;
    String? sectionSummary;
    // 这条小总结是 `TaskPhase(done)` 显式给的（= 作者写的结论，不是模型顺口一句）。
    var sectionSummaryExplicit = false;
    var sectionLive = false;
    // 当前分节是不是显式任务条（TaskPhase / TodoWrite 阶段）。false = 用户提问兜底，
    // 遇到第一个真正的待办时应「改名合并」而不是再开一条（避免多出空任务条）。
    var sectionExplicit = false;
    // 大总结已经渲染（它之后的迟到 TaskPhase 不再制造任务条）。
    var finalEmitted = false;

    var turnIndex = -1;
    var taskTitle = '';
    var currentPhaseId = 0;
    var turnHadSection = false;

    // CMD-130B：整个回合只渲染**一张**「本回合改了哪些文件」抽屉。
    //
    // 旧实现在每个工具回执处就地铺一张内联卡：同一个文件被改两次就是两张卡
    // （`harness.rs` 在流里出现两遍），`ValueKey('inline-change-$path')` 也跟着撞。
    // 现在先把它们攒起来，回合收口时按规范路径合并成一张。
    var turnFiles = <TurnChangedFile>[];

    /// 把本回合攒下的改动文件收成一张抽屉（放在回合最后的执行过程块之后）。
    void flushTurnFiles() {
      if (turnFiles.isEmpty) {
        return;
      }
      final merged = mergeTurnChangedFiles(turnFiles, workspace: _agentWorkspace);
      turnFiles = <TurnChangedFile>[];
      if (merged.isEmpty) {
        return;
      }
      addBlock(
        TurnChangedFilesDrawer(
          key: ValueKey('turn-changed-files-$processTurn'),
          turnIndex: processTurn,
          files: merged,
          onOpenPath: _openChangePreview,
        ),
        'artifact',
      );
    }

    void absorbGroup() {
      if (group.isEmpty) {
        return;
      }
      final uses = List<ChatEntry>.of(group);
      group.clear();
      sectionTools.addAll(uses);
      sectionBody.add(
        _ToolGroup(
          key: ValueKey(
            'tool-group-${uses.first.toolUseId ?? sectionBody.length}',
          ),
          tools: uses,
          results: results,
          busy: sectionLive && _model.busy,
          onOpenUrl: _openUrlPreview,
          onOpenPath: _openFilePreview,
          // §待办 3-28.17：折叠时机取自对话设置（默认「回复结束」= 改造前行为）；
          // `userTurns` 是「下一条用户消息到达」这个时机的判据（用户条目数）。
          foldTiming: _settings.foldTiming,
          userTurns: _model.entries
              .where((e) => e.kind == ChatEntryKind.user)
              .length,
        ),
      );
    }

    // 多条命令同时等审批时只画**一张**大卡（用户 2026-11-14 要求）：
    // 每条一行「工具名 + 省略的命令」+ 勾 / ×，顶部再给「全部允许 / 全部取消 / 拒绝并暂停」。
    void absorbApprovals() {
      if (approvals.isEmpty) {
        return;
      }
      final items = List<ChatEntry>.of(approvals);
      approvals.clear();
      final pending = items.where((item) => !item.handled).toList();
      if (pending.isEmpty) {
        return; // 全部处理完 ⇒ 整块消失
      }
      sectionPending += pending.length;
      if (pending.length == 1) {
        sectionBody.add(
          _buildEntry(pending.first, results: results, streaming: false),
        );
        return;
      }
      sectionBody.add(
        _ApprovalGroup(
          key: ValueKey(
            'approval-group-${pending.first.requestId ?? sectionBody.length}',
          ),
          entries: pending,
          onAllow: (entry) => _respond(entry, true),
          onDeny: (entry) => _respond(entry, false),
          onAllowAll: () => _respondAll(pending, true),
          onDenyAll: () => _respondAll(pending, false),
        ),
      );
    }

    List<Widget> sectionChildren() {
      final children = <Widget>[];
      for (final item in sectionBody) {
        if (item is Widget) {
          children.add(item);
        } else if (item is ChatEntry) {
          children.add(
            _buildEntry(
              item,
              results: results,
              streaming: _model.busy && identical(item, last),
            ),
          );
        }
      }
      final pending = approvals.where((item) => !item.handled).toList();
      if (pending.length == 1) {
        children.add(
          _buildEntry(pending.first, results: results, streaming: false),
        );
      } else if (pending.length > 1) {
        children.add(
          _ApprovalGroup(
            key: ValueKey(
              'approval-group-live-${pending.first.requestId ?? children.length}',
            ),
            entries: pending,
            onAllow: (entry) => _respond(entry, true),
            onDeny: (entry) => _respond(entry, false),
            onAllowAll: () => _respondAll(pending, true),
            onDenyAll: () => _respondAll(pending, false),
          ),
        );
      }
      return children;
    }

    /// 折叠态要显示的那一小段。**只读**：绝不从 `sectionBody` 里摘走任何一条。
    ///
    /// 优先级：显式小总结 > 本节最后一条非空助手正文。
    /// 「全对话最后一条」（`lastText` = 大总结）只在**回合结束后**才排除 ——
    /// 回合进行中它还是「模型刚说完的一句」，折叠的任务条下方必须看得到。
    String sectionCollapsedPreview() {
      final explicit = sectionSummary?.trim() ?? '';
      if (explicit.isNotEmpty) {
        return explicit;
      }
      for (var i = sectionBody.length - 1; i >= 0; i--) {
        final item = sectionBody[i];
        if (item is ChatEntry &&
            item.kind == ChatEntryKind.assistant &&
            item.text.trim().isNotEmpty) {
          if (!_model.busy && identical(item, lastText)) {
            continue;
          }
          return item.text.trim();
        }
      }
      return '';
    }

    void refreshSection() {
      if (sectionSlot < 0) {
        return;
      }
      final livePending =
          sectionPending + approvals.where((item) => !item.handled).length;
      blocks[sectionSlot] = _sectionBlock(
        results: results,
        sectionKey: sectionKey,
        title: sectionTitle,
        thinkingChars: sectionThinking,
        tools: sectionTools,
        pendingApprovals: livePending,
        // `busy` 跟着**本节是否还在跑**走（不是「本节是否活跃」）：flush 之后
        // `sectionSlot` 归 -1，这里就不会再被调用。
        busy: sectionLive && _model.busy,
        // 默认折叠（用户 2026-11-25 口径）：只有待审批会强制摊开，由 `_TaskDrawer._open`
        // 自己判（`pendingApprovals > 0`）。执行期不再强制摊开 —— 折叠态靠
        // `collapsedPreview` 展示最新一句，用户点过就按 `_manualOpen` 走。
        forceOpen: false,
        summary: sectionSummary,
        summaryExplicit: sectionSummaryExplicit,
        // 折叠态预览是**算出来的**，不是从 children 里搬出来的 —— 展开时每条小输出
        // 仍停在自己的时间位置上（`_TaskDrawer.children` 原序渲染）。
        collapsedPreview: sectionCollapsedPreview(),
        children: sectionChildren(),
      );
      blockSteps[sectionSlot] = math.max(
        1,
        sectionTools.length +
            (sectionThinking > 0 ? 1 : 0) +
            sectionCompactions,
      );
    }

    /// 收掉当前分节。
    ///
    /// [keepLive] 只给**末尾那条仍在跑的分节**用（`_buildBody` 每次重建都会 flush
    /// 一次尾部）：它必须保持 `sectionLive`，标题右侧的转圈才不会在下一帧消失。
    /// 历史 / 已完成的分节一律熄灯 —— 否则新一轮开始时，前面所有任务条都会跟着转。
    void flushSection({bool keepLive = false}) {
      if (!keepLive || !_model.busy) {
        sectionLive = false;
      }
      absorbGroup();
      absorbApprovals();
      if (sectionSlot < 0) {
        group.clear();
        approvals.clear();
        return;
      }
      refreshSection();
      sectionSlot = -1;
      sectionBody.clear();
      sectionTools.clear();
      sectionThinking = 0;
      sectionCompactions = 0;
      sectionPending = 0;
      sectionSummary = null;
      sectionSummaryExplicit = false;
      sectionExplicit = false;
    }

    void startSection(String title, {bool explicit = false}) {
      flushSection();
      sectionSlot = blocks.length;
      addBlock(const SizedBox.shrink(), 'process');
      sectionKey = sectionSerial++;
      sectionTitle = title.trim().isEmpty ? '过程记录' : title.trim();
      sectionBody.clear();
      sectionTools.clear();
      sectionThinking = 0;
      sectionCompactions = 0;
      sectionPending = 0;
      sectionSummary = null;
      sectionSummaryExplicit = false;
      sectionLive = true;
      sectionExplicit = explicit;
      turnHadSection = true;
    }

    /// 把「用户提问兜底」分节改名成第一个真正的待办，而不是再开一条空任务条。
    void retitleSection(String title) {
      final trimmed = title.trim();
      if (trimmed.isNotEmpty) {
        sectionTitle = trimmed;
      }
      sectionExplicit = true;
      refreshSection();
    }

    /// 新开一条任务条时用的标题（CMD-043）：
    /// 1) 当前 `TodoPhase` 的标题（显式待办阶段）；
    /// 2) 待办清单里下一个进行中 / 待办项（`TaskPhase(done)` 之后立刻接上 Todo #2）；
    /// 3) 回合还在跑 ⇒ 中性的「执行过程」，**绝不**临时把用户原话当标题；
    /// 4) 只有这一轮既没待办阶段、也不在跑时，才退回用户提问的概括。
    String pendingSectionTitle(ChatEntry? entry) {
      final phase =
          _model.phaseById(currentPhaseId) ??
          (entry == null ? null : _model.phaseForEntry(entry));
      return sectionTitleFor(
        phaseTitle: phase?.title ?? '',
        nextTodoTitle: _model.nextActiveTodoTitle(),
        busy: _model.busy,
        taskTitle: taskTitle,
      );
    }

    void ensureSection({ChatEntry? entry}) {
      if (sectionSlot >= 0) {
        return;
      }
      startSection(pendingSectionTitle(entry));
    }

    void flushGroup() {
      if (group.isEmpty) {
        return;
      }
      ensureSection();
      absorbGroup();
      refreshSection();
    }

    void flushApprovals() {
      if (approvals.isEmpty) {
        return;
      }
      ensureSection();
      absorbApprovals();
      refreshSection();
    }

    void handleProcess(ChatEntry entry) {
      // CMD-043：这里原先用 `toolTurns.contains(turnIndex)` 把「这一轮调过 TaskPhase」
      // 的回合整个跳过 —— 结果 `TaskPhase(done)` 关掉一条任务条之后，下一段工作
      // 只能空等到下一条 `TaskPhase(start)`，期间标题退回用户原话。现在无论这一轮
      // 有没有 TaskPhase，都按「阶段 -> 下一个待办 -> 中性标题」的顺序取名。
      currentPhaseId = _model.phaseForEntry(entry)?.id ?? 0;
      final title = pendingSectionTitle(entry);
      if (sectionSlot >= 0) {
        // 只在标题真的变了才改名：`retitleSection` 会把分节标成显式，
        // 每帧重刷同一个标题会让后到的 `TaskPhase(start)` 另起一条重复任务条。
        if (!sectionExplicit && title != sectionTitle) {
          retitleSection(title);
        }
      } else {
        // 上一条任务条已被 `TaskPhase(done)` 关掉：立刻用下一个待办开新的一条，
        // 而不是等 `ensureSection()` 把这段过程塞进「用户提问」兜底标题里。
        final phase = _model.phaseById(currentPhaseId);
        startSection(
          title,
          explicit: phase != null && phase.title.trim().isNotEmpty,
        );
      }
      ensureSection(entry: entry);
    }

    void emitTrimmedTurn() {
      if (turnIndex < 0 || turnHadSection) {
        return;
      }
      turnHadSection = true;
      addBlock(
        _sectionBlock(
          results: results,
          sectionKey: sectionSerial++,
          title: taskTitle.isEmpty ? '过程记录' : taskTitle,
          thinkingChars: 0,
          tools: const [],
          pendingApprovals: 0,
          busy: false,
          forceOpen: false,
          summary: null,
          children: [_drawerEmpty('这一轮的过程记录已压缩，没有可展开的条目')],
        ),
        'process',
        steps: 1,
      );
    }

    // CMD-070B：每个「1 问 + 1 答」回合的最后一条正文 = 这一轮的答案。
    // 以前只把**全对话最后一条**当大总结，历史回合的答案就被埋进折叠的任务抽屉里；
    // 按回合取最后一条，Q&A 窗口化才能只靠滚动就看完每一轮的答复。
    final answerIndexByTurn = <int, int>{};
    var scanTurn = 0;
    for (var i = 0; i < _model.entries.length; i++) {
      final item = _model.entries[i];
      if (item.kind == ChatEntryKind.assistant && item.text.trim().isNotEmpty) {
        answerIndexByTurn[scanTurn] = i;
      } else if (item.kind == ChatEntryKind.user) {
        scanTurn++;
      }
    }
    final lastTurnNumber = scanTurn;

    for (var entryIndex = 0; entryIndex < _model.entries.length; entryIndex++) {
      final entry = _model.entries[entryIndex];
      // 已被工具卡消费 ⇒ 不单独占行；但写类工具**成功**时在流里补一张文件卡
      // （顶层块，任务抽屉折叠着也看得到 —— 用户 2026-12-02 口径）。
      if (entry.kind == ChatEntryKind.toolResult &&
          entry.toolUseId != null &&
          toolIds.contains(entry.toolUseId)) {
        final tool = toolById[entry.toolUseId!];
        if (tool != null) {
          final paths = successfulWritePaths(tool, entry);
          // CMD-070B：命令类工具（Cmd / PowerShell / SandboxExec）收口时由
          // `change_review` 前后指纹差检出新文件 / 改动文件，同样补内联卡。
          final shellPaths =
              _cmdOutputChanges[entry.toolUseId!] ?? const <String>[];
          final changePaths = <String>[...paths, ...shellPaths];
          if (changePaths.isNotEmpty) {
            for (final path in changePaths) {
              final diff = _changeStats[path];
              // CMD-130B：先攒起来，回合收口时合成一张抽屉（不再逐条铺卡）。
              turnFiles.add(
                TurnChangedFile(
                  path: path,
                  relativePath: _relativePathFor(path),
                  added: diff != null && diff.ok ? diff.added : null,
                  removed: diff != null && diff.ok ? diff.removed : null,
                  status: diff != null && diff.ok
                      ? (diff.existed ? 'M' : 'A')
                      : 'M',
                ),
              );
            }
          }
        }
        continue;
      }
      if (entry.kind == ChatEntryKind.taskPhaseStart) {
        if (finalEmitted) {
          continue;
        }
        if (sectionSlot >= 0 && !sectionExplicit) {
          retitleSection(entry.text);
        } else {
          startSection(entry.text, explicit: true);
        }
        currentPhaseId = 0;
        continue;
      }
      if (entry.kind == ChatEntryKind.taskPhaseDone) {
        // 大总结之后迟到的 done 不再制造任务条。
        if (finalEmitted) {
          continue;
        }
        // 模型漏了 start 时：仍给小总结一个任务条（标题先试待办清单里的下一项，
        // 再回落到用户提问），而不是把这段结论丢掉。长跑里 15 轮出现了 5 次。
        if (sectionSlot < 0) {
          startSection(pendingSectionTitle(entry));
        }
        sectionSummary = entry.text.trim().isEmpty ? null : entry.text.trim();
        // `TaskPhase(done)` 给的是**显式**小总结：它是「作者写的结论」，与「模型顺口
        // 说的一句」不同 —— 展开态要原样补在末尾，折叠态优先显示它。
        sectionSummaryExplicit = sectionSummary != null;
        flushSection();
        continue;
      }
      // CMD-079：审批卡不再进滚动对话流 —— 待审批的卡统一停在输入框上方的固定
      // dock（见 `_buildApprovalDock`）。已答复的 AskUserQuestion 只保留一张
      // 可折叠的 `已回答` 下拉卡，并**按原始时间位置**嵌进这一回合的执行过程。
      if (entry.kind == ChatEntryKind.approval) {
        if (entry.subtype == 'can_use_tool' &&
            entry.toolName == 'AskUserQuestion' &&
            entry.handled &&
            entry.askAnswers != null) {
          handleProcess(entry);
          flushGroup();
          flushApprovals();
          sectionBody.add(entry);
          refreshSection();
          continue;
        }
        // 表单 / MCP 信任 / 采样这类审批答复后仍留一行结论（不是命令审批，
        // CMD-077 的既有口径）。待审批状态本身已经在上面的 dock 里。
        if (entry.handled && entry.subtype != 'can_use_tool') {
          addBlock(
            _buildEntry(entry, results: results, streaming: false),
            'other',
          );
        }
        continue;
      }
      if (entry.kind == ChatEntryKind.toolUse) {
        // 去重（CMD-079）：AskUserQuestion 的 tool_use / tool_result 行不再混进
        // 执行过程工具列表 —— 它只通过交互卡与 `已回答` 下拉卡出现。
        if (entry.toolName == 'AskUserQuestion') {
          continue;
        }
        handleProcess(entry);
        flushApprovals();
        group.add(entry);
        refreshSection();
        continue;
      }
      if (entry.kind == ChatEntryKind.user) {
        flushSection();
        flushTurnFiles();
        emitTrimmedTurn();
        currentPhaseId = 0;
        turnIndex++;
        processTurn++;
        finalEmitted = false;
        taskTitle = summarizeTaskTitle(entry.text);
        turnHadSection = false;
        addBlock(
          _buildEntry(entry, results: results, streaming: false),
          'user',
        );
        continue;
      }
      if (entry.kind == ChatEntryKind.thinking) {
        handleProcess(entry);
        flushGroup();
        flushApprovals();
        sectionThinking += entry.text.length;
        sectionBody.add(
          _ThinkingBlock(
            text: entry.text,
            streaming: _model.busy && identical(entry, last),
            onOpenPath: _openFilePreview,
          ),
        );
        refreshSection();
        continue;
      }
      if (entry.kind == ChatEntryKind.assistant) {
        // 大总结 = 这一轮的最后一条正文（历史回合总是；最后一轮只在收口后）。
        // 其余正文都是过程 / 小总结，收进当前任务分节，最后由该节的小总结槽位渲染。
        final isTurnAnswer = _model.restored
            ? identical(entry, lastText) && !_model.busy
            : answerIndexByTurn[processTurn] == entryIndex &&
                  (processTurn < lastTurnNumber || !_model.busy);
        if (isTurnAnswer) {
          flushSection();
          emitTrimmedTurn();
          addBlock(
            _buildEntry(
              entry,
              results: results,
              streaming: false,
              showActions: true,
            ),
            'final',
          );
          finalEmitted = true;
        } else {
          handleProcess(entry);
          flushGroup();
          flushApprovals();
          sectionBody.add(entry);
          refreshSection();
        }
        continue;
      }
      // 压缩卡片（CMD-077）：嵌进**当前 Q&A 回合的执行过程**，停在压缩真正发生的
      // 那个时间位置。回合收口后它会和思考 / 命令一起收进 `执行过程 · N 项` 一行，
      // 展开那一轮即可看到；不再作为独立块漂在回合之外堆叠。
      if (entry.kind == ChatEntryKind.compaction) {
        handleProcess(entry);
        flushGroup();
        flushApprovals();
        sectionCompactions += 1;
        sectionBody.add(_buildEntry(entry, results: results, streaming: false));
        refreshSection();
        continue;
      }
      // 通知 / 错误 / 文件卡：不埋进折叠抽屉，平铺在流里。
      addBlock(
        _buildEntry(
          entry,
          results: results,
          streaming: _model.busy && identical(entry, last),
        ),
        'other',
      );
    }
    flushSection(keepLive: !finalEmitted);
    flushTurnFiles();
    emitTrimmedTurn();
    return _buildTurnWindow(blocks, blockTurns, blockKinds, blockSteps);
  }

  /// Q&A 窗口化 + 已完成回合的单行过程折叠（CMD-070B）。
  ///
  /// 只渲染最近 [_visibleTurns] 个「1 问 + 1 答」回合；更早的回合由顶部按钮 / 向上
  /// 滚动逐轮补。一个回合一旦有最终输出，它的所有执行过程块合并成**一行**
  /// `执行过程 · N 项`，折叠态不挂载任何内部子树（零渲染）。
  Widget _buildTurnWindow(
    List<Widget> blocks,
    List<int> blockTurns,
    List<String> blockKinds,
    List<int> blockSteps,
  ) {
    // 恢复出来的历史只免掉**窗口化**（所有回合都画：翻历史要看到完整过程），
    // 不再走平铺捷径 —— 那条捷径会绕开下面的合并逻辑，重启后已完成回合的过程块
    // 又各自铺一片（用户 2026-12-05 口径：小任务一律折进「执行过程」一行）。
    // 用户在历史之上继续提问后 `ChatModel.addUser` 会清掉 restored。
    //
    // CMD-131：**恢复态也窗口化**。以前这里把可见轮数直接设成总轮数，一条几百轮的
    // 长会话切回来就要一次性搭几百棵 Markdown 子树 —— 用户报的「从新对话切回已开始
    // 的会话卡很久」就是这个 O(全部回合)。现在与实时会话走同一条窗口路径，只是
    // 起始轮数更大（[_restoredInitialTurns]），更早的回合由顶部按钮逐轮补。
    final totalTurns = blockTurns.isEmpty ? 0 : blockTurns.reduce(math.max);
    final effectiveTotal = totalTurns <= 0 ? 1 : totalTurns;
    // 恢复态给一个更大的起点（3 轮），实时会话仍是 1 轮：既不把长会话一次画完，
    // 也不会让「刚切回来」只看到最后 1 轮而像是丢了上下文。
    final visible =
        math.max(_visibleTurns, _windowFloor).clamp(1, effectiveTotal);
    final firstVisible = effectiveTotal - visible + 1;
    _hiddenTurnCount = firstVisible - 1;

    bool shows(int index) {
      final turn = blockTurns[index];
      if (turn <= 0) {
        // 还没有任何提问时（纯旁注 / 恢复失败提示）一律显示；有提问后，首轮
        // 未加载时把「提问之前」的块一起藏起来。
        return effectiveTotal <= 1 || firstVisible <= 1;
      }
      return turn >= firstVisible;
    }

    // 已完成 = 所有「不在跑」的回合。正在跑的那一轮过程保持原样（用户要看到进度）；
    // 历史回合即使没有显式大总结，也收成一行，避免长会话被旧过程刷屏。
    final activeTurn = _model.busy ? totalTurns : -1;
    final completed = <int>{
      for (var i = 0; i < blockKinds.length; i++)
        if (blockTurns[i] != activeTurn) blockTurns[i],
    };
    final processByTurn = <int, List<int>>{};
    final firstProcess = <int, int>{};
    for (var i = 0; i < blocks.length; i++) {
      if (!shows(i) || blockKinds[i] != 'process') {
        continue;
      }
      final turn = blockTurns[i];
      firstProcess.putIfAbsent(turn, () => i);
      processByTurn.putIfAbsent(turn, () => <int>[]).add(i);
    }

    final rows = <Widget>[];
    for (var i = 0; i < blocks.length; i++) {
      if (!shows(i)) {
        continue;
      }
      final turn = blockTurns[i];
      final mergeProcess =
          blockKinds[i] == 'process' && completed.contains(turn);
      if (mergeProcess) {
        if (firstProcess[turn] != i) {
          continue; // 同一回合的其余过程块都并进那一行
        }
        final indices = processByTurn[turn] ?? const <int>[];
        var count = 0;
        for (final index in indices) {
          count += blockSteps[index];
        }
        // 键里带上「这一回合自己的过程块数 / 步骤数」：它们变了才说明这一行的内容
        // 变了，用全局条目数当代理会把别的回合的新增也算进来（见 [_flowRevision]）。
        final cacheKey =
            '${_model.sessionId ?? ''}:$turn:${indices.length}:$count:'
            '${_flowRevision()}';
        final cached = _turnWidgetCache[cacheKey];
        if (cached != null) {
          rows.add(cached);
          continue;
        }
        final collapse = _TurnProcessCollapse(
          key: ValueKey('turn-process-$turn'),
          itemCount: count,
          // CMD-130C：惰性构造 —— 折叠态一个子 Widget 都不实例化。
          childrenBuilder: () =>
              [for (final index in indices) blocks[index]],
        );
        final row = RepaintBoundary(child: collapse);
        if (_turnWidgetCache.length >= _turnWidgetCacheMax) {
          _turnWidgetCache.clear();
        }
        _turnWidgetCache[cacheKey] = row;
        rows.add(row);
        continue;
      }
      // CMD-064：每条消息各自一个 repaint 边界 —— 流式 token 只重绘正在长的那条。
      rows.add(RepaintBoundary(child: blocks[i]));
    }

    final leading = _hiddenTurnCount > 0 ? 1 : 0;
    // CMD-124E：自动补历史只由「用户向上滚到顶」触发（见 `_onEarlierTurnsScroll`），
    // 首帧布局 / 被动滚动一律不补。
    return NotificationListener<ScrollNotification>(
      onNotification: _onEarlierTurnsScroll,
      child: NotificationListener<UserScrollNotification>(
        onNotification: _onUserScroll,
        child: ListView.builder(
          controller: _scroll,
          padding: const EdgeInsets.fromLTRB(14, 4, 14, 10),
          scrollCacheExtent: const ScrollCacheExtent.pixels(600),
          // 第 0 行固定是「新对话 · 思考开 / 关」，与 v1 的日志同构（系统行永不消失）。
          itemCount: rows.length + 1 + leading,
          itemBuilder: (context, index) {
            if (index == 0) {
              return _buildSystemLine();
            }
            if (leading == 1 && index == 1) {
              return _buildOlderTurnsButton();
            }
            return rows[index - 1 - leading];
          },
        ),
      ),
    );
  }

  /// 顶部「加载更早对话（还有 N 轮）」：一次补 1 轮，不改变当前阅读位置。
  Widget _buildOlderTurnsButton() {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 6),
      child: Center(
        child: LunacButton(
          key: const ValueKey('load-older-turns'),
          label: '加载更早对话（还有 $_hiddenTurnCount 轮）',
          tone: LunacButtonTone.secondary,
          compact: true,
          onPressed: _loadOlderTurn,
        ),
      ),
    );
  }

  /// 向历史方向补 1 个 Q&A 回合，并把滚动位置固定在用户正在读的那一行。
  void _loadOlderTurn() {
    if (_loadingOlderTurn || _hiddenTurnCount <= 0) {
      return;
    }
    _loadingOlderTurn = true;
    final position = _scroll.hasClients ? _scroll.position : null;
    final oldPixels = position?.pixels;
    final oldMax = position?.maxScrollExtent;
    // 从**实际可见轮数**往上补，而不是从 `_visibleTurns` 这个账面值：
    // 恢复态有 [_windowFloor] 这个下限，账面值可能停在 1 而实际已画 3 轮，
    // 直接 `+1` 会补出一轮「看不出变化、按钮计数也不变」的空操作。
    setState(() => _visibleTurns = math.max(_visibleTurns, _windowFloor) + 1);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _loadingOlderTurn = false;
      if (!mounted || !_scroll.hasClients || oldPixels == null) {
        return;
      }
      // 前面插入了一轮：把新增的高度补进 offset，视口内容保持不动。
      final delta = _scroll.position.maxScrollExtent - (oldMax ?? 0);
      if (delta <= 0) {
        return;
      }
      _scroll.jumpTo(
        (oldPixels + delta).clamp(0.0, _scroll.position.maxScrollExtent),
      );
    });
  }

  /// 全对话**最后一条**非空模型正文（只有它带复制 / 分叉，用户 2026-11-20 口径）。
  ChatEntry? _lastAssistantText() {
    ChatEntry? found;
    for (final entry in _model.entries) {
      if (entry.kind == ChatEntryKind.assistant &&
          entry.text.trim().isNotEmpty) {
        found = entry;
      }
    }
    return found;
  }

  /// 对话顶端常驻的**产出**条（用户 2026-11-20 口径：产出文件要一直看得见）。
  ///
  /// CMD-124D2：`耗时 …` / `N 次失败` 从这里摘掉 —— 它们属于「这一轮花了多少」，
  /// 已经并进回合末尾的指标条（`N tokens · X tok/s · 耗时 · N 次失败`）。
  Widget _buildOutputStrip() {
    final stats = _sessionStats();
    final parts = <String>[
      if (stats.created > 0) '创建 ${stats.created} 个文件',
      if (stats.edited > 0) '修改 ${stats.edited} 个文件',
    ];
    if (parts.isEmpty) {
      return const SizedBox.shrink();
    }
    return Container(
      padding: const EdgeInsets.fromLTRB(14, 4, 14, 4),
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: LunacColors.divider)),
      ),
      child: Row(
        children: [
          Icon(Icons.insights_outlined, size: 12, color: LunacColors.textMuted),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              parts.join(' · '),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textDim, fontSize: 11),
            ),
          ),
        ],
      ),
    );
  }

  /// 全对话的耗时 / 失败 / 产出文件（与工具卡、抽屉头同一批 `ChatEntry`）。
  _SessionStats _sessionStats() {
    final results = <String, ChatEntry>{};
    final tools = <ChatEntry>[];
    for (final entry in _model.entries) {
      if (entry.kind == ChatEntryKind.toolResult && entry.toolUseId != null) {
        results[entry.toolUseId!] = entry;
      } else if (entry.kind == ChatEntryKind.toolUse) {
        tools.add(entry);
      }
    }
    var fails = 0;
    for (final tool in tools) {
      final id = tool.toolUseId;
      if (id != null && (results[id]?.text ?? '').startsWith('⚠')) {
        fails++;
      }
    }
    final created = changedFilesOf(
      tools.where((tool) => toolCategoryOf(tool.toolName) == 'create'),
    ).length;
    final edited = changedFilesOf(
      tools.where((tool) => toolCategoryOf(tool.toolName) == 'edit'),
    ).length;
    int? duration;
    if (_model.turnDurationsMs.isNotEmpty) {
      duration = _model.turnDurationsMs.fold<int>(0, (sum, ms) => sum + ms);
    }
    return _SessionStats(
      durationMs: duration,
      fails: fails,
      created: created,
      edited: edited,
    );
  }

  /// 这一轮（该条最终回答之前、上一个提问之后）失败的命令数。
  ///
  /// CMD-124D2：对话顶端那条 `耗时 … · N 次失败` 摘掉后，失败数字改挂在回合末尾的
  /// 指标条上 —— 那里才有「这一轮花了多少」的上下文。
  int _turnFails(ChatEntry answer) {
    final results = <String, ChatEntry>{};
    for (final entry in _model.entries) {
      if (entry.kind == ChatEntryKind.toolResult && entry.toolUseId != null) {
        results[entry.toolUseId!] = entry;
      }
    }
    var fails = 0;
    var withinTurn = false;
    for (final entry in _model.entries) {
      if (identical(entry, answer)) {
        break;
      }
      if (entry.kind == ChatEntryKind.user) {
        // 新的提问把窗口推到它自己那一轮：只数最后一个提问之后的命令。
        withinTurn = true;
        fails = 0;
        continue;
      }
      if (!withinTurn || entry.kind != ChatEntryKind.toolUse) {
        continue;
      }
      final id = entry.toolUseId;
      if (id != null && (results[id]?.text ?? '').startsWith('⚠')) {
        fails++;
      }
    }
    return fails;
  }

  /// 会话开头的系统提示（v1 `.chat-msg-system`：居中 / 0.72rem / text-dim / 0.6 透明）。
  Widget _buildSystemLine() {
    final mode = _settings.thinking ? '思考开' : '思考关';
    return Padding(
      padding: const EdgeInsets.only(top: 12, bottom: 4),
      child: Center(
        child: Opacity(
          opacity: 0.6,
          child: Text(
            '新对话 · $mode',
            style: TextStyle(color: LunacColors.textDim, fontSize: 11.5),
          ),
        ),
      ),
    );
  }

  /// 空对话欢迎态（CMD-101）：居中标题 + 3 个低对比度快捷提示。
  ///
  /// 点一下只把文字填进输入框（不自动发送）；一旦有消息，这个欢迎态整体消失。
  Widget _buildWelcomeState({bool opticalOffset = false}) {
    const prompts = ['分析当前工作区', '排查报错并修复', '总结最近改动'];
    final block = Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(24, 12, 24, 24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              '今天想让我做点什么？',
              key: const ValueKey('chat-welcome-title'),
              textAlign: TextAlign.center,
              style: TextStyle(
                color: LunacColors.text,
                fontSize: 20,
                fontWeight: FontWeight.w600,
              ),
            ),
            const SizedBox(height: 8),
            Text(
              '描述目标，或从一个快捷提示开始。',
              textAlign: TextAlign.center,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
            ),
            const SizedBox(height: 18),
            Wrap(
              alignment: WrapAlignment.center,
              spacing: 8,
              runSpacing: 8,
              children: [
                for (final prompt in prompts)
                  InkWell(
                    key: ValueKey('chat-quick-prompt-$prompt'),
                    borderRadius: BorderRadius.circular(999),
                    onTap: () => _fillQuickPrompt(prompt),
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 12,
                        vertical: 6,
                      ),
                      decoration: BoxDecoration(
                        color: LunacColors.surfaceRaised.withValues(alpha: 0.7),
                        borderRadius: BorderRadius.circular(999),
                        border: Border.all(
                          color: LunacColors.divider.withValues(alpha: 0.45),
                        ),
                      ),
                      child: Text(
                        prompt,
                        style: TextStyle(
                          color: LunacColors.textDim,
                          fontSize: 12,
                        ),
                      ),
                    ),
                  ),
              ],
            ),
          ],
        ),
      ),
    );
    // CMD-109：宽窗（预览收起、宽高都够）把欢迎块整体下移 84px。底部少了
    // 约 250px 的输入卡 + 用量条，纯居中会让标题「浮」在窗口上半部。
    // 判定口径由 `_buildMainWithSide` 按**面板**宽高算好后传进来。
    if (!opticalOffset) {
      return block;
    }
    return Padding(
      padding: const EdgeInsets.only(top: 84),
      child: block,
    );
  }

  /// 快捷提示：只填入输入框并聚焦，绝不替用户发送。
  void _fillQuickPrompt(String prompt) {
    _input.value = TextEditingValue(
      text: prompt,
      selection: TextSelection.collapsed(offset: prompt.length),
    );
    _inputFocus.requestFocus();
  }

  Widget _buildHistory() {
    // v1 的对话记录是抽屉：顶部一行「对话记录」+ 右上角关闭（`#chat-drawer-header`）。
    // 2026-11-22：标题下加一条即时搜索（标题里含拼音 / 英文子序列都能命中），
    // 过滤只在已读出的 metadata 上做，不重新扫盘。
    final query = _historyQuery.trim();
    final filtering = query.isNotEmpty;
    final filtered = filterHistoryMeta(_historyMeta, query);
    final Widget body;
    if (_historyMeta.isEmpty) {
      body = Center(
        child: Text(
          '暂无对话记录。开始对话后会自动保存到这里。',
          textAlign: TextAlign.center,
          style: TextStyle(color: LunacColors.textMuted, fontSize: 13),
        ),
      );
    } else if (filtered.isEmpty) {
      body = Center(
        child: Text(
          '没有匹配的对话记录',
          textAlign: TextAlign.center,
          style: TextStyle(color: LunacColors.textMuted, fontSize: 13),
        ),
      );
    } else {
      body = ListView.builder(
        padding: const EdgeInsets.fromLTRB(10, 2, 10, 8),
        itemCount: filtered.length,
        itemBuilder: (context, index) => _buildHistoryRow(filtered[index]),
      );
    }
    return Column(
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 6, 6, 4),
          child: Row(
            children: [
              Text(
                filtering
                    ? '对话记录 (${filtered.length}/${_historyMeta.length})'
                    : '对话记录',
                style: TextStyle(
                  color: LunacColors.text,
                  fontSize: 13,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const Spacer(),
              IconButton(
                tooltip: '关闭历史',
                icon: const Icon(Icons.close, size: 16),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                onPressed: _toggleHistory,
              ),
            ],
          ),
        ),
        if (_historyMeta.isNotEmpty)
          _HistorySearchBar(
            controller: _historySearch,
            query: _historyQuery,
            onChanged: (value) => setState(() => _historyQuery = value),
            onClear: () {
              _historySearch.clear();
              setState(() => _historyQuery = '');
            },
          ),
        Expanded(child: body),
      ],
    );
  }

  Widget _buildHistoryRow(ChatHistoryMeta session) {
    final active = session.id == _model.sessionId;
    final updated = session.updatedAt ?? session.createdAt;
    return Container(
      margin: const EdgeInsets.only(bottom: 4),
      decoration: BoxDecoration(
        color: active ? LunacColors.surfaceHover : null,
        borderRadius: BorderRadius.circular(8),
      ),
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        onTap: () => _restoreSessionById(session),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 7, 4, 7),
          child: Row(
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      session.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(color: LunacColors.text, fontSize: 13),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      '${_relativeTime(updated)} · ${session.messageCount} 条'
                      '${active ? ' · 当前' : ''}',
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 11,
                      ),
                    ),
                  ],
                ),
              ),
              IconButton(
                tooltip: '轨迹 / 导出 JSONL',
                icon: const Icon(Icons.account_tree_outlined, size: 15),
                color: LunacColors.textMuted,
                visualDensity: VisualDensity.compact,
                onPressed: () => _showSessionTraceMeta(session),
              ),
              IconButton(
                tooltip: '删除会话',
                icon: const Icon(Icons.delete_outline, size: 15),
                color: LunacColors.textMuted,
                visualDensity: VisualDensity.compact,
                onPressed: () => _deleteSession(session),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildEntry(
    ChatEntry entry, {
    required Map<String, ChatEntry> results,
    required bool streaming,

    /// 只有全对话最后一条总结正文为真（用户 2026-11-20 口径：阶段小总结不给
    /// 复制 / 分叉，避免把中间过程当成可复用的结论）。
    bool showActions = false,
  }) {
    switch (entry.kind) {
      case ChatEntryKind.user:
        // v1 `.chat-msg-user`：左侧留 1/6 空档、其余满宽（不是右对齐气泡）；
        // 1px 描边 + 8% 主题色底、圆角 10、padding 8×12、正文 0.82rem 左对齐。
        // 悬浮时右下角出现「复制 / 回退 / 重试」（v1 `.msg-actions`）。
        return _UserBubble(
          text: entry.text,
          armed: identical(_armedRewind, entry),
          onRewind: () => _rewindTo(entry),
          onRetry: () => _retryFrom(entry),
          onOpenImage: _openFilePreview,
          microOrder: entry.microOrder,
          microOriginal: entry.microOriginal,
        );
      case ChatEntryKind.assistant:
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 6),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              // 轻量 markdown：标题 / 列表 / 表格 / 围栏代码 + 行内加粗、代码、
              // 本机路径小泡泡（v1 的 pre-wrap 会把 `**` 和 `|` 原样显示出来）。
              // CMD-064：整块正文单独成层，流式 token 重绘不会连带历史回答。
              RepaintBoundary(
                child: ChatMarkdownView(
                  text: entry.text,
                  onOpenUrl: _openUrlPreview,
                ),
              ),
              // v1 `.flow-actions`：回答下方的图标动作条（复制 / 分叉）。
              // CMD-080：动作条改到**左对齐**并带上本轮输出 / 速度 / 耗时，
              // 颜色用正文亮色；工具明细挂在 tooltip 上。
              if (showActions && entry.text.trim().isNotEmpty)
                Align(
                  alignment: Alignment.centerLeft,
                  child: Padding(
                    padding: const EdgeInsets.only(top: 3, left: 1),
                    child: _AnswerActions(
                      entry: entry,
                      onFork: () => _forkFrom(entry),
                      // CMD-124D2：本回合的失败数并进这条指标，顶部不再单列。
                      fails: _turnFails(entry),
                    ),
                  ),
                ),
            ],
          ),
        );
      case ChatEntryKind.thinking:
        // v1 的思考块是 `<details>`：跑的时候展开（「思考中… (n 字)」），
        // 收尾后自动收起并改成「思考过程 (n 字)」，点开才看到正文。
        return _ThinkingBlock(
          text: entry.text,
          streaming: streaming,
          onOpenPath: _openFilePreview,
        );
      case ChatEntryKind.toolUse:
        {
          // 专职子代理（CMD-051）：`Agent` 一旦带上卡片数据就不再走通用工具卡 ——
          // 它有名字 / 能力 / 步骤 / 报告，塞进原始 JSON 卡里等于把这些信息藏起来。
          final subagent = entry.subagent;
          if (entry.toolName == 'Agent' && subagent != null) {
            return KeyedSubtree(
              key: ValueKey<String>('subagent-${entry.seq}'),
              child: _SubagentTaskCard(
                run: subagent,
                suggestOpen:
                    subagent.running || subagent.error.trim().isNotEmpty,
              ),
            );
          }
          final id = entry.toolUseId;
          final result = id == null ? null : results[id];
          return _ToolCard(
            name: entry.toolName ?? '工具',
            command: entry.detail ?? '',
            output: result?.text ?? '',
            running: result == null && _model.busy,
            toolUseId: id,
            onOpenUrl: _openUrlPreview,
            onOpenPath: _openFilePreview,
          );
        }
      case ChatEntryKind.toolResult:
        // 走到这里 = 没有对应的 tool_use（异常 / 历史残缺）⇒ 单独成卡。
        if (entry.text.trim().isEmpty) {
          return const SizedBox.shrink();
        }
        return _ToolCard(
          name: entry.toolName ?? '工具',
          command: '',
          output: entry.text,
          running: false,
          onOpenUrl: _openUrlPreview,
          onOpenPath: _openFilePreview,
        );
      case ChatEntryKind.notice:
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 3),
          child: Text(
            entry.text,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        );
      case ChatEntryKind.error:
        // §待办 3-28.4：能归类就给三要素，原始错误默认收起（§禁用 59）。
        return _ErrorReport(text: entry.text);
      case ChatEntryKind.approval:
        return _buildApproval(entry);
      case ChatEntryKind.file:
        return _buildFileCard(entry);
      case ChatEntryKind.taskPhaseStart:
      case ChatEntryKind.taskPhaseDone:
        // 分节锚点由 `_buildBody` 消费；单条渲染路径不会拿到它们。
        return const SizedBox.shrink();
      case ChatEntryKind.compaction:
        // 压缩卡片（CMD-045）：原地站在压缩发生的那一刻。
        //
        // `ValueKey('compaction-<seq>')` 不是装饰：卡片是**展开折叠**的有状态视图，
        // 流式期间列表每帧重建，没有稳定 key 时框架会按位置复用 element，
        // 展开的那张就会在「卡片被插入 / 相邻条目变化」时错位到别的卡片上。
        final record = entry.compaction;
        if (record == null) {
          return Padding(
            padding: const EdgeInsets.symmetric(vertical: 3),
            child: Text(
              entry.text.isEmpty ? '上下文已压缩' : entry.text,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          );
        }
        return KeyedSubtree(
          key: ValueKey<String>('compaction-${entry.seq}'),
          child: _CompactionCard(
            record: record,
            expanded: _expandedCompactionSeqs.contains(entry.seq),
            onToggle: () => _toggleCompaction(entry),
            onOpenPath: _openFilePreview,
          ),
        );
    }
  }

  /// agent 通过 `SendUserFile` 呈递的文件卡片（元信息 + 预览 + 打开 / 定位）。
  Widget _buildFileCard(ChatEntry entry) {
    final meta = [
      if (entry.fileSize > 0) formatBytes(entry.fileSize),
      _fileKindLabel(entry.fileKind),
    ].join(' · ');
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 6),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(10),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(
                Icons.insert_drive_file_outlined,
                size: 14,
                color: LunacColors.accent,
              ),
              const SizedBox(width: 6),
              Text(
                '向你发送了一个文件',
                style: TextStyle(
                  color: LunacColors.text,
                  fontSize: 12,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ],
          ),
          const SizedBox(height: 6),
          Text(
            entry.fileName,
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(color: LunacColors.text, fontSize: 13),
          ),
          const SizedBox(height: 2),
          Text(
            entry.filePath,
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
          if (meta.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Text(
                meta,
                style: TextStyle(color: LunacColors.textDim, fontSize: 11),
              ),
            ),
          if (entry.filePreview.trim().isNotEmpty)
            Container(
              margin: const EdgeInsets.only(top: 6),
              padding: const EdgeInsets.all(8),
              decoration: BoxDecoration(
                color: LunacColors.surface,
                borderRadius: BorderRadius.circular(6),
              ),
              child: Text(
                entry.filePreview,
                maxLines: 6,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  color: LunacColors.textDim,
                  fontSize: 11,
                  height: 1.45,
                ),
              ),
            ),
          Row(
            children: [
              LunacButton(
                label: '打开',
                tone: LunacButtonTone.primary,
                compact: true,
                onPressed: entry.filePath.isEmpty
                    ? null
                    : () => _openFilePreview(entry.filePath),
              ),
              const SizedBox(width: 8),
              LunacButton(
                label: '在资源管理器中显示',
                compact: true,
                onPressed: () => revealInExplorer(entry.filePath),
              ),
            ],
          ),
        ],
      ),
    );
  }

  String _fileKindLabel(String kind) {
    switch (kind) {
      case 'image':
        return '图片';
      case 'text':
        return '文本';
      case 'code':
        return '代码';
      case 'pdf':
        return 'PDF';
      case 'archive':
        return '压缩包';
      case 'audio':
        return '音频';
      case 'video':
        return '视频';
      default:
        return '文件';
    }
  }

  Widget _buildApproval(ChatEntry entry) {
    switch (entry.subtype) {
      case 'elicitation':
        if (entry.handled) {
          return _handledCard(entry, entry.elicitMessage);
        }
        return _ElicitationCard(
          entry: entry,
          onSubmit: (content) =>
              _respond(entry, true, updatedInput: content, note: '已提交'),
          onCancel: () => _respond(entry, false),
        );
      case 'mcp_trust':
        if (entry.handled) {
          return _handledCard(entry, '项目 MCP 服务器');
        }
        return _TrustCard(
          entry: entry,
          onDecide: (allow, remember) => _respond(
            entry,
            allow,
            updatedInput: remember ? const {'remember': true} : null,
            note: allow ? (remember ? '已允许（始终信任）' : '已允许（仅本次）') : '已拒绝',
          ),
        );
      case 'mcp_sampling':
        if (entry.handled) {
          return _handledCard(entry, 'MCP 服务器请求借用本机模型');
        }
        return _SamplingCard(
          entry: entry,
          onDecide: (allow) =>
              _respond(entry, allow, note: allow ? '已允许（本会话）' : '已拒绝'),
        );
    }
    // §待办 3-28.3：计划卡可逐条改 —— 批准回包里带 `plan` + `edited: true`，
    // agent 把改后的那一份当成权威任务清单（core-agent 的 ExitPlanMode）。
    if (entry.subtype == 'can_use_tool' &&
        entry.toolName == 'AskUserQuestion') {
      final questions = askUserQuestionsOf(entry.input);
      if (questions.isNotEmpty) {
        if (entry.handled) {
          final answers = entry.askAnswers;
          if (answers == null) {
            return _handledCard(entry, '已取消提问', showDetail: false);
          }
          // CMD-079：已回答只留一张可折叠的 `已回答` 下拉卡（单页分页保留题目原文）。
          return _AnsweredAskCard(
            key: ValueKey(
              'answered-ask-${entry.requestId ?? entry.toolUseId ?? 'ask'}',
            ),
            entry: entry,
          );
        }
        return _AskUserQuestionCard(
          key: ValueKey(entry.requestId ?? entry.toolUseId ?? 'ask'),
          entry: entry,
          questions: questions,
          onSubmit: (answers) => _respondAsk(entry, answers),
          onCancel: () => _respond(entry, false),
        );
      }
    }
    // §待办 3-28.3：计划卡可逐条改 —— 批准回包里带 `plan` + `edited: true`，
    // agent 把改后的那一份当成权威任务清单（core-agent 的 ExitPlanMode）。
    if (entry.subtype == 'can_use_tool' && entry.toolName == 'ExitPlanMode') {
      if (entry.handled) {
        return _handledCard(entry, '计划');
      }
      return _PlanApprovalCard(
        key: ValueKey(entry.requestId ?? entry.toolUseId ?? 'plan'),
        originalPlan: (entry.input?['plan'] is String)
            ? entry.input!['plan'] as String
            : (entry.detail ?? ''),
        onApprove: (edited, note) {
          // 留档失败不打断批准（只是事后取证，见 `platform/plans.dart`）。
          archivePlan(
            original: (entry.input?['plan'] is String)
                ? entry.input!['plan'] as String
                : (entry.detail ?? ''),
            edited: edited,
            note: note,
          );
          _respond(
            entry,
            true,
            updatedInput: {'plan': edited, 'edited': true},
            note: '已批准计划（${edited.split('\n').length} 行）',
          );
        },
        onDeny: () => _respond(entry, false),
      );
    }
    // 命令审批处理完直接消失（用户 2026-11-14 要求）：留一张「已处理」的空卡只是噪音。
    if (entry.handled) {
      return const SizedBox.shrink();
    }
    return _buildToolApproval(entry);
  }

  /// 处理过的审批卡：只留标题与结论，不再占按钮。
  Widget _handledCard(ChatEntry entry, String title, {bool showDetail = true}) {
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 6),
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Row(
        children: [
          Icon(
            Icons.check_circle_outline,
            size: 14,
            color: LunacColors.textMuted,
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              title.isEmpty ? '审批' : title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textDim, fontSize: 12),
            ),
          ),
          if (showDetail)
            Flexible(
              child: Text(
                entry.detail ?? '已处理',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
              ),
            ),
        ],
      ),
    );
  }

  Widget _buildToolApproval(ChatEntry entry) {
    // 白箱账本（W0）：卡片上直接回答「为什么问我」——不让用户去翻日志（v1 `.approval-why` 同位置）。
    final why = describeBoundary(
      toolName: entry.toolName ?? '',
      analysis: entry.analysis,
      runMode: _settings.runMode,
    );
    final setWorkspace = entry.toolName == 'SetWorkspace';
    return _ToolApprovalCard(
      key: ValueKey(entry.requestId ?? entry.toolUseId ?? 'approval'),
      entry: entry,
      why: setWorkspace
          ? '批准后相对路径、shell 命令、Glob/Grep 与预览窗切到目标目录；不会移动或删除文件。'
          : reasonTextFor(why.code, why.detail),
      workspace: _settings.workspace,
      onAllow: () => _respond(entry, true),
      onAlwaysAllow: canAlwaysAllowTool(entry.toolName)
          ? () => _respond(entry, true, rememberTool: true)
          : null,
      onDeny: (reason) =>
          _respond(entry, false, message: reason.isEmpty ? null : reason),
    );
  }

  // ── 安全（白箱边界账本 W0）──────────────────────────────────────
  //
  // CMD-044：原来那张「安全」页签挪进了 `/security [show|export|check <命令>]`。
  // 这里只保留命令要用的两个动作，页面本身（列表 / 输入框 / 预演按钮）已经删掉。

  /// 导出复盘包（自包含 JSON：账本 + policy + 版本 / OS build，不含凭据）。
  ///
  /// 返回一句给用户看的结果（成功是路径，失败是原因）。
  String _exportSecurity() {
    final result = exportSecurityLedger(
      policy: {
        'runMode': _settings.runMode,
        'profile': _settings.profile,
        'workspace': _settings.workspace,
        'toolBlacklist': _settings.toolBlacklist.length,
        // v2 暂无用户白名单（v1 的「始终允许」未移植），如实写 0 而不是假装有。
        'whitelistTools': 0,
        'whitelistCommands': 0,
      },
      appVersion: kAppVersion,
    );
    return result.path != null
        ? '已导出账本：${result.path}'
        : '导出失败：${result.error ?? '未知原因'}';
  }

  /// 输入框上方的附件区（CMD-080）。
  ///
  /// 图片 = 48px 圆角缩略图（`BoxFit.cover` + 细描边 + 右上角移除徽标），
  /// 非图片仍是紧凑胶囊。点缩略图在左侧预览区打开原图。
  Widget _buildAttachmentStrip() {
    return Padding(
      padding: const EdgeInsets.only(top: 4, bottom: 2),
      child: Align(
        alignment: Alignment.centerLeft,
        child: Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            for (final path in _attachments)
              if (chatAttachmentIsImage(path))
                _ChatImageThumb(
                  key: ValueKey('chat-attachment-thumb-$path'),
                  path: path,
                  onTap: () => _openFilePreview(path),
                  onRemove: () => _removeAttachment(path),
                )
              else
                InputChip(
                  key: ValueKey('chat-attachment-capsule-$path'),
                  avatar: Icon(
                    Icons.insert_drive_file_outlined,
                    size: 14,
                    color: LunacColors.accent,
                  ),
                  label: Text(
                    attachmentName(path),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.accent,
                      fontSize: 11.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  tooltip: path,
                  onDeleted: () => _removeAttachment(path),
                  deleteIcon: const Icon(Icons.close, size: 13),
                  deleteIconColor: LunacColors.accent,
                  deleteButtonTooltipMessage: '移除附件',
                  backgroundColor: LunacColors.accent.withValues(alpha: 0.10),
                  side: BorderSide(
                    color: LunacColors.accent.withValues(alpha: 0.28),
                  ),
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(999),
                  ),
                  labelPadding: const EdgeInsets.symmetric(horizontal: 2),
                  visualDensity: VisualDensity.compact,
                  materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
                ),
          ],
        ),
      ),
    );
  }

  Widget _buildInputBar({bool tightHeight = false}) {
    // 输入区整块独立成一个重绘层（CMD-043）：打字只重绘这一层，不牵连对话流
    // 与背景图。`RenderRepaintBoundary` 还顺带把「一次按键 = 全树 re-layout」
    // 压到只影响输入栏内部。
    //
    // CMD-124D3C：待办条 / 审批卡 / 输入卡现在是**同一条无缝竖列** ——
    // 状态条只画上缘圆角、输入卡只画下缘圆角、两层之间的 `margin` 归零，
    // 中缝就是一条 1px 描边（不再有 6px 的浮层缝，也不再像两块独立卡片）。
    final approvalCards = _buildApprovalDock();
    // 只按「有没有内容」出现。「改动文件」页签已移除，所以 `changedFiles`
    // 不再单独撑起这条（CMD-124C：那一栏归预览工作区）。
    final showStrip =
        _model.todos.isNotEmpty ||
        _model.backgroundCommands.isNotEmpty ||
        _model.backgroundTasks.isNotEmpty ||
        _activityCount > 0 ||
        _cronJobs.isNotEmpty ||
        _taskItems.any((item) => item.isPending || item.isRunning);
    // 输入卡是否贴在状态条下沿（审批卡占位时输入卡不出现，也就不对接）。
    final dockedTop = showStrip && approvalCards.isEmpty;
    return RepaintBoundary(
      child: Container(
        key: const ValueKey('chat-input-bar'),
        // CMD-105：外框不再画顶部分隔线 —— 对话画布与浮动输入卡之间
        // 只靠输入卡自身的描边 / 底色分层，不再有一条横贯整宽的硬线。
        padding: const EdgeInsets.fromLTRB(12, 6, 10, 8),
        child: Column(
          children: [
            // CMD-120A2：纯按需 —— 整条没有任何内容就**不画**（不再借
            // `_stripStableVisible` 的防抖残影把一条空壳留在输入框上方）。
            if (showStrip)
              Center(
                child: ConstrainedBox(
                  constraints: const BoxConstraints(
                    maxWidth: ChatPanel.kReadingMaxWidth,
                  ),
                  child: _buildTodoStrip(docked: dockedTop),
                ),
              ),
            if (_pendingConfirm != null) _buildConfirmRow(),
            if (!_slashHidden && _slashMatches.isNotEmpty) _buildSlashMenu(),
            // CMD-128：待收敛的微工单卡停在输入框正上方（5 秒内继续输入可并卡）。
            if (_orchestrator.activePlan != null)
              Center(
                child: ConstrainedBox(
                  constraints: const BoxConstraints(
                    maxWidth: ChatPanel.kReadingMaxWidth,
                  ),
                  child: Padding(
                    padding: const EdgeInsets.only(bottom: 6),
                    child: ConvergedTaskCard(controller: _orchestrator),
                  ),
                ),
              ),
            // CMD-079 / CMD-124D3C：审批卡固定在「待办条与输入框之间」的 v1
            // dock 槽位，并且**原地取代输入框** —— 有卡在等裁决时不再把输入框
            // 塞在下面（两张大卡叠在窗口底部，谁都看不清哪块才是要处理的）。
            if (approvalCards.isNotEmpty)
              Center(
                child: ConstrainedBox(
                  constraints: const BoxConstraints(
                    maxWidth: ChatPanel.kReadingMaxWidth,
                  ),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      ...approvalCards,
                      // 输入框让位之后，停止 / 暂停必须仍然可达。
                      ?_buildApprovalStopRow(),
                    ],
                  ),
                ),
              )
            else
              // CMD-080：附件缩略图现在住在深色输入卡内部、正文上方，与输入区一体。
              _buildInputField(tightHeight: tightHeight, dockedTop: dockedTop),
            // 底部一行（用户 2026-11-21 口径）：用量/成本表盘在左，上下文水位在右。
            // CMD-080：这一条是**独立**的用量条，不和输入卡共用分隔线。
            // CMD-101：给这条一点抬起的浅底 + 细描边，文字 / 进度条的对比度比裸
            // 背景高一档；左右内边距与输入卡一致，左边缘自然对齐。
            Container(
              margin: const EdgeInsets.only(top: 4),
              padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 3),
              decoration: BoxDecoration(
                color: LunacColors.surfaceRaised.withValues(alpha: 0.55),
                borderRadius: BorderRadius.circular(8),
                border: Border.all(
                  color: LunacColors.divider.withValues(alpha: 0.5),
                ),
              ),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.center,
                children: [
                  // v1 `#status-bar` 的表盘：缓存命中率 + 累计 tokens；点开是独立浮层。
                  UsageDashboard(
                    session: UsageSessionStats(
                      hit: _model.hitTokens,
                      miss: _model.missTokens,
                      output: _model.totalOutputTokens,
                      elided: _model.elidedItems,
                      dropped: _model.droppedItems,
                      revision: _model.usageRevision,
                    ),
                  ),
                  const Spacer(),
                  // 上下文水位（§待办 3-28.8）：实测体积 / 预算，绿 / 黄 / 红三档。
                  _ContextWaterBar(
                    level: contextLevelOf(
                      _model.contextWaterLevel,
                      elideRatio: _model.elideRatio,
                      dropRatio: _model.dropRatio,
                    ),
                    ratio: _model.contextWaterLevel,
                    tokens: _model.lastContextTokens,
                    limit: _model.contextLimit,
                    elideRatio: _model.elideRatio,
                    dropRatio: _model.dropRatio,
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  /// 审批卡独占输入区时的那一行：一句状态 + 停止 / 暂停键（CMD-124D3C）。
  ///
  /// 为什么必须有它：审批卡原地取代输入卡之后，底部工具条（含停止键）跟着
  /// 输入框一起消失 —— 用户在等裁决时既发不出消息，也没法收手。忙态时
  /// [_buildSendButton] 本身就是停止键，直接复用同一个入口。
  Widget? _buildApprovalStopRow() {
    if (!_model.busy && !_stopping) {
      return null;
    }
    return Row(
      children: [
        Icon(Icons.hourglass_top, size: 13, color: LunacColors.textMuted),
        const SizedBox(width: 5),
        Expanded(
          child: Text(
            '等你裁决；期间可随时停止本回合',
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11.5),
          ),
        ),
        _buildSendButton(),
      ],
    );
  }

  /// 深色输入卡（CMD-080 / CMD-101）：人格切换 / 附件 / 正文 / 底部工具条
  /// 全部住在同一块抬起底色（surfaceRaised）里，用小分隔线分层。
  ///
  /// 外层 `RepaintBoundary`：打字只重绘输入卡本身，不牵连对话流 / 背景图。
  ///
  /// [dockedTop]（CMD-124D3C）= 正上方贴着待办条：只保留下缘圆角、并且不再
  /// 画自己的顶边 —— 中缝交给待办条那 1px 描边，否则叠成 2px 的「双层线」。
  Widget _buildInputField({bool tightHeight = false, bool dockedTop = false}) {
    return RepaintBoundary(
      child: LayoutBuilder(
        builder: (context, constraints) {
          // CMD-109：宽窗（>= 640 且非矮窗）严格 6 行 —— `minLines ==
          // maxLines == 6`，超过 6 行在输入框内部滚动（`ClampingScrollPhysics`），
          // 不再撑到 8–10 行；预览展开 / 窄窗（< 640）退回 2 行起、6 行封顶；
          // 矮窗口再退回 1 行起（旧的 168px 契约），保证对话区一定留得下来。
          final compact = constraints.maxWidth < 640;
          final minLines = tightHeight ? 1 : (compact ? 2 : 6);
          final maxLines = 6;
          final minHeight = tightHeight ? 28.0 : (compact ? 44.0 : 164.0);
          final maxHeight = tightHeight ? 168.0 : (compact ? 168.0 : 260.0);
          return ListenableBuilder(
            listenable: _inputFocus,
            builder: (context, _) {
              final focused = _inputFocus.hasFocus;
              final sideColor = focused
                  ? LunacColors.accent
                  : LunacColors.border;
              final sideWidth = focused ? 1.2 : 1.0;
              return Container(
                key: const ValueKey('chat-input-card'),
                decoration: BoxDecoration(
                  color: LunacColors.surfaceRaised,
                  borderRadius: dockedTop
                      ? const BorderRadius.vertical(
                          bottom: Radius.circular(10),
                        )
                      : BorderRadius.circular(10),
                  border: dockedTop
                      ? Border(
                          top: BorderSide.none,
                          right: BorderSide(color: sideColor, width: sideWidth),
                          bottom: BorderSide(
                            color: sideColor,
                            width: sideWidth,
                          ),
                          left: BorderSide(color: sideColor, width: sideWidth),
                        )
                      : Border.all(color: sideColor, width: sideWidth),
                ),
                padding: const EdgeInsets.fromLTRB(8, 2, 6, 2),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    // (a) 人格快捷切换：输入卡左上角，左对齐。
                    Padding(
                      padding: const EdgeInsets.only(left: 2, top: 2, bottom: 2),
                      child: Align(
                        alignment: Alignment.centerLeft,
                        child: _buildPersonaSwitcher(),
                      ),
                    ),
                    _inputCardDivider(),
                    // (b) 附件 / 图片缩略图：只有存在附件时才有这一层。
                    if (_attachments.isNotEmpty) ...[
                      _buildAttachmentStrip(),
                      _inputCardDivider(),
                    ],
                    // (c) 正文：右侧不再挂「新建 / 设置 / 历史」三颗冗余图标。
                    Row(
                      key: const ValueKey('chat-input-row'),
                      crossAxisAlignment: CrossAxisAlignment.end,
                      children: [
                        Expanded(
                          child: ConstrainedBox(
                            constraints: BoxConstraints(
                              minHeight: minHeight,
                              maxHeight: maxHeight,
                            ),
                            child: TextField(
                              key: const ValueKey('chat-input-field'),
                              controller: _input,
                              focusNode: _inputFocus,
                              style: TextStyle(
                                color: LunacColors.text,
                                fontSize: 13,
                              ),
                              cursorColor: LunacColors.accent,
                              minLines: minLines,
                              maxLines: maxLines,
                              expands: false,
                              scrollPhysics: const ClampingScrollPhysics(),
                              keyboardType: TextInputType.multiline,
                              textInputAction: TextInputAction.newline,
                              decoration: InputDecoration.collapsed(
                                hintText: '随便问...',
                                hintStyle: TextStyle(
                                  color: LunacColors.textMuted,
                                  fontSize: 13,
                                ),
                              ),
                            ),
                          ),
                        ),
                      ],
                    ),
                    _inputCardDivider(),
                    // (d) 底部工具条：`+` / 模型 / 审批 / 发送。
                    _buildInputToolbar(),
                  ],
                ),
              );
            },
          );
        },
      ),
    );
  }

  /// 输入卡内部的 0.5px 细线（CMD-101）。不用 `Divider`：它自带高度与主题缩进，
  /// 这里只需要一条像素级的淡线。
  Widget _inputCardDivider() {
    return Container(
      height: 0.5,
      margin: const EdgeInsets.symmetric(vertical: 2),
      // CMD-105：内部两条分层线再压淡一档 —— 只在聚焦时读得出「卡片分了区」。
      color: LunacColors.divider.withValues(alpha: 0.14),
    );
  }

  /// 输入卡底部工具条（CMD-080）：左侧 `+` 与模型/思考力度，右侧审批模式与发送/停止。
  Widget _buildInputToolbar() {
    return SizedBox(
      key: const ValueKey('chat-input-toolbar'),
      height: 24,
      child: Row(
        children: [
          IconButton(
            key: const ValueKey('chat-input-add-file'),
            tooltip: '添加文件或图片',
            icon: const Icon(Icons.add, size: 19),
            color: LunacColors.textDim,
            visualDensity: VisualDensity.compact,
            padding: EdgeInsets.zero,
            constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
            onPressed: _pickAttachments,
          ),
          const SizedBox(width: 2),
          // 模型名是唯一可伸缩的一项：预览展开、窗口变窄时先压它，绝不把
          // 「审批 / 发送」挤出右边界（720 内嵌档回归）。
          Expanded(child: _buildInputModelSelector()),
          if (_model.busy)
            IconButton(
              key: const ValueKey('chat-input-queue-mode'),
              tooltip: _insertWhileBusy ? '立即插入：改回「排队」' : '排队中：改为「立即插入」',
              icon: Icon(
                _insertWhileBusy ? Icons.bolt : Icons.schedule,
                size: 17,
              ),
              color: _insertWhileBusy
                  ? LunacColors.accent
                  : LunacColors.textDim,
              visualDensity: VisualDensity.compact,
              padding: EdgeInsets.zero,
              constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
              onPressed: () =>
                  setState(() => _insertWhileBusy = !_insertWhileBusy),
            ),
          _buildRunModeSelector(),
          const SizedBox(width: 4),
          _buildSendButton(),
        ],
      ),
    );
  }

  /// 左侧「模型 · 思考力度」选择器：点开列出 `ai.json` 里的全部模型。
  Widget _buildInputModelSelector() {
    final effort = _effortLabel(_activeAiProfile?.thinkingEffort ?? '');
    return Tooltip(
      message: '模型与思考力度（保存到 config/ai.json）',
      child: LayoutBuilder(
        builder: (context, constraints) {
          // CMD-101：窄窗（< 560px，含预览展开后的 233px 档）只保留模型名，
          // 思考力度让位给右侧「审批 / 发送」，文字一律省略号收尾。
          final compact = constraints.maxWidth < 560;
          final label = compact
              ? _activeModelLabel
              : '$_activeModelLabel · $effort';
          return InkWell(
            key: const ValueKey('chat-input-model-selector'),
            borderRadius: BorderRadius.circular(6),
            onTap: _showInputModelPicker,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 4),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(
                    Icons.memory,
                    size: 13,
                    color: LunacColors.textMuted,
                  ),
                  const SizedBox(width: 5),
                  Flexible(
                    child: Text(
                      label,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textDim,
                        fontSize: 11.5,
                        fontWeight: FontWeight.w500,
                      ),
                    ),
                  ),
                  const SizedBox(width: 2),
                  Icon(
                    Icons.expand_more,
                    size: 14,
                    color: LunacColors.textMuted,
                  ),
                ],
              ),
            ),
          );
        },
      ),
    );
  }

  /// 右侧「命令审批模式」选择器：图标 + 模式名 + 一行说明。
  Widget _buildRunModeSelector() {
    final mode = _settings.runMode;
    final auto = mode == 'auto';
    final color = auto ? LunacColors.danger : LunacColors.textDim;
    return PopupMenuButton<String>(
      key: const ValueKey('chat-input-run-mode'),
      tooltip: '命令审批方式',
      padding: EdgeInsets.zero,
      position: PopupMenuPosition.over,
      color: LunacColors.surfaceHover,
      onSelected: (value) {
        final error = _applySettings(
          {'runMode': value},
          '命令审批方式：${_runModeLabelFor(value)}',
        );
        if (error != null) {
          _model.addError('保存命令审批方式失败：$error');
        }
      },
      itemBuilder: (context) => [
        for (final item in _runModeMenuItems())
          PopupMenuItem<String>(
            key: ValueKey('chat-run-mode-${item.$1}'),
            value: item.$1,
            height: 54,
            child: Row(
              children: [
                Icon(
                  item.$3,
                  size: 16,
                  color: item.$1 == mode
                      ? LunacColors.accent
                      : LunacColors.textMuted,
                ),
                const SizedBox(width: 9),
                Expanded(
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        item.$2,
                        style: TextStyle(
                          color: LunacColors.text,
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      Text(
                        item.$4,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 10.5,
                        ),
                      ),
                    ],
                  ),
                ),
                if (item.$1 == mode)
                  Icon(Icons.check, size: 14, color: LunacColors.accent),
              ],
            ),
          ),
      ],
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 4),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              auto ? Icons.gpp_bad_outlined : Icons.shield_outlined,
              size: 14,
              color: color,
            ),
            const SizedBox(width: 4),
            Text(
              _runModeLabelFor(mode),
              style: TextStyle(color: color, fontSize: 11.5),
            ),
            Icon(Icons.expand_more, size: 14, color: LunacColors.textMuted),
          ],
        ),
      ),
    );
  }

  /// 发送 / 停止（同一位置互斥）。忙时点击 = 停止本回合。
  Widget _buildSendButton() {
    if (_stopping) {
      return const Padding(
        padding: EdgeInsets.symmetric(horizontal: 6),
        child: _StoppingIndicator(),
      );
    }
    final busy = _model.busy;
    return IconButton(
      key: const ValueKey('chat-input-send'),
      tooltip: busy ? '停止生成' : '发送',
      icon: Icon(busy ? Icons.stop_circle_outlined : Icons.send, size: 18),
      color: busy ? LunacColors.textMuted : LunacColors.accent,
      visualDensity: VisualDensity.compact,
      padding: EdgeInsets.zero,
      constraints: const BoxConstraints(minWidth: 30, minHeight: 30),
      onPressed: busy ? _stopTurn : _send,
    );
  }

  String _runModeLabelFor(String mode) => switch (mode) {
    'manual' => '手动',
    'auto' => '自动',
    _ => '白名单',
  };

  /// 命令审批模式的三档（值 / 名称 / 图标 / 一行说明）。
  List<(String, String, IconData, String)> _runModeMenuItems() => const [
    ('manual', '手动', Icons.pan_tool_outlined, '每次工具调用都先询问（含白名单命中）'),
    ('allowlist', '白名单', Icons.shield_outlined, '只读操作自动放行，其余先询问'),
    ('auto', '自动', Icons.gpp_bad_outlined, '不再询问；危险操作也会直接执行'),
  ];

  /// `+`：选文件 / 图片加入附件（与拖放 / 粘贴共用 `_attachPaths`）。
  Future<void> _pickAttachments() async {
    final picked = await pickFilesDialog(
      context,
      title: '添加文件或图片',
      initialPath: _settings.workspace,
    );
    if (picked == null || !mounted) {
      return;
    }
    _attachPaths(picked);
  }

  /// 活动面板要显示「有事在发生」的条数（在跑的工具 + 待审批 + 在跑的后台子代理）。
  ///
  /// 只做计数，用于抽屉是否出现与页签上的角标；正文全部来自 `_buildActivityPage`。
  /// 后台子代理算进实时活动：它跨回合继续烧 token，用户必须一眼看到它还在跑。
  int get _activityCount =>
      _model.runningTools.length +
      _model.pendingApprovals.length +
      _model.runningBackgroundTasks;

  /// 当前会话 id（改动快照按会话隔离；还没有 id 时用空串 = 老布局的根目录）。
  String get _sessionKey => _model.sessionId ?? '';

  /// 任务抽屉（v1 输入框上方那条，四页互斥：活动 / 待办 / 改动文件 / 后台命令）。
  ///
  /// 「活动」= §待办 3-28.2 的活动面板：正在跑的工具 / 待审批 / 子代理 /
  /// 后台命令 / 改动文件，**同一份事件流**，不新建状态源。
  /// 位置与 v1 相同（输入框正上方）；「改动文件」点一行**只在预览区打开**该文件，
  /// 不在对话流里画 diff（用户 2026-11-14 口径）。
  /// 一个「小待办任务」分节：任务条 + 过程（折叠）+ 小总结（常显在条下）。
  ///
  /// 结构固定为「任务条 → 命令 → 小总结输出」；产出物不放在这里 —— 它跟在大总结
  /// 之后（见 `_buildBody` 的最终正文分支）。
  Widget _sectionBlock({
    required Map<String, ChatEntry> results,
    required int sectionKey,
    required String title,
    required int thinkingChars,
    required List<ChatEntry> tools,
    required int pendingApprovals,
    required bool busy,
    required bool forceOpen,
    required String? summary,
    bool summaryExplicit = false,
    String collapsedPreview = '',
    required List<Widget> children,
  }) {
    final summaryText = summary?.trim() ?? '';
    final preview = collapsedPreview.trim();
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: _TaskDrawer(
        key: ValueKey('task-section-$sectionKey'),
        title: title,
        thinkingChars: thinkingChars,
        tools: tools,
        results: results,
        busy: busy,
        pendingApprovals: pendingApprovals,
        forceOpen: forceOpen,
        // 折叠态：最新那句小输出贴在任务条正下方（用户 2026-11-25 口径）。
        collapsedFooter: preview.isEmpty
            ? null
            : Padding(
                padding: const EdgeInsets.fromLTRB(2, 0, 2, 0),
                child: ChatMarkdownView(
                  text: preview,
                  onOpenUrl: _openUrlPreview,
                ),
              ),
        // 展开态：`TaskPhase(done)` 的显式结论补在末尾。它的正文**不在** `children`
        // 里（不是对话流的一条 entry），所以同一个字符串不会被渲染两次。
        explicitSummary: summaryExplicit && summaryText.isNotEmpty
            ? Padding(
                padding: const EdgeInsets.fromLTRB(0, 2, 0, 0),
                child: ChatMarkdownView(
                  text: summaryText,
                  onOpenUrl: _openUrlPreview,
                ),
              )
            : null,
        children: children.isEmpty && preview.isEmpty
            ? [_drawerEmpty('这一轮的过程记录已压缩，没有可展开的条目')]
            : children,
      ),
    );
  }

  /// CMD-079：待审批卡的固定 dock（v1 槽位：待办条与输入框之间）。
  ///
  /// 多条 `can_use_tool` 仍合并成一张批量卡；交互问答 / 表单 / MCP 审批各自
  /// 一张。整块有高度上限并可滚动，不会把输入框挤出窗口。
  List<Widget> _buildApprovalDock() {
    final pending = _model.pendingApprovals;
    if (pending.isEmpty) {
      return const <Widget>[];
    }
    final cards = <Widget>[];
    final batch = <ChatEntry>[];
    for (final entry in pending) {
      final isAsk =
          entry.subtype == 'can_use_tool' &&
          entry.toolName == 'AskUserQuestion' &&
          askUserQuestionsOf(entry.input).isNotEmpty;
      if (entry.subtype == 'can_use_tool' && !isAsk) {
        batch.add(entry);
      } else {
        cards.add(_buildApproval(entry));
      }
    }
    if (batch.length == 1) {
      cards.add(_buildApproval(batch.single));
    } else if (batch.length > 1) {
      cards.add(
        _ApprovalGroup(
          key: ValueKey(
            'approval-dock-group-${batch.first.requestId ?? batch.length}',
          ),
          entries: batch,
          onAllow: (entry) => _respond(entry, true),
          onDeny: (entry) => _respond(entry, false),
          onAllowAll: () => _respondAll(batch, true),
          onDenyAll: () => _respondAll(batch, false),
        ),
      );
    }
    if (cards.isEmpty) {
      return const <Widget>[];
    }
    final maxHeight = (MediaQuery.sizeOf(context).height * 0.5)
        .clamp(160.0, 520.0)
        .toDouble();
    return [
      ConstrainedBox(
        constraints: BoxConstraints(maxHeight: maxHeight),
        child: SingleChildScrollView(
          padding: const EdgeInsets.only(bottom: 6),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              for (var i = 0; i < cards.length; i++) ...[
                if (i > 0) const SizedBox(height: 6),
                cards[i],
              ],
            ],
          ),
        ),
      ),
    ];
  }

  /// [docked]（CMD-124D3C）= 正下方紧接着输入卡：只画上缘圆角、下边不再
  /// 留 6px 的浮层缝，让两层共用一条 1px 描边（`chat-input-card` 那边的
  /// 顶边会一起让出来，见 `_buildInputField(dockedTop:)`）。
  Widget _buildTodoStrip({bool docked = false}) {
    final todos = _model.todos;
    final files = _model.changedFiles;
    final background = _model.backgroundCommands;
    final bgTasks = _model.backgroundTasks;
    final activity = _activityCount;
    final cron = _cronJobs;
    final tasks = _taskItems;
    // 排队 / 运行中的任务才算「活动」；完成态留在列表里回顾，不凑计数。
    final liveTasks = tasks
        .where((item) => item.isPending || item.isRunning)
        .length;
    final done = todos.where((todo) => todo.status == 'completed').length;
    // 「活动」页同时承载定时任务（3-28.16）与后台任务队列（3-28.16 ①）：
    // 没有在跑的工具时，页签按「日程 + 在排任务」计数，不把静态的日程算进「活动 N」。
    final activityLabel = activity > 0
        ? '活动 $activity'
        : cron.isEmpty && liveTasks == 0
        ? '活动'
        : liveTasks > 0
        ? '任务 ${cron.length + liveTasks}'
        : '定时 ${cron.length}';
    final page = switch (_todoPage) {
      'activity' => 'activity',
      'files' => 'files',
      'bg' => 'bg',
      'tasks' => 'tasks',
      _ => 'tasks',
    };
    return Container(
      // 测试用的定位锚点：清单正文现在也会出现在微工单气泡里，
      // 断言「待办条里有什么」必须能把它和气泡区分开。
      key: const ValueKey('todo-strip'),
      // CMD-120A2：皮质与输入卡保持一致（同底色 / 同描边 / 同圆角），
      // 让这条状态条看起来是输入区的延伸，而不是另一块浮层。
      decoration: BoxDecoration(
        color: LunacColors.surface,
        // 贴住输入卡时中缝只由**这一侧**画：输入卡的顶边让出来
        // （见 `_buildInputField(dockedTop:)`），所以两层之间恰好是
        // 1px 的 `LunacColors.border`，不会叠成 2px 的「双层线」。
        border: docked
            ? Border(
                top: BorderSide.none,
                right: BorderSide(color: LunacColors.border),
                bottom: BorderSide(color: LunacColors.border),
                left: BorderSide(color: LunacColors.border),
              )
            : Border.all(color: LunacColors.border),
        borderRadius: docked
            ? const BorderRadius.vertical(top: Radius.circular(10))
            : BorderRadius.circular(10),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 4, 4, 4),
            child: Row(
              children: [
                Icon(Icons.checklist, size: 13, color: LunacColors.textMuted),
                const SizedBox(width: 4),
                if (activity > 0 ||
                    cron.isNotEmpty ||
                    liveTasks > 0 ||
                    bgTasks.isNotEmpty) ...[
                  _drawerTab('activity', activityLabel),
                  const SizedBox(width: 2),
                ],
                // CMD-120A2：只画**非空**的页签 —— 空计数页签点进去只有一句
                // 「暂无…」，白白占掉输入框上方一行。
                if (todos.isNotEmpty) ...[
                  _drawerTab('tasks', '待办 $done/${todos.length}'),
                  const SizedBox(width: 2),
                ],
                // 「改动文件」页签已移除：改动文件归预览工作区（Preview Workspace）。
                if (background.isNotEmpty) ...[
                  _drawerTab('bg', '后台 ${background.length}'),
                  const SizedBox(width: 2),
                ],
                const Spacer(),
                InkWell(
                  borderRadius: BorderRadius.circular(4),
                  onTap: () => setState(() => _todoOpen = !_todoOpen),
                  child: Padding(
                    padding: const EdgeInsets.all(4),
                    child: Icon(
                      _todoOpen ? Icons.expand_less : Icons.expand_more,
                      size: 15,
                      color: LunacColors.textMuted,
                    ),
                  ),
                ),
              ],
            ),
          ),
          if (_todoOpen)
            ConstrainedBox(
              // 抽屉高度跟着窗口走：4 条待办在常见窗口下都能看到；极端长清单才滚动。
              constraints: BoxConstraints(
                maxHeight: (MediaQuery.sizeOf(context).height * 0.34)
                    .clamp(120.0, 320.0)
                    .toDouble(),
              ),
              child: ListView(
                shrinkWrap: true,
                padding: const EdgeInsets.fromLTRB(10, 0, 10, 6),
                children: switch (page) {
                  'activity' => _buildActivityPage(files, background),
                  'files' => [
                    if (files.isEmpty) _drawerEmpty('本次会话还没有改动文件'),
                    for (final path in files) _buildChangeRow(path),
                  ],
                  'bg' => [
                    if (background.isEmpty) _drawerEmpty('没有正在后台运行的命令'),
                    for (final command in background)
                      _buildBackgroundRow(command),
                  ],
                  _ => [
                    if (todos.isEmpty) _drawerEmpty('暂无待办'),
                    for (final todo in todos) _buildTodoRow(todo),
                  ],
                },
              ),
            ),
        ],
      ),
    );
  }

  /// 活动面板正文（§待办 3-28.2）：一页看全「正在发生的事」。
  ///
  /// 五段全部是**同一份事件流的派生视图**：正在跑的工具 / 待审批 / 子代理 /
  /// 后台命令 / 改动文件。抽屉收起时事件照常进模型，展开即最新
  /// （没有「折叠后停止更新」的第二套状态）。
  List<Widget> _buildActivityPage(
    List<String> files,
    List<BackgroundCommand> background,
  ) {
    final running = _model.runningTools;
    final approvals = _model.pendingApprovals;
    final agents = _model.agentCalls;
    final bgTasks = _model.backgroundTasks;
    final cron = _cronJobs;
    final tasks = _taskItems;
    if (running.isEmpty &&
        approvals.isEmpty &&
        agents.isEmpty &&
        bgTasks.isEmpty &&
        background.isEmpty &&
        cron.isEmpty &&
        tasks.isEmpty &&
        files.isEmpty) {
      return [_drawerEmpty('当前没有进行中的活动')];
    }
    final finished = _model.finishedToolIds;
    return [
      if (running.isNotEmpty) ...[
        _drawerSection('正在跑'),
        for (final tool in running)
          _buildActivityRow(
            Icons.play_arrow_outlined,
            tool.toolName ?? '工具',
            _oneLine(tool.detail ?? ''),
          ),
      ],
      if (approvals.isNotEmpty) ...[
        _drawerSection('待审批'),
        for (final approval in approvals)
          _buildActivityRow(
            Icons.gpp_maybe_outlined,
            approval.toolName ?? '工具',
            '等你决定是否放行',
          ),
      ],
      if (agents.isNotEmpty) ...[
        _drawerSection('子代理$_subagentUsageLabel（其中）'),
        for (final agent in agents)
          _buildActivityRow(
            Icons.account_tree_outlined,
            // CMD-051：有专职名字就显示名字，能力标签跟在后面（不再是清一色 `Agent`）。
            agent.subagent == null
                ? 'Agent'
                : '${agent.subagent!.displayName}  ${agent.subagent!.capabilityLabel}',
            _agentDetail(agent),
            trailing: finished.contains(agent.toolUseId)
                ? '已回'
                : (agent.subagent != null && agent.subagent!.steps.isNotEmpty
                      ? agent.subagent!.steps.last
                      : '在跑'),
          ),
      ],
      if (background.isNotEmpty) ...[
        _drawerSection('后台命令'),
        for (final command in background) _buildBackgroundRow(command),
      ],
      if (bgTasks.isNotEmpty) ...[
        // 后台子代理（§待办 3-28.7）：跨回合还在跑的那些 —— 显示角色 / 当前工具 /
        // 已跑时长，并提供一键终止（取消在下一个检查点生效，不中断正在飞的请求）。
        _drawerSection('后台子代理'),
        for (final task in bgTasks) _buildBackgroundTaskRow(task),
      ],
      if (cron.isNotEmpty) ...[
        // 定时任务（3-28.16）：静态日程也放进活动面板 —— 创建 / 删除仍归 agent。
        _drawerSection('定时任务'),
        for (final job in cron) _buildCronRow(job),
      ],
      if (tasks.isNotEmpty) ...[
        // 后台任务队列（3-28.16 ①）：入队归 agent（`TaskEnqueue`），这里只看状态 / 取消。
        _drawerSection('后台任务'),
        for (final item in tasks.take(8)) _buildTaskRow(item),
      ],
      if (files.isNotEmpty) ...[
        _drawerSection('改动文件'),
        for (final path in files) _buildChangeRow(path),
      ],
    ];
  }

  /// 活动面板的一条定时任务：调度描述 + 提示词 + 下次时间 / 上次结果 + 「立即运行」。
  Widget _buildCronRow(CronJob job) {
    final running = _cronRunning == job.id;
    final canRun = _cronRunning == null && !_model.busy;
    final state = job.autoDisabled
        ? '已自动停用'
        : !job.enabled
        ? '已停用'
        : job.nextRunAtLocal.isNotEmpty
        ? '下次 ${job.nextRunAtLocal}'
        : job.lastStatus.isNotEmpty
        ? '上次 ${job.lastStatus}'
        : '';
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2, horizontal: 2),
      child: Row(
        children: [
          Icon(
            Icons.schedule,
            size: 12,
            color: job.autoDisabled || !job.enabled
                ? LunacColors.danger
                : LunacColors.textMuted,
          ),
          const SizedBox(width: 6),
          Text(
            job.scheduleText.isEmpty ? '定时' : job.scheduleText,
            style: TextStyle(color: LunacColors.text, fontSize: 11.5),
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              _oneLine(job.prompt),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          ),
          if (state.isNotEmpty) ...[
            const SizedBox(width: 6),
            Text(
              state,
              style: TextStyle(
                color: job.autoDisabled || !job.enabled
                    ? LunacColors.danger
                    : LunacColors.textMuted,
                fontSize: 10,
              ),
            ),
          ],
          const SizedBox(width: 2),
          LunacButton(
            label: _cronToggling == job.id ? '…' : (job.enabled ? '停用' : '启用'),
            compact: true,
            tone: LunacButtonTone.secondary,
            onPressed: _cronToggling == null
                ? () => _toggleCronEnabled(job)
                : null,
          ),
          const SizedBox(width: 4),
          LunacButton(
            label: running ? '运行中…' : '运行',
            compact: true,
            tone: LunacButtonTone.primary,
            onPressed: canRun ? () => _runCronNow(job) : null,
          ),
        ],
      ),
    );
  }

  /// 活动面板的一条后台任务：状态 + 提示词 + 轮次 / 摘要 + 「取消」（只对 pending）。
  ///
  /// 状态颜色：运行中 = 强调色，失败 = 危险色，完成 / 取消 = 弱化色。
  /// `round / maxRounds` 只在这一条任务会续跑时才有意义（只读档 + 清单未完成）。
  Widget _buildTaskRow(TaskItem item) {
    final color = item.isRunning
        ? LunacColors.accent
        : item.status == 'failed'
        ? LunacColors.danger
        : LunacColors.textMuted;
    final detail = item.isRunning
        ? '第 ${item.round}/${item.maxRounds} 轮'
        : item.status == 'failed' && item.error.isNotEmpty
        ? _oneLine(item.error)
        : item.summary.isNotEmpty
        ? _oneLine(item.summary)
        : '';
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2, horizontal: 2),
      child: Row(
        children: [
          Icon(
            switch (item.status) {
              'running' => Icons.sync,
              'done' => Icons.check_circle_outline,
              'failed' => Icons.error_outline,
              'cancelled' => Icons.cancel_outlined,
              _ => Icons.schedule,
            },
            size: 12,
            color: color,
          ),
          const SizedBox(width: 6),
          Text(
            item.statusLabel,
            style: TextStyle(color: color, fontSize: 11.5),
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              _oneLine(item.prompt),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          ),
          if (detail.isNotEmpty) ...[
            const SizedBox(width: 6),
            Text(detail, style: TextStyle(color: color, fontSize: 10)),
          ],
          const SizedBox(width: 2),
          LunacButton(
            label: _taskCancelling == item.id ? '…' : '取消',
            compact: true,
            onPressed: item.isPending && _taskCancelling == null
                ? () => _cancelTask(item)
                : null,
          ),
        ],
      ),
    );
  }

  /// 子代理的累计用量（`result.usage.subagent`，**其中**来自子代理的部分）。
  ///
  /// 事件流里只有回合级的归因，没有「每个子代理烧了多少」⇒ 这里只报累计，
  /// 不假装逐个子代理的数字。
  String _subagentUsageLabel() {
    if (_model.subagentRequests <= 0) {
      return '';
    }
    final tokens = _model.subagentTokens;
    final tokenText = tokens >= 1000
        ? '${(tokens / 1000).toStringAsFixed(1)}k'
        : '$tokens';
    return '${_model.subagentRequests} 次请求 / $tokenText tokens';
  }

  /// 单行摘要：折叠换行、截到 80 字（面板宽度有限，长参数没有信息量）。
  String _oneLine(String text) {
    final flat = text.replaceAll(RegExp(r'\s+'), ' ').trim();
    return flat.length <= 80 ? flat : '${flat.substring(0, 80)}…';
  }

  Widget _drawerSection(String title) {
    return Padding(
      padding: const EdgeInsets.only(top: 4, bottom: 2),
      child: Text(
        title,
        style: TextStyle(
          color: LunacColors.textMuted,
          fontSize: 10.5,
          fontWeight: FontWeight.w600,
        ),
      ),
    );
  }

  /// 活动面板的一行（工具 / 审批 / 子代理）：图标 + 名称 + 一行摘要 + 可选状态。
  Widget _buildActivityRow(
    IconData icon,
    String name,
    String detail, {
    String? trailing,
  }) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2.5, horizontal: 2),
      child: Row(
        children: [
          Icon(icon, size: 12, color: LunacColors.textMuted),
          const SizedBox(width: 6),
          // 专职名字可以到 24 字，抽屉只有 170px 高、窄窗更窄 ⇒ 名字必须能让位，
          // 否则这一行会把 `Expanded` 的摘要挤爆（overflow）。
          Flexible(
            child: Text(
              name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.text, fontSize: 11.5),
            ),
          ),
          if (detail.isNotEmpty) ...[
            const SizedBox(width: 6),
            Expanded(
              child: Text(
                detail,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
              ),
            ),
          ] else
            const Spacer(),
          if (trailing != null) ...[
            const SizedBox(width: 6),
            Text(
              trailing,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            ),
          ],
        ],
      ),
    );
  }

  /// 活动面板里一条 `Agent` 的副标题：有专职卡片就用它的描述 / 复用标记，
  /// 没有才回落到原始入参 JSON 的一行摘要（老的、没卡片数据的会话仍然是旧形态）。
  String _agentDetail(ChatEntry entry) {
    final run = entry.subagent;
    if (run == null) {
      return _oneLine(entry.detail ?? '');
    }
    final parts = [
      if (run.reused) '复用',
      if (run.background) '后台',
      if (run.description.trim().isNotEmpty)
        run.description.trim()
      else
        _oneLine(entry.detail ?? ''),
    ];
    return parts.join(' · ');
  }

  Widget _drawerTab(String page, String label) {
    // 2026-11-21（用户口径）：再次点当前页签 = 收起已展开的面板；点别的页签 = 切过去并展开。
    final active = page == _todoPage && _todoOpen;
    return InkWell(
      borderRadius: BorderRadius.circular(5),
      onTap: () {
        final closing = _todoOpen && _todoPage == page;
        setState(() {
          if (closing) {
            _todoOpen = false;
          } else {
            _todoPage = page;
            _todoOpen = true;
          }
        });
        if (!closing && page == 'files') {
          _computeChangeStats();
        }
      },
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 3),
        decoration: BoxDecoration(
          color: active ? LunacColors.surfaceHover : Colors.transparent,
          borderRadius: BorderRadius.circular(5),
        ),
        child: Text(
          label,
          style: TextStyle(
            color: active ? LunacColors.text : LunacColors.textMuted,
            fontSize: 11,
          ),
        ),
      ),
    );
  }

  Widget _drawerEmpty(String text) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 8),
      child: Text(
        text,
        style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
      ),
    );
  }

  /// 改动文件一行：文件名 + 目录 + `+N −M`（已确认的显示「已处理」）。
  ///
  /// 点击 → 预览区打开该文件的 diff（红色删除 / 绿色新增）。
  Widget _buildChangeRow(String path) {
    final name = path.split(RegExp(r'[\\/]')).last;
    final dir = path.length > name.length
        ? path.substring(0, path.length - name.length - 1)
        : '';
    final stat = _changeStats[path];
    final pending = _pendingChanges.contains(path);
    // `_cmdOutputs` 存的是规范路径键（三种写法合并成一条），这里必须用同一个键查。
    final cmdOutput = _cmdOutputs.contains(canonicalFileKey(path, _agentWorkspace));
    final noSnapshot = _noSnapshot.contains(path);
    return InkWell(
      borderRadius: BorderRadius.circular(4),
      onTap: () => _openChangePreview(path),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 3, horizontal: 2),
        child: Row(
          children: [
            Icon(
              Icons.description_outlined,
              size: 12,
              color: LunacColors.textMuted,
            ),
            const SizedBox(width: 6),
            Expanded(
              child: Text.rich(
                TextSpan(
                  children: [
                    TextSpan(
                      text: name,
                      style: TextStyle(color: LunacColors.text, fontSize: 11.5),
                    ),
                    if (dir.isNotEmpty)
                      TextSpan(
                        text: '  $dir',
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 10,
                        ),
                      ),
                  ],
                ),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            if (pending && stat != null && stat.ok)
              Padding(
                padding: const EdgeInsets.only(left: 6),
                child: Text(
                  '+${stat.added} −${stat.removed}',
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
              ),
            if (cmdOutput)
              Padding(
                padding: const EdgeInsets.only(left: 6),
                child: Tooltip(
                  message: '命令运行产生的文件（只列出来；命令执行前没有快照，不能还原）',
                  child: Text(
                    '命令产出',
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10,
                    ),
                  ),
                ),
              )
            else if (!pending && noSnapshot)
              Padding(
                padding: const EdgeInsets.only(left: 6),
                child: Tooltip(
                  message: '历史会话恢复出来的文件：当次运行的快照已经不在了，不能还原',
                  child: Text(
                    '已无快照',
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10,
                    ),
                  ),
                ),
              )
            else if (!pending)
              Padding(
                padding: const EdgeInsets.only(left: 6),
                child: Text(
                  '已处理',
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
              ),
            const SizedBox(width: 4),
            Icon(Icons.open_in_new, size: 11, color: LunacColors.textMuted),
          ],
        ),
      ),
    );
  }

  /// 待办抽屉里的一条后台命令（v1 任务抽屉的 `bg` 段）：摘要 + PID + 取消。
  Widget _buildBackgroundRow(BackgroundCommand command) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Row(
        children: [
          Icon(Icons.terminal, size: 12, color: LunacColors.textMuted),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              command.label.isEmpty ? command.id : command.label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textDim, fontSize: 11),
            ),
          ),
          if (command.pid > 0)
            Padding(
              padding: const EdgeInsets.only(left: 6),
              child: Text(
                'PID ${command.pid}',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
              ),
            ),
          const SizedBox(width: 6),
          Tooltip(
            message: '取消这条后台命令',
            child: InkWell(
              borderRadius: BorderRadius.circular(4),
              onTap: command.toolUseId.isEmpty
                  ? null
                  : () => sendAgentLine(
                      jsonEncode(toolControlPayload(command.toolUseId, 'stop')),
                    ),
              child: Padding(
                padding: EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                child: Text(
                  '取消',
                  style: TextStyle(color: LunacColors.danger, fontSize: 10),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// 活动面板里的一条后台子代理（§待办 3-28.7）。
  ///
  /// 跑着时给「已跑 Ns · 第 k 轮 · 当前工具」+「终止」；收口后给结果与花费
  /// （`spent` 是 agent 报的加权单位 —— 只报实测值，不估算）。
  Widget _buildBackgroundTaskRow(BackgroundTask task) {
    final running = task.running;
    final parts = <String>[
      // CMD-051：有专职名字就显示名字 + 能力（面板不再一律写 `Agent`）。
      if (task.agentName.trim().isNotEmpty) task.capabilityLabel else task.role,
      if (running && task.round > 0) '第 ${task.round} 轮',
      if (running && task.startedMs > 0)
        '${((DateTime.now().millisecondsSinceEpoch - task.startedMs) / 1000).round()}s',
      if (!running && task.elapsedMs > 0)
        '${(task.elapsedMs / 1000).toStringAsFixed(1)}s',
      if (!running && task.spent > 0) '${task.spent} 单位',
      if (!running)
        task.statusText
      else if (task.tool != null && task.tool!.isNotEmpty)
        task.tool!,
    ];
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2, horizontal: 2),
      child: Row(
        children: [
          Icon(
            running ? Icons.smart_toy_outlined : Icons.smart_toy,
            size: 12,
            color: running
                ? LunacColors.accent
                : task.status == 'failed' || task.status == 'cancelled'
                ? LunacColors.danger
                : LunacColors.textMuted,
          ),
          const SizedBox(width: 6),
          if (task.reused) ...[
            Text(
              '复用',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
            ),
            const SizedBox(width: 6),
          ],
          Expanded(
            child: Text(
              task.title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.text, fontSize: 11.5),
            ),
          ),
          if (parts.isNotEmpty) ...[
            const SizedBox(width: 6),
            Flexible(
              child: Text(
                parts.join(' · '),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
              ),
            ),
          ],
          const SizedBox(width: 6),
          Tooltip(
            message: running ? '终止这个后台子代理' : '已结束',
            child: InkWell(
              borderRadius: BorderRadius.circular(4),
              onTap: running ? () => _stopBackgroundTask(task) : null,
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                child: Text(
                  running ? '终止' : '已结束',
                  style: TextStyle(
                    color: running ? LunacColors.danger : LunacColors.textMuted,
                    fontSize: 10,
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// 终止一个后台子代理：置位它的取消标志（agent 在下一个检查点收工）。
  void _stopBackgroundTask(BackgroundTask task) {
    sendAgentLine(jsonEncode(stopBackgroundTaskPayload(task.id)));
  }

  Widget _buildTodoRow(TodoItem todo) {
    final done = todo.status == 'completed';
    final active = todo.status == 'in_progress';
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(
            done
                ? Icons.check_circle
                : (active
                      ? Icons.radio_button_checked
                      : Icons.radio_button_unchecked),
            size: 13,
            color: done
                ? LunacColors.textMuted
                : (active ? LunacColors.accent : LunacColors.textDim),
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              todo.content,
              style: TextStyle(
                color: done ? LunacColors.textMuted : LunacColors.textDim,
                fontSize: 11,
                height: 1.4,
                decoration: done ? TextDecoration.lineThrough : null,
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// 斜杠候选菜单：↑↓ 选择、Enter / Tab 采纳、Esc 收起、点条目采纳。
  Widget _buildSlashMenu() {
    // CMD-044：命令涨到 27 条，菜单必须封顶 + 可滚动，否则会把输入框顶出面板。
    // 240px ≈ 8 行（一行 27px），再多就滚动；分组标题也是可滚内容的一部分，
    // 让用户看见「会话与上下文 / 运行开关 / …」的边界。
    final rows = <Widget>[];
    var lastCategory = '';
    for (var index = 0; index < _slashMatches.length; index++) {
      final item = _slashMatches[index];
      if (item.category != lastCategory) {
        lastCategory = item.category;
        rows.add(
          Padding(
            padding: const EdgeInsets.fromLTRB(10, 5, 10, 2),
            child: Text(
              item.category,
              style: TextStyle(
                color: LunacColors.textMuted,
                fontSize: 9.5,
                letterSpacing: 0.4,
              ),
            ),
          ),
        );
      }
      rows.add(
        InkWell(
          onTap: () {
            setState(() => _slashIndex = index);
            _adoptSlash();
          },
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
            color: index == _slashIndex
                ? LunacColors.surfaceHover
                : Colors.transparent,
            child: Row(
              children: [
                SizedBox(
                  width: 118,
                  child: Text(
                    item.fill.trim(),
                    style: TextStyle(color: LunacColors.accent, fontSize: 12),
                  ),
                ),
                Expanded(
                  child: Text(
                    item.description,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 11,
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      );
    }
    return Container(
      margin: const EdgeInsets.only(bottom: 4),
      padding: const EdgeInsets.symmetric(vertical: 2),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(8),
      ),
      constraints: const BoxConstraints(maxHeight: 240),
      child: SingleChildScrollView(
        primary: false,
        child: Column(children: rows),
      ),
    );
  }

  /// 破坏性命令的就地二次确认（`/rewind`、`/memory clear`）。
  Widget _buildConfirmRow() {
    final rewind = _pendingConfirm == 'rewind';
    return Container(
      margin: const EdgeInsets.only(bottom: 6),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.danger),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Row(
        children: [
          Expanded(
            child: Text(
              rewind
                  ? '其后的对话将被移除，该轮之后改过的文件也会回退（不可撤销）—— 确认回退？'
                  : '将清空全部长期记忆（不可撤销）。确认吗？',
              style: TextStyle(color: LunacColors.textDim, fontSize: 11),
            ),
          ),
          LunacButton(
            label: '确认',
            tone: LunacButtonTone.danger,
            compact: true,
            onPressed: _confirmPending,
          ),
          const SizedBox(width: 6),
          LunacButton(
            label: '取消',
            compact: true,
            onPressed: () => setState(() => _pendingConfirm = null),
          ),
        ],
      ),
    );
  }
}

/// 历史抽屉的过滤口径（`_buildHistory` 与单测共用）。
///
/// 空查询原样返回；否则逐条用 `textMatches` 判定标题 —— 中文包含、拼音全拼 / 首字母、
/// 英文子序列都由同一份 Rust 口径给出，Dart 这边不再另写一套匹配规则。
/// 抽成顶层函数是为了让单测能直接验证口径，不必启动 `ChatPanel`。
@visibleForTesting
List<ChatHistoryMeta> filterHistoryMeta(
  List<ChatHistoryMeta> meta,
  String query,
) {
  final needle = query.trim();
  if (needle.isEmpty) {
    return meta;
  }
  return [
    for (final session in meta)
      if (textMatches(session.title, needle)) session,
  ];
}

/// 工具输出里的 URL：入队后把预览窗打开；失败不打扰对话流。
void _openUrlFromTool(String url) {
  if (_pushUrlPreview(url) == null) {
    unawaited(openSandboxWindow());
  }
}

/// 三要素的三行（工具卡与出错旁注**共用同一形态**，不写两份）。
List<Widget> _failureLines(FailureHint hint) {
  Widget line(String label, String text) => Padding(
    padding: const EdgeInsets.only(top: 2),
    child: RichText(
      text: TextSpan(
        style: TextStyle(color: LunacColors.danger, fontSize: 11, height: 1.45),
        children: [
          TextSpan(
            text: '$label：',
            style: const TextStyle(fontWeight: FontWeight.w600),
          ),
          TextSpan(text: text),
        ],
      ),
    ),
  );
  return [
    line('哪一步', hint.step),
    line('原因', hint.cause),
    line('下一步', hint.next),
  ];
}

// —— 测试钩子 ——————————————————————————————————————————————————————————————
// `_TaskDrawer` / `_HistorySearchBar` 是私有类，widget 测试没法直接引用；这两个
// 转发函数只做构造，不改变任何行为（`@visibleForTesting` 已经足够约束用途）。

/// 构造一张「本回合改了哪些文件」抽屉（CMD-130B：回合级合并后的那一张）。
@visibleForTesting
Widget debugTurnProcessCollapse({
  required int itemCount,
  required List<Widget> Function() childrenBuilder,
}) => _TurnProcessCollapse(
  itemCount: itemCount,
  childrenBuilder: childrenBuilder,
);

/// 构造一张「本回合改了哪些文件」抽屉（CMD-130B：回合级合并后的那一张）。
@visibleForTesting
Widget debugTurnChangedFilesDrawer({
  int turnIndex = 0,
  required List<TurnChangedFile> files,
  void Function(String path)? onOpenPath,
}) => TurnChangedFilesDrawer(
  turnIndex: turnIndex,
  files: files,
  onOpenPath: onOpenPath,
);

/// 成功写类工具涉及的文件（失败 / 未执行返回空）——内联卡片与改动记录的同一判据。
@visibleForTesting
List<String> debugSuccessfulWritePaths(ChatEntry tool, ChatEntry? result) =>
    successfulWritePaths(tool, result);

/// 构造一条任务抽屉：长标题的压缩行为由 `chat_panel_refactor_test.dart` 盯住。
@visibleForTesting
Widget debugTaskDrawer({
  required String title,
  int thinkingChars = 0,
  bool busy = false,
  int pendingApprovals = 0,
  List<Widget> children = const [],
  bool forceOpen = false,
  Widget? collapsedFooter,
  Widget? explicitSummary,
}) => _TaskDrawer(
  title: title,
  thinkingChars: thinkingChars,
  tools: const [],
  results: const {},
  busy: busy,
  pendingApprovals: pendingApprovals,
  forceOpen: forceOpen,
  collapsedFooter: collapsedFooter,
  explicitSummary: explicitSummary,
  children: children,
);

/// 输入栏右侧的「正在停止…」条（CMD-038）。
///
/// 存在的理由：按下停止到后端真正收口之间有一段真空期（可能正卡在一条命令或一次
/// 读流里）。这一段原先什么都不变，用户以为没点上。转圈 + 文案就是那段等待的凭据。
///
/// CMD-130C：圈不再是 60fps 的 `CircularProgressIndicator` —— 那是个永不停歇的
/// 全帧动画，窗口最小化也照跑，实测把 GPU 顶到 20%。换成 [_SteppedPulse]
/// （3fps 变频 + `RepaintBoundary` 隔离），负载降到 2% 以下，视觉上仍然是「在等」。
class _StoppingIndicator extends StatelessWidget {
  const _StoppingIndicator();

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 8),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          const _SteppedPulse(size: 12),
          const SizedBox(width: 6),
          Text(
            '正在停止…',
            style: TextStyle(color: LunacColors.textDim, fontSize: 12),
          ),
        ],
      ),
    );
  }
}

/// 窗口是否在前台。窗口隐藏 / 最小化时，循环动画一律停 —— 没人在看，却在白烧 GPU
/// （CMD-130C）。
///
/// 用全局 `ValueNotifier` 而不是逐层传参：`SteppedPulse` 埋在抽屉 / 工具卡 / 子代理卡
/// 好几层深处，为一个布尔值打穿四条构造链不值得；`ChatPanel` 是唯一的
/// `WidgetsBindingObserver`，由它写这个值，测试也可以直接翻。
final ValueNotifier<bool> chatWindowVisible = ValueNotifier<bool>(true);

/// 低频步进脉冲（CMD-130C）：替代 60fps 的转圈。
///
/// 为什么不用 `CircularProgressIndicator`：它是一条永不结束的动画，只要挂着就每帧
/// 重绘整块区域 —— 对话流里同时挂三四个（停止条 / 任务条 / 工具卡）时 GPU 常驻高
/// 负载，窗口最小化也不停。这里每 300ms 换一档透明度，`RepaintBoundary` 把重绘
/// 限制在自己这 12px 里。
///
/// [paused] 为 true 时停掉计时器（窗口不可见 / 已销毁），完全不产生新帧。
class SteppedPulse extends StatefulWidget {
  const SteppedPulse({
    super.key,
    this.size = 12,
    this.color,
    this.paused = false,
    this.step = const Duration(milliseconds: 320),
  });

  final double size;
  final Color? color;
  final bool paused;
  final Duration step;

  @override
  State<SteppedPulse> createState() => _SteppedPulseState();
}

class _SteppedPulseState extends State<SteppedPulse> {
  static const List<double> _alphas = <double>[0.30, 0.55, 0.80, 0.55];
  Timer? _timer;
  int _phase = 0;

  @override
  void initState() {
    super.initState();
    chatWindowVisible.addListener(_sync);
    _sync();
  }

  @override
  void didUpdateWidget(covariant SteppedPulse old) {
    super.didUpdateWidget(old);
    if (old.paused != widget.paused || old.step != widget.step) {
      _sync();
    }
  }

  void _sync() {
    _timer?.cancel();
    _timer = null;
    if (widget.paused || !chatWindowVisible.value) {
      return;
    }
    _timer = Timer.periodic(widget.step, (_) {
      if (!mounted) {
        return;
      }
      setState(() => _phase = (_phase + 1) % _alphas.length);
    });
  }

  @override
  void dispose() {
    chatWindowVisible.removeListener(_sync);
    _timer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final color = widget.color ?? LunacColors.textDim;
    return RepaintBoundary(
      child: SizedBox(
        width: widget.size,
        height: widget.size,
        child: Center(
          child: Container(
            width: widget.size * 0.75,
            height: widget.size * 0.75,
            decoration: BoxDecoration(
              shape: BoxShape.circle,
              color: color.withValues(alpha: _alphas[_phase]),
            ),
          ),
        ),
      ),
    );
  }
}

/// 私有别名：面板内部统一叫 `_SteppedPulse`。
typedef _SteppedPulse = SteppedPulse;

/// 这条事件是不是一次压缩回执（CMD-045）。
///
/// 存在的理由只有一个：`_onEvent` 里的持久化分支原本只覆盖「回合收口」和「流式中」，
/// 而空闲时点 `/compact` 收到的 `system/context_compacted` 两者都不满足 ⇒ 卡片只活在
/// 内存里，切会话 / 重启就没了。判据要写在一处，避免两条分支各写一遍再漂移。
@visibleForTesting
bool isCompactionEvent(Map<String, dynamic> event) =>
    event['type'] == 'system' && event['subtype'] == 'context_compacted';

/// `/compact <关注点>` 的参数原样拼回去（多词关注点靠空格连成一句）。
///
/// 单独提出来是因为它有一个容易写错的地方：`/compact` 无参数时必须是 `''`（
/// 协议字段整个不发），而不是一个空格或 `''` 元素拼出来的空串。
@visibleForTesting
String compactionFocus(List<String> args) => args.join(' ').trim();

/// 回合收口时队列该不该自动发下一条（CMD-043 的唯一判据，单测直接盯它）。
///
/// 用户停止 / 暂停的意思是「先别继续」，所以这三种情况一律保留队列：
/// `result{subtype: paused}`、`result{is_error}`、以及本地按过停止键。
@visibleForTesting
bool shouldDequeueAfterTurn({
  required Map<String, dynamic> event,
  bool wasStopping = false,
  bool stopping = false,
}) {
  if (wasStopping || stopping) {
    return false;
  }
  if (event['type'] == 'result' &&
      (event['subtype'] == 'paused' || event['is_error'] == true)) {
    return false;
  }
  return true;
}

/// 任务条标题的取值顺序（CMD-043，`_ChatPanelState.pendingSectionTitle` 的唯一实现）。
///
/// 抽成顶层纯函数：这是「标题从 Todo #1 跳到 Todo #2 且从不闪用户原话」的核心口径，
/// 单测必须能直接盯住它，不必启动 `ChatPanel`（那要有 Rust 桥）。
@visibleForTesting
String sectionTitleFor({
  required String phaseTitle,
  required String? nextTodoTitle,
  required bool busy,
  required String taskTitle,
}) {
  final phase = phaseTitle.trim();
  if (phase.isNotEmpty) {
    return phase;
  }
  final todo = nextTodoTitle?.trim() ?? '';
  if (todo.isNotEmpty) {
    return todo;
  }
  if (busy) {
    return '执行过程';
  }
  return taskTitle.trim().isEmpty ? '过程记录' : taskTitle.trim();
}

/// 解析 `/name args` 的结果（CMD-038：旧的长任务命令已改名成 `/goal`，由测试盯住）。
@visibleForTesting
String? debugSlashCommandName(String text) =>
    _ChatPanelState._parseSlash(text)?.name;

/// 斜杠候选清单的补全文本（`/goal ` 等），用来钉住「旧命令不再出现」。
@visibleForTesting
List<String> get debugSlashCompletions => [
  for (final item in _ChatPanelState._slashItems) item.fill.trim(),
];

/// 全部命令的规范名（CMD-044 的 27 条），用来钉住清单本身。
@visibleForTesting
List<String> get debugSlashCommandNames => [
  for (final item in _ChatPanelState._slashItems) '/${item.name}',
];

/// 别名折算：`/clear` → `new`（未知名字原样返回 null）。
@visibleForTesting
String? debugSlashCanonical(String name) =>
    _ChatPanelState._slashAliasIndex[name.toLowerCase().replaceFirst('/', '')];

/// 某个命令在候选菜单里的分组标题（空串 = 没这条）。
@visibleForTesting
String debugSlashCategory(String name) =>
    _ChatPanelState._slashItemOf(name)?.category ?? '';

/// 构造历史抽屉的搜索条（占位文案 / 清空键的出现条件都在这条链路上）。
@visibleForTesting
Widget debugQueuedCard({
  required List<QueuedChatMessage> items,
  bool busy = true,
  VoidCallback? onClear,
  ValueChanged<QueuedChatMessage>? onSteer,
  ValueChanged<QueuedChatMessage>? onEditBack,
  ValueChanged<QueuedChatMessage>? onCancel,
  VoidCallback? onSendNext,
}) => _QueuedMessagesCard(
  items: items,
  busy: busy,
  paused: !busy,
  onSteer: onSteer ?? (_) {},
  onEditBack: onEditBack ?? (_) {},
  onCancel: onCancel ?? (_) {},
  onClear: onClear ?? () {},
  onSendNext: onSendNext ?? () {},
);

/// 构造用户气泡（CMD-043 ④：正文可拖选，动作按钮不在选区里）。
@visibleForTesting
Widget debugUserBubble({
  required String text,
  VoidCallback? onRewind,
  ValueChanged<String>? onOpenImage,
  List<String> microOrder = const <String>[],
  String microOriginal = '',
}) => _UserBubble(
  text: text,
  onRewind: onRewind,
  onOpenImage: onOpenImage,
  microOrder: microOrder,
  microOriginal: microOriginal,
);

/// 构造最终回答的动作条（CMD-080：左对齐 + 输出 tokens / tok/s / 耗时）。
@visibleForTesting
Widget debugAnswerActions(
  ChatEntry entry, {
  VoidCallback? onFork,
  int fails = 0,
}) => _AnswerActions(entry: entry, onFork: onFork ?? () {}, fails: fails);

/// 构造一张压缩卡片（CMD-045）。
///
/// `_CompactionCard` 是私有类，widget 测试没法直接引用；这个转发只做构造。
@visibleForTesting
Widget debugCompactionCard({
  required CompactionRecord record,
  required bool expanded,
  VoidCallback? onToggle,
}) => _CompactionCard(
  record: record,
  expanded: expanded,
  onToggle: onToggle ?? () {},
);

/// 构造一张专职子代理任务卡（CMD-051）。
///
/// `_SubagentTaskCard` 是私有类；这里只做构造，展开 / 折叠仍由卡片自己的状态决定
/// （`suggestOpen` 是它的初始建议值）。
@visibleForTesting
Widget debugSubagentTaskCard(SubagentRun run, {bool suggestOpen = true}) =>
    _SubagentTaskCard(run: run, suggestOpen: suggestOpen);

/// 构造输入框控制器（CMD-043 ③：长文本走无正则快径）。
@visibleForTesting
TextEditingController debugAttachmentController(String text) =>
    AttachmentTextEditingController(text: text);

/// 构造历史抽屉的搜索条（占位文案 / 清空键的出现条件都在这条链路上）。
@visibleForTesting
Widget debugHistorySearchBar({
  required TextEditingController controller,
  required String query,
  required ValueChanged<String> onChanged,
  required VoidCallback onClear,
}) => _HistorySearchBar(
  controller: controller,
  query: query,
  onChanged: onChanged,
  onClear: onClear,
);

/// CMD-098：并行会话的内存快照（正文 / 草稿 / 附件）。
///
/// 只服务本次进程内的快速切换：真正跨重启的恢复仍以 `chat.db` 里的
/// `ChatHistorySession` 为准。
class _SessionSnapshot {
  const _SessionSnapshot({
    required this.session,
    required this.draft,
    required this.attachments,
  });

  final ChatHistorySession session;
  final String draft;
  final List<String> attachments;
}
