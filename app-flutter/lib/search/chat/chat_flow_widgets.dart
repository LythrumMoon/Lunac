part of '../chat_panel.dart';

/// 纯文本里的「本机路径 / URL」可点击文本（CMD-070B）。
///
/// 思考块 / 工具输出原本只是 `Text`：里面贴的 `C:\ws\a.dart` 看得到、点不开。
/// 这里复用 `parseChatInline` 的同一套路径识别，把 path / url 变成可点 span：
///   · path → [onOpenPath]（由对话面板转进内嵌预览，不走系统默认程序）；
///   · url  → [onOpenUrl]（预览区 URL 标签）。
class _PreviewLinkedText extends StatefulWidget {
  const _PreviewLinkedText({
    required this.text,
    this.style,
    this.onOpenPath,
    this.onOpenUrl,
  });

  final String text;
  final TextStyle? style;
  final void Function(String path)? onOpenPath;
  final void Function(String url)? onOpenUrl;

  @override
  State<_PreviewLinkedText> createState() => _PreviewLinkedTextState();
}

class _PreviewLinkedTextState extends State<_PreviewLinkedText> {
  final List<TapGestureRecognizer> _recognizers = <TapGestureRecognizer>[];

  void _disposeRecognizers() {
    for (final recognizer in _recognizers) {
      recognizer.dispose();
    }
    _recognizers.clear();
  }

  TapGestureRecognizer _tap(void Function() action) {
    final recognizer = TapGestureRecognizer()..onTap = action;
    _recognizers.add(recognizer);
    return recognizer;
  }

  @override
  void dispose() {
    _disposeRecognizers();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    _disposeRecognizers();
    final base =
        widget.style ??
        TextStyle(color: LunacColors.textMuted, fontSize: 12, height: 1.5);
    final tokens = parseChatInline(widget.text);
    final hasLink = tokens.any(
      (token) =>
          token.kind == ChatInlineKind.path ||
          token.kind == ChatInlineKind.filePath ||
          token.kind == ChatInlineKind.url,
    );
    // 没有链接时走单段 `Text`：既省一层 TextSpan，也让 `find.text` / 复制保持原样。
    if (!hasLink) {
      return SelectionArea(child: Text(widget.text, style: base));
    }
    final spans = <InlineSpan>[];
    for (final token in tokens) {
      switch (token.kind) {
        // 反引号包住的文件路径（`filePath`）与裸路径同口径：都是本机文件，都给主色胶囊
        // + 点击进预览区（CMD-124C：`filePath` 漏了分支导致 switch 非穷尽编译失败）。
        case ChatInlineKind.path || ChatInlineKind.filePath:
          final open = widget.onOpenPath;
          spans.add(
            WidgetSpan(
              alignment: PlaceholderAlignment.middle,
              child: Tooltip(
                message: open == null
                    ? '打开 ${token.text}'
                    : '在预览区打开 ${token.text}',
                child: InkWell(
                  borderRadius: BorderRadius.circular(4),
                  onTap: open == null ? null : () => open(token.text),
                  child: Container(
                    constraints: const BoxConstraints(maxWidth: 160),
                    padding: const EdgeInsets.symmetric(
                      horizontal: 4,
                      vertical: 1,
                    ),
                    decoration: BoxDecoration(
                      color: LunacColors.surfaceHover.withValues(alpha: 0.35),
                      border: Border.all(color: LunacColors.border),
                      borderRadius: BorderRadius.circular(4),
                    ),
                    child: Text(
                      token.text,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: base.copyWith(
                        color: LunacColors.accent,
                        fontFamily: 'Consolas',
                        fontFamilyFallback: const ['Courier New', 'monospace'],
                        fontSize: (base.fontSize ?? 12) - 0.5,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          );
        case ChatInlineKind.url:
          final open = widget.onOpenUrl;
          spans.add(
            TextSpan(
              text: token.text,
              style: base.copyWith(
                color: LunacColors.accent,
                decoration: TextDecoration.underline,
                decorationColor: LunacColors.accent,
              ),
              recognizer: open == null ? null : _tap(() => open(token.text)),
            ),
          );
        case ChatInlineKind.code:
          spans.add(
            TextSpan(
              text: token.text,
              style: base.copyWith(
                fontFamily: 'Consolas',
                fontFamilyFallback: const ['Courier New', 'monospace'],
                backgroundColor: LunacColors.surfaceHover.withValues(
                  alpha: 0.28,
                ),
              ),
            ),
          );
        case ChatInlineKind.bold:
          spans.add(
            TextSpan(
              text: token.text,
              style: base.copyWith(fontWeight: FontWeight.w600),
            ),
          );
        case ChatInlineKind.italic:
          spans.add(
            TextSpan(
              text: token.text,
              style: base.copyWith(fontStyle: FontStyle.italic),
            ),
          );
        case ChatInlineKind.text:
          spans.add(TextSpan(text: token.text, style: base));
      }
    }
    return SelectionArea(child: Text.rich(TextSpan(children: spans)));
  }
}

/// 思考块（v1 `.think-block`）：跑的时候展开显示「思考中… (n 字)」，收尾后自动收起成
/// 「思考过程 (n 字)」，点开才看正文 —— 与 v1 的 `<details>` + `dataset.done` 同口径。
class _ThinkingBlock extends StatefulWidget {
  const _ThinkingBlock({
    required this.text,
    required this.streaming,
    this.onOpenPath,
  });

  final String text;

  /// 这一块还在流式增长（只有最后一条思考条目会为真）。
  final bool streaming;

  /// 思考正文里的本机路径：点一下进内嵌预览（CMD-070B）。
  final void Function(String path)? onOpenPath;

  @override
  State<_ThinkingBlock> createState() => _ThinkingBlockState();
}

class _ThinkingBlockState extends State<_ThinkingBlock> {
  /// null = 跟随 [widget.streaming]（运行中展开、收尾后收起）；用户点过就固定住。
  bool? _manualOpen;

  bool get _open => _manualOpen ?? widget.streaming;

  @override
  Widget build(BuildContext context) {
    final count = widget.text.length;
    final label = widget.streaming ? '思考中… ($count 字)' : '思考过程 ($count 字)';
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          InkWell(
            borderRadius: BorderRadius.circular(6),
            onTap: () => setState(() => _manualOpen = !_open),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 3),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(
                    Icons.psychology_outlined,
                    size: 14,
                    color: LunacColors.textMuted,
                  ),
                  const SizedBox(width: 6),
                  Text(
                    label,
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 12,
                    ),
                  ),
                  const SizedBox(width: 4),
                  Icon(
                    _open ? Icons.expand_less : Icons.expand_more,
                    size: 14,
                    color: LunacColors.textMuted,
                  ),
                ],
              ),
            ),
          ),
          if (_open)
            Padding(
              padding: const EdgeInsets.fromLTRB(24, 2, 4, 4),
              child: _PreviewLinkedText(
                text: widget.text,
                onOpenPath: widget.onOpenPath,
                style: TextStyle(
                  color: LunacColors.textMuted,
                  fontSize: 12,
                  height: 1.5,
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// 命令组（v1 `details.cmd-group`）：一段连续工具调用的折叠容器。
///
/// 折叠态只留组头一行「已执行 N 条命令 · M 次失败」；运行中默认展开，回合结束后
/// 自动收起（v1 的 `.flow-folded` 作用在组头上，而不是把工具卡整块藏掉）。
class _ToolGroup extends StatefulWidget {
  const _ToolGroup({
    super.key,
    required this.tools,
    required this.results,
    required this.busy,
    this.foldTiming = 'reply',
    this.userTurns = 0,
    this.onOpenUrl,
    this.onOpenPath,
  });

  final List<ChatEntry> tools;
  final Map<String, ChatEntry> results;

  /// 当前回合是否还在跑（回合结束后自动收起）。
  final bool busy;

  /// 工具输出里的链接：打开内嵌预览区的 URL 标签（由面板注入）。
  final void Function(String url)? onOpenUrl;

  /// 工具输出 / 入参里的本机路径：打开内嵌预览区（CMD-070B）。
  final void Function(String path)? onOpenPath;

  /// `reply` / `nextMessage`（§待办 3-28.17：折叠时机）。
  final String foldTiming;

  /// 对话流里用户条目的数量 —— 「下一条用户消息到达」这个时机的判据。
  final int userTurns;

  @override
  State<_ToolGroup> createState() => _ToolGroupState();
}

class _ToolGroupState extends State<_ToolGroup> {
  late bool _open = _autoOpen;

  /// 用户手动点过之后就尊重用户的选择，不再自动开合。
  bool _manual = false;

  ChatEntry? _resultOf(ChatEntry tool) {
    final id = tool.toolUseId;
    return id == null ? null : widget.results[id];
  }

  /// CMD-079：`AskUserQuestion` 只通过交互卡 / `已回答` 下拉卡出现，工具列表里
  /// 不再重复一行调用 + 结果。
  List<ChatEntry> get _visibleTools => [
    for (final tool in widget.tools)
      if (tool.toolName != 'AskUserQuestion') tool,
  ];

  bool get _anyRunning =>
      _visibleTools.any((tool) => _resultOf(tool) == null) && widget.busy;

  bool get _autoOpen => widget.busy || _anyRunning;

  @override
  void didUpdateWidget(covariant _ToolGroup oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!_manual && !oldWidget.busy && widget.busy) {
      _open = true; // 新的一轮开始：进行中摊开
    } else if (!_manual && oldWidget.busy && !widget.busy) {
      // 回合结束：`reply` 档立刻收起；`nextMessage` 档先留着（等下一条消息到达）。
      _open = widget.foldTiming == 'nextMessage';
    }
    // 「下一条用户消息到达」：那一刻收起（新消息同时会让 busy 变真、上面先把 _open 置真，
    // 所以这条判断必须放在它之后 —— 折叠时机优先于「进行中摊开」）。
    if (!_manual &&
        widget.foldTiming == 'nextMessage' &&
        widget.userTurns > oldWidget.userTurns) {
      _open = false;
    }
  }

  bool _failed(ChatEntry tool) => (_resultOf(tool)?.text ?? '').startsWith('⚠');

  /// 本组里**文件类工具**改过的文件（完整路径，按出现顺序去重）。
  ///
  /// 只认 `Write` / `Edit` / `NotebookEdit` 的精确路径；命令类不冒充（见
  /// `chat_model.dart` 的 `writeToolPathField`）。用户要的就是「这一轮到底动了
  /// 哪些文件」，猜错比不显示更糟。
  List<String> get _changedFiles => changedFilesOf(_visibleTools);

  /// 组头末尾那一段文件文案：一个文件写名字，多个写「已修改 N 个文件」。
  String get _filePart => changedFilesLabel(_changedFiles);

  String get _label {
    final tools = _visibleTools;
    final n = tools.length;
    final other = tools
        .where(
          (tool) => tool.toolName != 'Cmd' && tool.toolName != 'PowerShell',
        )
        .length;
    final fails = tools.where(_failed).length;
    final base = other == 0 ? '已执行 $n 条命令' : '已执行 $n 个工具调用';
    final head = fails > 0 ? '$base · $fails 次失败' : base;
    final files = _filePart;
    return files.isEmpty ? head : '$head · $files';
  }

  @override
  Widget build(BuildContext context) {
    final tools = _visibleTools;
    if (tools.isEmpty) {
      return const SizedBox.shrink();
    }
    final changed = _changedFiles;
    final label = Text(
      _label,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: TextStyle(color: LunacColors.textDim, fontSize: 11),
    );
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 3),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            borderRadius: BorderRadius.circular(6),
            onTap: () => setState(() {
              _open = !_open;
              _manual = true;
            }),
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
              decoration: BoxDecoration(
                color: LunacColors.surfaceHover.withValues(alpha: 0.14),
                borderRadius: BorderRadius.circular(6),
              ),
              child: Row(
                children: [
                  Icon(
                    _open ? Icons.expand_more : Icons.chevron_right,
                    size: 12,
                    color: LunacColors.textMuted,
                  ),
                  const SizedBox(width: 4),
                  Icon(Icons.terminal, size: 12, color: LunacColors.textMuted),
                  const SizedBox(width: 6),
                  Expanded(
                    // 文件多的组只显示「已修改 N 个文件」；完整路径放 tooltip。
                    child: changed.isEmpty
                        ? label
                        : Tooltip(
                            message: changed.join('\n'),
                            waitDuration: const Duration(milliseconds: 400),
                            child: label,
                          ),
                  ),
                ],
              ),
            ),
          ),
          if (_open)
            Container(
              margin: const EdgeInsets.only(top: 3),
              padding: const EdgeInsets.only(left: 8),
              decoration: BoxDecoration(
                border: Border(
                  left: BorderSide(
                    color: LunacColors.text.withValues(alpha: 0.10),
                    width: 2,
                  ),
                ),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  for (final tool in tools)
                    _ToolCard(
                      name: tool.toolName ?? '工具',
                      command: tool.detail ?? '',
                      output: _resultOf(tool)?.text ?? '',
                      running: _resultOf(tool) == null && widget.busy,
                      toolUseId: tool.toolUseId,
                      onOpenUrl: widget.onOpenUrl,
                      onOpenPath: widget.onOpenPath,
                    ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}

/// 工具类别 → 中文（回合信息条的六类，顺序见 `toolCategoryOrder`）。
const Map<String, String> _kCategoryLabels = {
  'create': '创建',
  'edit': '编辑',
  'read': '读取',
  'search': '搜索',
  'web': '网页',
  'command': '命令',
};

/// 每类的计数文案（v1 `turnMetaText` 的「N 个文件 / N 条命令」）。
String _categoryCountText(String category, int count) {
  switch (category) {
    case 'command':
      return '执行 $count 条命令';
    case 'web':
      return '抓取 $count 个网页';
    case 'search':
      // Grep / Glob 是**次数**，不是命中的文件数 —— 不编造文件数（v1 口径的诚实降级）。
      return '搜索 $count 次';
    default:
      return '${_kCategoryLabels[category] ?? category} $count 个文件';
  }
}

/// 全对话统计（对话顶端常驻条用）。
class _SessionStats {
  const _SessionStats({
    required this.durationMs,
    required this.fails,
    required this.created,
    required this.edited,
  });

  final int? durationMs;
  final int fails;
  final int created;
  final int edited;
}

/// 「待办任务大抽屉」（用户 2026-11-20 口径）。
///
/// 一个任务段把**思考过程 / 工具调用 / 命令执行 / 审批**收进同一个可折叠容器：
///   · 默认折叠（思考进行中也不自动摊开，避免整页被过程刷屏）；
///   · 有待审批的命令时强制摊开 —— 用户必须看得到确认入口；
///   · 标题比正文大一号（正文 13 ⇒ 这里 14），点标题开合。
class _TaskDrawer extends StatefulWidget {
  const _TaskDrawer({
    super.key,
    required this.title,
    required this.thinkingChars,
    required this.tools,
    required this.results,
    required this.busy,
    required this.pendingApprovals,
    required this.children,
    this.forceOpen = false,
    this.collapsedFooter,
    this.explicitSummary,
  });

  /// 任务标题：该任务里主要内容的首行概括（不再用「任务 1 / 2」编号）。
  final String title;

  /// 本抽屉里的思考字数（标题摘要用）。
  final int thinkingChars;

  /// 本抽屉里的工具调用（与 `children` 同源，只用于统计）。
  final List<ChatEntry> tools;
  final Map<String, ChatEntry> results;

  /// 当前回合是否还在跑（标题右侧的小进度点）。
  final bool busy;

  /// 待审批指令条数：> 0 时强制摊开。
  final int pendingApprovals;

  /// 抽屉内容（思考块 / 命令组 / 审批卡 / 产出物）。
  final List<Widget> children;

  /// 当前正在跑的任务分节：强制展开，让流式正文在任务条下方可见。
  /// 用户手动点过之后仍以 `_manualOpen` 为准（本字段只在没点过时生效）。
  final bool forceOpen;

  /// **折叠态**显示在任务条正下方的那一小段（= 最新的一条小输出）。
  ///
  /// 为什么要单独一个槽位：折叠时 `children` 整块是收起来的，用户看不到任何进度；
  /// 展开时又必须让每条小输出停在它**原本的时间位置**（不许被抽出来挪到底部）。
  /// 所以「折叠时看最新一条」由这个槽位承担，与 `children` 完全解耦。
  final Widget? collapsedFooter;

  /// 显式小总结（`TaskPhase(done)` 给的文本）。**只在展开态**补在末尾 ——
  /// 它不在 `children` 里（它不是对话流里的一条 entry），同一个字符串不会重复出现两次。
  final Widget? explicitSummary;

  @override
  State<_TaskDrawer> createState() => _TaskDrawerState();
}

class _TaskDrawerState extends State<_TaskDrawer> {
  /// null = 跟随默认（折叠）；用户点过就固定住。
  bool? _manualOpen;

  bool get _open =>
      widget.pendingApprovals > 0 ||
      (widget.forceOpen && _manualOpen == null) ||
      (_manualOpen ?? false);

  int get _fails => widget.tools.where((tool) {
    final id = tool.toolUseId;
    return id != null && (widget.results[id]?.text ?? '').startsWith('⚠');
  }).length;

  /// 只显示内容概括；空内容（只有过程块）才回落到「过程记录」。
  String get _label =>
      widget.title.trim().isEmpty ? '过程记录' : widget.title.trim();

  /// 标题摘要：思考字数 + 六类计数 + 失败 / 待审批（与 `_categoryCountText` 同口径）。
  String get _summary {
    final parts = <String>[];
    if (widget.thinkingChars > 0) {
      parts.add('思考 ${widget.thinkingChars} 字');
    }
    final files = changedFilesOf(widget.tools).length;
    if (files > 0) {
      parts.add('$files 个文件');
    }
    final groups = groupToolsByCategory(widget.tools);
    for (final category in toolCategoryOrder) {
      final items = groups[category];
      if (items == null || items.isEmpty) {
        continue;
      }
      parts.add(_categoryCountText(category, items.length));
    }
    if (_fails > 0) {
      parts.add('$_fails 次失败');
    }
    if (widget.pendingApprovals > 0) {
      parts.add('${widget.pendingApprovals} 个待审批');
    }
    return parts.join(' · ');
  }

  @override
  Widget build(BuildContext context) {
    final summary = _summary;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            borderRadius: BorderRadius.circular(8),
            onTap: () => setState(() => _manualOpen = !_open),
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
              decoration: BoxDecoration(
                color: LunacColors.surfaceHover.withValues(alpha: 0.12),
                border: Border.all(color: LunacColors.divider),
                borderRadius: BorderRadius.circular(8),
              ),
              child: Row(
                children: [
                  Icon(
                    _open ? Icons.expand_more : Icons.chevron_right,
                    size: 14,
                    color: LunacColors.textMuted,
                  ),
                  const SizedBox(width: 4),
                  Icon(
                    Icons.checklist_rtl,
                    size: 14,
                    color: LunacColors.textMuted,
                  ),
                  const SizedBox(width: 6),
                  // 标题必须能压缩：用户提问或 `TaskPhase` 标题可能上百字，窄窗 / 分离窗
                  // 里直接摆 `Text` 会把这一行 Row 撑破（用户 2026-11-22 反馈的溢出）。
                  //
                  // CMD-053：宽度分配改成「Expanded 吃掉全部余量」——
                  // 原先走的是 `Flexible(loose)` + `Spacer`，两者都只按**intrinsic**
                  // 宽度分配，剩下的空间没人要 ⇒ 忙碌小圈被留在中间，右侧空出一大片。
                  // 现在标题（有摘要时连同摘要）包在一个 `Expanded` 里，Busy 小圈作为
                  // Row 的**最后一个**子节点，因此恒在最右端。
                  Expanded(
                    child: summary.isEmpty
                        ? Tooltip(
                            message: _label,
                            waitDuration: const Duration(milliseconds: 500),
                            child: Text(
                              _label,
                              maxLines: 1,
                              softWrap: false,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                color: LunacColors.text,
                                fontSize: 14,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          )
                        : Row(
                            children: [
                              Flexible(
                                flex: 3,
                                child: Tooltip(
                                  message: _label,
                                  waitDuration: const Duration(
                                    milliseconds: 500,
                                  ),
                                  child: Text(
                                    _label,
                                    maxLines: 1,
                                    softWrap: false,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      color: LunacColors.text,
                                      fontSize: 14,
                                      fontWeight: FontWeight.w600,
                                    ),
                                  ),
                                ),
                              ),
                              const SizedBox(width: 8),
                              Expanded(
                                flex: 2,
                                child: Text(
                                  summary,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: TextStyle(
                                    color: LunacColors.textDim,
                                    fontSize: 11.5,
                                  ),
                                ),
                              ),
                            ],
                          ),
                  ),
                  if (widget.busy) ...[
                    const SizedBox(width: 8),
                    SizedBox(
                      width: 10,
                      height: 10,
                      child: CircularProgressIndicator(
                        strokeWidth: 1.5,
                        color: LunacColors.accent,
                      ),
                    ),
                  ],
                ],
              ),
            ),
          ),
          if (_open)
            Container(
              margin: const EdgeInsets.only(top: 4),
              padding: const EdgeInsets.only(left: 8),
              decoration: BoxDecoration(
                border: Border(
                  left: BorderSide(
                    color: LunacColors.text.withValues(alpha: 0.10),
                    width: 2,
                  ),
                ),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                // 展开态：`children` 按**原时间顺序**渲染，一条都不搬动位置。
                // `explicitSummary` 只在这里补一条（它不在 children 里，不会重复）。
                children: [
                  ...widget.children,
                  if (widget.explicitSummary != null) widget.explicitSummary!,
                ],
              ),
            )
          else if (widget.collapsedFooter != null)
            // 折叠态：最新那条小输出挂在任务条正下方，给用户一个「现在到哪了」。
            // 边界与标题条对齐（左右各留 8），让它是「任务的摘要」而不是正文。
            Padding(
              padding: const EdgeInsets.fromLTRB(8, 2, 8, 0),
              child: widget.collapsedFooter!,
            ),
        ],
      ),
    );
  }
}

/// 已完成回合的「执行过程」单行折叠条（CMD-070B）。
///
/// 一个回合真正收口（已有最终输出）后，思考 / 命令 / 子任务不再各占一条任务行，
/// 而是合并成**一行** `执行过程 · N 项`。折叠态严格 `if (_open)`：内部 widget
/// 一棵都不挂载，零次 Markdown 解析、零次布局 —— 长会话里这决定了滚动是否顺滑。
class _TurnProcessCollapse extends StatefulWidget {
  const _TurnProcessCollapse({
    super.key,
    required this.itemCount,
    required this.children,
  });

  /// 这一回合执行过程里的步骤数（折叠行上的 N）。
  final int itemCount;

  /// 执行过程条目（任务抽屉 / 思考 / 命令组），只在展开时挂载。
  final List<Widget> children;

  @override
  State<_TurnProcessCollapse> createState() => _TurnProcessCollapseState();
}

class _TurnProcessCollapseState extends State<_TurnProcessCollapse> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final count = widget.itemCount < 1 ? 1 : widget.itemCount;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            borderRadius: BorderRadius.circular(7),
            onTap: () => setState(() => _open = !_open),
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 5),
              decoration: BoxDecoration(
                color: LunacColors.surfaceHover.withValues(alpha: 0.10),
                border: Border.all(color: LunacColors.divider),
                borderRadius: BorderRadius.circular(7),
              ),
              child: Row(
                children: [
                  Icon(
                    _open ? Icons.expand_more : Icons.chevron_right,
                    size: 14,
                    color: LunacColors.textMuted,
                  ),
                  const SizedBox(width: 4),
                  Icon(Icons.history, size: 13, color: LunacColors.textMuted),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Text(
                      '执行过程 · $count 项',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textDim,
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
          // 零渲染：折叠时内部子树根本不构建、不挂载。
          if (_open)
            Container(
              margin: const EdgeInsets.only(top: 4),
              padding: const EdgeInsets.only(left: 8),
              decoration: BoxDecoration(
                border: Border(
                  left: BorderSide(
                    color: LunacColors.text.withValues(alpha: 0.10),
                    width: 2,
                  ),
                ),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: widget.children,
              ),
            ),
        ],
      ),
    );
  }
}

/// 一组改动文件里的一个文件（已按规范路径去重）。
class TurnChangedFile {
  const TurnChangedFile({
    required this.path,
    required this.relativePath,
    this.added,
    this.removed,
    this.status = 'M',
  });

  /// 完整路径（打开预览用）。
  final String path;

  /// 工作区相对路径（显示用；工作区外退化成完整路径）。
  final String relativePath;

  /// diff 统计；`null` = 拿不到快照（不编数字）。
  final int? added;
  final int? removed;

  /// `M` 改动 / `A` 新增 / `D` 删除。
  final String status;

  String get name => fileBaseName(path);
}

/// 回合级的「本回合改了哪些文件」抽屉（用户 2026-12-05 口径）。
///
/// **为什么按回合收一张**：旧实现是每个工具回执就地铺一张内联卡 —— 同一个文件被
/// 改两次就有两张卡（`harness.rs` 在流里出现两遍），`ValueKey` 也跟着撞。这里改成
/// 整个回合只渲染一张，条目按规范路径合并。
///
/// 位置由调用方决定（现在紧跟该回合的 `执行过程 · N 项` 折叠条）。
class TurnChangedFilesDrawer extends StatefulWidget {
  const TurnChangedFilesDrawer({
    super.key,
    required this.turnIndex,
    required this.files,
    this.onReview,
    this.onOpenPath,
  });

  /// 回合号（只用于生成稳定的测试 / 复用键）。
  final int turnIndex;

  /// 本回合改动过的文件（已去重；调用方负责顺序）。
  final List<TurnChangedFile> files;

  /// 右上角 `Review`：打开预览区里**第一个**改动文件的 diff 标签。
  final VoidCallback? onReview;

  /// 点某一行：打开那个文件的 diff。
  final void Function(String path)? onOpenPath;

  @override
  State<TurnChangedFilesDrawer> createState() => _TurnChangedFilesDrawerState();
}

class _TurnChangedFilesDrawerState extends State<TurnChangedFilesDrawer> {
  bool? _open;

  /// 条目多时默认收起（长回合能一下刷出几十个文件，全铺开会把对话挤没）。
  bool get _isOpen => _open ?? widget.files.length <= 5;

  @override
  Widget build(BuildContext context) {
    final files = widget.files;
    if (files.isEmpty) {
      return const SizedBox.shrink();
    }
    var added = 0;
    var removed = 0;
    var hasStat = false;
    for (final file in files) {
      if (file.added != null || file.removed != null) {
        hasStat = true;
        added += file.added ?? 0;
        removed += file.removed ?? 0;
      }
    }
    return Padding(
      padding: const EdgeInsets.only(top: 3, bottom: 3),
      child: Container(
        decoration: BoxDecoration(
          color: LunacColors.surfaceHover.withValues(alpha: 0.10),
          border: Border.all(color: LunacColors.divider),
          borderRadius: BorderRadius.circular(7),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            InkWell(
              borderRadius: BorderRadius.circular(7),
              onTap: () => setState(() => _open = !_isOpen),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(8, 5, 6, 5),
                child: Row(
                  children: [
                    Icon(
                      _isOpen ? Icons.expand_more : Icons.chevron_right,
                      size: 14,
                      color: LunacColors.textMuted,
                    ),
                    const SizedBox(width: 4),
                    Icon(
                      Icons.description_outlined,
                      size: 13,
                      color: LunacColors.textMuted,
                    ),
                    const SizedBox(width: 6),
                    // Flexible：窄窗里宁可省略也不溢出（表头只有一行，不能撑破）。
                    Flexible(
                      child: Text(
                        '${files.length} files changed',
                        key: ValueKey(
                          'turn-changed-files-count-${widget.turnIndex}',
                        ),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.textDim,
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                    if (hasStat) ...[
                      const SizedBox(width: 8),
                      Text(
                        '+$added',
                        style: TextStyle(
                          color: LunacColors.success,
                          fontSize: 11,
                        ),
                      ),
                      const SizedBox(width: 4),
                      Text(
                        '-$removed',
                        style: TextStyle(
                          color: LunacColors.danger,
                          fontSize: 11,
                        ),
                      ),
                    ],
                    const Spacer(),
                    // 不用 `TextButton`：它会被主题的 minimumSize 顶到几十像素宽，
                    // 窄窗里直接把表头撑破（实测溢出 35px）。
                    InkWell(
                      key: ValueKey(
                        'turn-changed-files-review-${widget.turnIndex}',
                      ),
                      borderRadius: BorderRadius.circular(4),
                      onTap: widget.onReview,
                      child: Padding(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 8,
                          vertical: 3,
                        ),
                        child: Text(
                          'Review',
                          style: TextStyle(
                            color: LunacColors.textDim,
                            fontSize: 11.5,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
            // 零渲染：收起时内部行根本不构建。
            if (_isOpen)
              Padding(
                padding: const EdgeInsets.fromLTRB(8, 0, 6, 5),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (final file in files) _row(file),
                  ],
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _row(TurnChangedFile file) {
    final hasStat = file.added != null || file.removed != null;
    final statusColor = switch (file.status) {
      'A' => LunacColors.success,
      'D' => LunacColors.danger,
      _ => LunacColors.textMuted,
    };
    final dir = _parentDir(file.relativePath);
    return InkWell(
      key: ValueKey('turn-changed-file-${widget.turnIndex}-${file.path}'),
      borderRadius: BorderRadius.circular(4),
      onTap: widget.onOpenPath == null
          ? null
          : () => widget.onOpenPath!(file.path),
      child: Tooltip(
        message: file.path,
        waitDuration: const Duration(milliseconds: 400),
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 2, horizontal: 2),
          child: Row(
            children: [
              Container(
                width: 14,
                height: 14,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: statusColor.withValues(alpha: 0.14),
                  borderRadius: BorderRadius.circular(3),
                ),
                child: Text(
                  file.status,
                  style: TextStyle(
                    color: statusColor,
                    fontSize: 9,
                    fontWeight: FontWeight.w700,
                  ),
                ),
              ),
              const SizedBox(width: 6),
              Text(
                file.name,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  color: LunacColors.text,
                  fontSize: 11.5,
                  fontWeight: FontWeight.w600,
                ),
              ),
              if (dir.isNotEmpty) ...[
                const SizedBox(width: 5),
                Flexible(
                  child: Text(
                    dir,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10,
                    ),
                  ),
                ),
              ],
              const Spacer(),
              if (hasStat) ...[
                Text(
                  '+${file.added ?? 0}',
                  style: TextStyle(color: LunacColors.success, fontSize: 10),
                ),
                const SizedBox(width: 4),
                Text(
                  '-${file.removed ?? 0}',
                  style: TextStyle(color: LunacColors.danger, fontSize: 10),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }

  /// 相对路径的目录部分（显示成弱化的灰色小字）。
  static String _parentDir(String relativePath) {
    final normalized = relativePath.replaceAll('/', r'\');
    final cut = normalized.lastIndexOf(r'\');
    return cut <= 0 ? '' : normalized.substring(0, cut);
  }
}

/// 把一批改动文件按规范路径合并（同一文件只留一行，统计取最后一次）。
///
/// 输入顺序决定输出顺序（先出现的留下位置），`added` / `removed` 取**最新**一份 ——
/// 同一回合里改了两次时，用户要看的是「这一回合最终改了多少」，不是第一跳的数字。
List<TurnChangedFile> mergeTurnChangedFiles(
  List<TurnChangedFile> files, {
  String workspace = '',
}) {
  final index = <String, int>{};
  final out = <TurnChangedFile>[];
  for (final file in files) {
    final key = canonicalFileKey(file.path, workspace);
    if (key.isEmpty) {
      continue;
    }
    final at = index[key];
    if (at == null) {
      index[key] = out.length;
      out.add(file);
      continue;
    }
    final previous = out[at];
    out[at] = TurnChangedFile(
      path: previous.path,
      relativePath: previous.relativePath,
      added: file.added ?? previous.added,
      removed: file.removed ?? previous.removed,
      status: file.status.isEmpty ? previous.status : file.status,
    );
  }
  return out;
}

/// 入队一条 URL 预览标签；返回 null = 入队成功，否则是失败原因。
String? _pushUrlPreview(String url) {
  final uri = Uri.tryParse(url);
  final label = uri == null
      ? '预览: URL'
      : (uri.path.isEmpty ? '预览: ${uri.host}' : '预览: ${uri.host}${uri.path}');
  return pushPreviewTab({'title': label, 'kind': 'url', 'target': url});
}

/// 工具卡（v1 `.tool-card`）：summary = 图标 + 工具名 + 入参 + 状态（执行中 / 成功 /
/// ✗ 工具失败: …）；展开才看完整入参与输出。结果按 `tool_use_id` 并进同一张卡。
class _ToolCard extends StatefulWidget {
  const _ToolCard({
    required this.name,
    required this.command,
    required this.output,
    required this.running,
    this.toolUseId,
    this.onOpenUrl,
    this.onOpenPath,
  });

  final String name;

  /// 工具入参（v2 用紧凑 JSON 代替 v1 的可读参数行）。
  final String command;

  /// 工具输出；错误输出以 `⚠ ` 开头（见 `chat_model.dart` 的 tool_result 处理）。
  final String output;

  final bool running;

  /// 命令类工具（Cmd / PowerShell）的 `tool_use_id`：运行中可下「后台运行 / 停止」指令。
  final String? toolUseId;

  /// 输出里的链接点击 → 内嵌预览区（未注入时退回旧的入队通道）。
  final void Function(String url)? onOpenUrl;

  /// 输出 / 入参里的本机路径点击 → 内嵌预览区（CMD-070B）。
  final void Function(String path)? onOpenPath;

  @override
  State<_ToolCard> createState() => _ToolCardState();
}

class _ToolCardState extends State<_ToolCard> {
  bool _open = false;

  /// 已点过「后台运行 / 停止」：这两个动作不可逆，点完就换成状态文字（v1 同口径）。
  bool _background = false;
  bool _stopped = false;

  /// 终端（v1 xterm 卡的等价物）：可聚焦、逐键把字符经 `tool_control` 灌进子进程 stdin，
  /// 运行中在输出尾部画一个闪烁光标块；输出增长时自动滚到底（用户往上翻时不打断）。
  final FocusNode _termFocus = FocusNode(debugLabel: 'tool-terminal');
  final ScrollController _termScroll = ScrollController();
  Timer? _blink;
  bool _cursorOn = true;
  bool _termFocused = false;

  /// 鼠标按住期间的输出快照（v1 xterm「选中时暂停输出」）。
  String? _frozenOutput;

  static const TextStyle _termBase = TextStyle(
    fontSize: 11,
    height: 1.4,
    fontFamily: 'Consolas',
    fontFamilyFallback: ['Courier New', 'monospace'],
  );

  @override
  void initState() {
    super.initState();
    if (widget.running) {
      _startBlink();
    }
  }

  @override
  void didUpdateWidget(covariant _ToolCard oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.running) {
      _startBlink();
    } else {
      _stopBlink();
    }
    if (oldWidget.output != widget.output) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());
    }
  }

  @override
  void dispose() {
    _stopBlink();
    _termFocus.dispose();
    _termScroll.dispose();
    super.dispose();
  }

  void _startBlink() {
    if (_blink != null) {
      return;
    }
    _blink = Timer.periodic(const Duration(milliseconds: 530), (_) {
      if (mounted) {
        setState(() => _cursorOn = !_cursorOn);
      }
    });
  }

  void _stopBlink() {
    _blink?.cancel();
    _blink = null;
    if (!_cursorOn) {
      _cursorOn = true;
    }
  }

  void _scrollToBottom() {
    if (_frozenOutput != null) {
      // 用户正在拖选：不把视图拽走（v1 xterm 同口径）。
      return;
    }
    if (!_termScroll.hasClients) {
      return;
    }
    final position = _termScroll.position;
    // 只在「本来就贴着底部」时跟着滚，避免用户向上翻看时被拽回。
    if (position.maxScrollExtent - position.pixels < 40) {
      position.jumpTo(position.maxScrollExtent);
    }
  }

  /// 按下 = 冻结当前输出（之后的新输出不再替换文本，选区不会被打断）。
  void _freezeTerminal() {
    if (_frozenOutput != null) {
      return;
    }
    setState(() => _frozenOutput = widget.output);
  }

  /// 松开 = 恢复实时输出，并把视图贴回底部（若本来就贴着底）。
  void _resumeTerminal() {
    if (_frozenOutput == null) {
      return;
    }
    setState(() => _frozenOutput = null);
    WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());
  }

  bool get _failed => widget.output.startsWith('⚠');

  /// 失败三要素（§待办 3-28.4）：认不出具体类别时也给通用三段（工具卡必须可行动）。
  FailureHint? get _hint => _failed
      ? failureHintFor(toolName: widget.name, text: widget.output)
      : null;

  /// 三要素的展示形态：标签加粗、值同色，收起状态下也常显（不用展开才看得到）。
  Widget _failureHintBlock(FailureHint hint) => Padding(
    padding: const EdgeInsets.fromLTRB(10, 0, 10, 7),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: _failureLines(hint),
    ),
  );

  /// 只有命令类工具才有「跑一半可以打断」这回事（agent 侧同判据）。
  ///
  /// CMD-053：`SandboxExec` 与 `Cmd` / `PowerShell` 走的是**同一条** `run_shell` 控制
  /// 通路（控制块按 `tool_use_id` 登记、`tool_control` 按同一个 id 寻址），所以运行中的
  /// 沙箱命令卡也必须露出停止 / 转后台 —— 少这一类，用户只能干等到 30 分钟超时。
  bool get _shell =>
      widget.name == 'Cmd' ||
      widget.name == 'PowerShell' ||
      widget.name == 'SandboxExec';

  bool get _showLive => widget.running && _shell && widget.toolUseId != null;

  /// 运行中的命令卡就是 v1 的 xterm：能键入。
  bool get _interactive => widget.running && _shell && widget.toolUseId != null;

  void _sendControl(String action) {
    final id = widget.toolUseId;
    if (id == null) {
      return;
    }
    sendAgentLine(jsonEncode(toolControlPayload(id, action)));
    setState(() {
      if (action == 'background') {
        _background = true;
      } else if (action == 'stop') {
        _stopped = true;
      }
    });
  }

  /// 逐键输入（v1 xterm 的 `onData`）：键位映射见 `platform/agent.dart` 的
  /// `terminalKeyData`（纯函数，单测覆盖）。
  KeyEventResult _onTermKey(FocusNode node, KeyEvent event) {
    final id = widget.toolUseId;
    if (!_interactive || id == null || event is! KeyDownEvent) {
      return KeyEventResult.ignored;
    }
    final data = terminalKeyData(
      key: event.logicalKey,
      character: event.character,
    );
    if (data == null) {
      return KeyEventResult.ignored;
    }
    sendAgentLine(jsonEncode(toolControlPayload(id, 'stdin', data: data)));
    return KeyEventResult.handled;
  }

  String get _stateText {
    if (widget.running) {
      if (_stopped) {
        return '已停止';
      }
      if (_background) {
        return '已在后台运行';
      }
      return '执行中';
    }
    if (!_failed) {
      return '成功';
    }
    // 失败时**不把原始错误首行贴进标题**（状态码 / JSON 体，`forbidden.md` §禁用 59）：
    // 具体原因与下一步由卡里的三要素给，原文留在展开后的输出里。
    return '✗ 工具失败';
  }

  @override
  Widget build(BuildContext context) {
    final stateColor = _failed
        ? LunacColors.danger
        : (widget.running && _stopped
              ? LunacColors.warning
              : LunacColors.textMuted);
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 3),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(
          color: _failed ? LunacColors.danger : LunacColors.border,
        ),
        borderRadius: BorderRadius.circular(8),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            onTap: () => setState(() => _open = !_open),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
              child: Row(
                children: [
                  Icon(Icons.terminal, size: 13, color: LunacColors.textMuted),
                  const SizedBox(width: 6),
                  Text(
                    widget.name,
                    style: TextStyle(color: LunacColors.text, fontSize: 12),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      widget.command,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 11,
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                  Text(
                    _stateText,
                    style: TextStyle(color: stateColor, fontSize: 11),
                  ),
                  const SizedBox(width: 2),
                  Icon(
                    _open ? Icons.expand_less : Icons.expand_more,
                    size: 14,
                    color: LunacColors.textMuted,
                  ),
                ],
              ),
            ),
          ),
          // 失败三要素（§待办 3-28.4）：收起时也常显，展开只是看原始输出。
          if (_hint != null) _failureHintBlock(_hint!),
          // v1 `.tool-live`：只在命令还在跑时给「后台运行 / 停止」，点完换成状态文字。
          if (_showLive)
            Padding(
              padding: const EdgeInsets.fromLTRB(10, 0, 10, 7),
              child: _background || _stopped
                  ? Text(
                      _background ? '已在后台运行' : '已停止',
                      style: TextStyle(
                        color: _stopped
                            ? LunacColors.warning
                            : LunacColors.textMuted,
                        fontSize: 10.5,
                      ),
                    )
                  : Row(
                      children: [
                        _ToolLiveButton(
                          label: '后台运行',
                          onTap: () => _sendControl('background'),
                        ),
                        const SizedBox(width: 6),
                        _ToolLiveButton(
                          label: '停止',
                          danger: true,
                          onTap: () => _sendControl('stop'),
                        ),
                      ],
                    ),
            ),
          if (_open)
            Padding(
              padding: const EdgeInsets.fromLTRB(10, 0, 10, 8),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (widget.command.isNotEmpty)
                    _mono(widget.command, LunacColors.textDim),
                  if (widget.output.isNotEmpty) ...[
                    const SizedBox(height: 6),
                    // 命令类工具 = v1 的 xterm 卡（深色底 + 等宽）；其它工具仍是普通文本。
                    if (_shell)
                      _terminal(widget.output)
                    else
                      ConstrainedBox(
                        constraints: const BoxConstraints(maxHeight: 220),
                        child: SingleChildScrollView(
                          child: _mono(widget.output, LunacColors.textMuted),
                        ),
                      ),
                  ],
                  // v1 xterm 可键入（经 `tool_control` 的 `stdin`）；键入区就在终端里，
                  // 点击输出区后直接敲键盘，Enter 发送（不再有单独的输入行）。
                ],
              ),
            ),
        ],
      ),
    );
  }

  /// 命令输出区（v1 xterm 卡的视觉等价物：`#0b0b0c` + 等宽 + ANSI 着色）。
  ///
  /// 运行中：可聚焦、逐键 stdin、尾部闪烁光标块、输出增长自动滚到底；
  /// 结束后：可选中复制（`SelectableText`）。
  ///
  /// **鼠标按住时暂停输出**（v1 xterm 的选区行为）：按下瞬间冻结当前文本，松开恢复 ——
  /// 否则新输出会把正在拖选的文字换掉。
  Widget _terminal(String output) {
    final interactive = _interactive;
    final shown = _frozenOutput ?? output;
    final root = ansiSpansToTextSpan(parseAnsi(shown), base: _termBase);
    final Widget body = interactive
        ? Text.rich(
            TextSpan(
              children: [
                root,
                TextSpan(
                  text: _cursorOn ? '▍' : ' ',
                  style: TextStyle(color: LunacColors.accent),
                ),
              ],
            ),
          )
        : SelectableText.rich(root);
    final terminal = Container(
      decoration: BoxDecoration(
        color: LunacColors.terminal,
        border: Border.all(
          color: _termFocused ? LunacColors.accent : LunacColors.border,
        ),
        borderRadius: BorderRadius.circular(6),
      ),
      padding: const EdgeInsets.all(8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          ConstrainedBox(
            constraints: const BoxConstraints(maxHeight: 220),
            child: Listener(
              onPointerDown: (_) => _freezeTerminal(),
              onPointerUp: (_) => _resumeTerminal(),
              onPointerCancel: (_) => _resumeTerminal(),
              child: SingleChildScrollView(
                controller: _termScroll,
                child: Align(alignment: Alignment.topLeft, child: body),
              ),
            ),
          ),
          if (_frozenOutput != null)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(
                '输出已暂停（松开鼠标继续）',
                style: TextStyle(color: LunacColors.warning, fontSize: 9.5),
              ),
            ),
          if (interactive)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(
                _termFocused ? '正在输入…（Enter 发送）' : '点击这里后直接键入（Enter 发送）',
                style: TextStyle(
                  color: _termFocused
                      ? LunacColors.accent
                      : LunacColors.textMuted,
                  fontSize: 9.5,
                ),
              ),
            ),
        ],
      ),
    );
    if (!interactive) {
      return terminal;
    }
    return Focus(
      focusNode: _termFocus,
      onFocusChange: (focused) => setState(() => _termFocused = focused),
      onKeyEvent: _onTermKey,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () => _termFocus.requestFocus(),
        child: terminal,
      ),
    );
  }

  Widget _mono(String text, Color color) {
    return _PreviewLinkedText(
      text: text,
      style: TextStyle(
        color: color,
        fontSize: 11,
        height: 1.45,
        fontFamily: 'Consolas',
        fontFamilyFallback: const ['Courier New', 'monospace'],
      ),
      onOpenUrl: widget.onOpenUrl ?? _openUrlFromTool,
      onOpenPath: widget.onOpenPath,
    );
  }
}

/// 压缩卡片（CMD-045）：一次上下文压缩在对话流里留下的**原地**标记。
///
/// 折叠态只占一行（`上下文已压缩：省略 N 个工具结果，丢弃 M 条早期消息`），展开后按
/// OpenCode 五段依次铺开 —— 目标 / 指令与约束 / 发现 / 已完成与待办 / 相关文件，
/// 再补一段「已沉淀结论」。段是 agent 用 `parse_compaction_sections()` 切好的，
/// 这里**不解析**摘要正文：正文只在五段全缺时兜底整段渲染。
///
/// 两个刻意的决定：
///   · 正文包在 `SelectionArea` 里 —— 摘要里全是路径和命令，用户一定会来复制；
///   · 展开状态由面板持有（`_expandedCompactionSeqs`）而不是本组件自己的 `State` ——
///     面板要靠它决定「现在别自动滚到底」（见 `_scrollToEnd`），私有 State 拿不到。
class _CompactionCard extends StatelessWidget {
  const _CompactionCard({
    required this.record,
    required this.expanded,
    required this.onToggle,
    this.onOpenPath,
  });

  final CompactionRecord record;
  final bool expanded;
  final VoidCallback onToggle;

  /// 摘要正文里的本机路径：点一下进内嵌预览（CMD-070B）。
  final void Function(String path)? onOpenPath;

  @override
  Widget build(BuildContext context) {
    final sections = [
      for (final key in CompactionRecord.sectionOrder)
        if ((record.sections[key] ?? '').trim().isNotEmpty)
          MapEntry(key, record.sections[key]!.trim()),
    ];
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Container(
        decoration: BoxDecoration(
          color: LunacColors.surface,
          border: Border.all(color: LunacColors.border),
          borderRadius: BorderRadius.circular(7),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            InkWell(
              borderRadius: BorderRadius.circular(7),
              onTap: onToggle,
              child: Padding(
                padding: const EdgeInsets.fromLTRB(9, 6, 9, 6),
                child: Row(
                  children: [
                    Icon(Icons.compress, size: 14, color: LunacColors.accent),
                    const SizedBox(width: 6),
                    Expanded(
                      child: Text(
                        record.headline,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.text,
                          fontSize: 12,
                          height: 1.4,
                        ),
                      ),
                    ),
                    if (record.focus.isNotEmpty) ...[
                      const SizedBox(width: 6),
                      Flexible(
                        child: Text(
                          '重点：${record.focus}',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: LunacColors.textMuted,
                            fontSize: 11,
                          ),
                        ),
                      ),
                    ],
                    const SizedBox(width: 6),
                    Text(
                      expanded ? '收起' : '展开',
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 11,
                      ),
                    ),
                    Icon(
                      expanded ? Icons.expand_less : Icons.expand_more,
                      size: 15,
                      color: LunacColors.textMuted,
                    ),
                  ],
                ),
              ),
            ),
            if (expanded)
              Padding(
                padding: const EdgeInsets.fromLTRB(9, 0, 9, 8),
                child: SelectionArea(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      for (final section in sections) ...[
                        _CompactionSection(
                          title:
                              CompactionRecord.sectionTitles[section.key] ??
                              section.key,
                          body: section.value,
                          onOpenPath: onOpenPath,
                        ),
                        const SizedBox(height: 6),
                      ],
                      if (sections.isEmpty && record.summary.trim().isNotEmpty)
                        // 五段全缺（老摘要 / 模型没按格式回）：整段铺开，至少内容在。
                        _CompactionSection(
                          title: '摘要',
                          body: record.summary.trim(),
                          onOpenPath: onOpenPath,
                        ),
                      if (record.conclusions.isNotEmpty) ...[
                        const SizedBox(height: 2),
                        _CompactionSection(
                          title: '已沉淀结论',
                          body: [
                            for (var i = 0; i < record.conclusions.length; i++)
                              '${i + 1}. ${record.conclusions[i]}',
                          ].join('\n'),
                          onOpenPath: onOpenPath,
                        ),
                        const SizedBox(height: 6),
                      ],
                      Text(
                        compactionFooter(record),
                        style: TextStyle(
                          color: LunacColors.textDim,
                          fontSize: 10,
                          height: 1.4,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// 卡片脚注：这些数字**是那次压缩的实测值**，不是「大约压下了一些」。
String compactionFooter(CompactionRecord record) {
  final parts = <String>[
    if (record.elided > 0) '省略 ${record.elided} 个工具结果',
    if (record.dropped > 0) '丢弃 ${record.dropped} 条早期消息',
    if (record.pointersCount > 0) '回注 ${record.pointersCount} 条可重跑调用',
    if (record.conclusions.isNotEmpty) '沉淀 ${record.conclusions.length} 条结论',
  ];
  final when = record.compactedAtMs > 0
      ? formatCompactionTime(record.compactedAtMs)
      : '';
  if (parts.isEmpty) {
    return when.isEmpty ? '这一轮没有可压缩的内容' : '$when · 这一轮没有可压缩的内容';
  }
  final body = parts.join('，');
  return when.isEmpty ? body : '$when · $body';
}

/// 压缩时刻（`yyyy-MM-dd HH:mm`，本地时区）。
String formatCompactionTime(int epochMs) {
  final time = DateTime.fromMillisecondsSinceEpoch(epochMs);
  String two(int value) => value.toString().padLeft(2, '0');
  return '${time.year}-${two(time.month)}-${two(time.day)} '
      '${two(time.hour)}:${two(time.minute)}';
}

/// 压缩卡片里的一段（小标题 + 正文）。
class _CompactionSection extends StatelessWidget {
  const _CompactionSection({
    required this.title,
    required this.body,
    this.onOpenPath,
  });

  final String title;
  final String body;
  final void Function(String path)? onOpenPath;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          title,
          style: TextStyle(
            color: LunacColors.textMuted,
            fontSize: 11,
            fontWeight: FontWeight.w600,
          ),
        ),
        const SizedBox(height: 2),
        RepaintBoundary(
          child: _PreviewLinkedText(
            text: body,
            onOpenPath: onOpenPath,
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 12,
              height: 1.5,
            ),
          ),
        ),
      ],
    );
  }
}

/// 专职子代理任务卡（CMD-051）。
///
/// **为什么给它自己的卡**：`Agent` 原先落在一张通用工具卡里 —— 名字、能力、第几步、
/// 报告都只能从 `detail` 的原始 JSON 里读。这里把一次专职派发画成「挂在主任务下面的一行」：
///   · 左侧 2px 引导条 = 层级（它属于上面那个任务阶段，不是平级的工具）；
///   · 折叠态永远是**一行**（状态点 + 名字胶囊 + 复用标记 + 能力 + 描述 + 进度），
///     窄窗下也不换行：描述 `Expanded` + 省略号，其余都是定宽小件；
///   · 展开态包在 `SelectionArea` 里 —— 专职提示词、工具清单、报告都是要复制的东西。
///
/// 配色一律 `LunacColors.*`，零 emoji（状态用 `Icon` / `CircularProgressIndicator`）。
class _SubagentTaskCard extends StatefulWidget {
  const _SubagentTaskCard({required this.run, required this.suggestOpen});

  final SubagentRun run;

  /// 还在跑 / 失败了就默认展开（用户要看见它在干什么、错在哪）；跑完收起成一行。
  final bool suggestOpen;

  @override
  State<_SubagentTaskCard> createState() => _SubagentTaskCardState();
}

class _SubagentTaskCardState extends State<_SubagentTaskCard> {
  /// null = 跟随 [widget.suggestOpen]；用户点过就固定住（重开卡片不该抢走焦点）。
  bool? _manualOpen;

  /// 展开提示词全文（只在超过 140 字时才可用）。
  bool _promptOpen = false;

  bool get _open => _manualOpen ?? widget.suggestOpen;

  @override
  Widget build(BuildContext context) {
    final run = widget.run;
    // 两层分开（CMD-051R）：外圈是一根**直的** 2px 引导轨（只画左边，不参与圆角），
    // 内层是带圆角的卡片本体。原来把粗左边框画在圆角容器上，圆角会把 2px 的直角
    // 边切出一个豁口 —— 引导轨看起来是碎的。
    return Padding(
      padding: const EdgeInsets.fromLTRB(10, 4, 0, 4),
      child: Container(
        decoration: BoxDecoration(
          border: Border(left: BorderSide(color: LunacColors.border, width: 2)),
        ),
        padding: const EdgeInsets.only(left: 8),
        child: Container(
          decoration: BoxDecoration(
            color: LunacColors.surface,
            border: Border.all(color: LunacColors.border),
            borderRadius: BorderRadius.circular(7),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              InkWell(
                borderRadius: BorderRadius.circular(7),
                onTap: () => setState(() => _manualOpen = !_open),
                child: Padding(
                  padding: const EdgeInsets.fromLTRB(8, 6, 8, 6),
                  child: Row(
                    children: [
                      _statusMark(run),
                      const SizedBox(width: 6),
                      // 名字 / 描述 / 进度三件都会随窗口收窄 —— 三者都是 `Flexible`，
                      // 极窄窗下只会各自省略，不会把这一行撑出边界（200px 下已测）。
                      Flexible(flex: 3, child: _namePill(run)),
                      if (run.reused) ...[
                        const SizedBox(width: 5),
                        Text(
                          '复用',
                          style: TextStyle(
                            color: LunacColors.textMuted,
                            fontSize: 10,
                          ),
                        ),
                      ],
                      const SizedBox(width: 6),
                      Text(
                        run.capabilityLabel,
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 10.5,
                        ),
                      ),
                      if (run.description.trim().isNotEmpty) ...[
                        const SizedBox(width: 6),
                        Flexible(
                          flex: 4,
                          child: Text(
                            run.description.trim(),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: LunacColors.textDim,
                              fontSize: 12,
                            ),
                          ),
                        ),
                      ] else
                        const Spacer(),
                      const SizedBox(width: 6),
                      Flexible(
                        flex: 2,
                        child: Text(
                          _progressText(run),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          textAlign: TextAlign.right,
                          style: TextStyle(
                            color: LunacColors.textMuted,
                            fontSize: 10.5,
                          ),
                        ),
                      ),
                      Icon(
                        _open ? Icons.expand_less : Icons.expand_more,
                        size: 15,
                        color: LunacColors.textMuted,
                      ),
                    ],
                  ),
                ),
              ),
              if (_open)
                Padding(
                  padding: const EdgeInsets.fromLTRB(8, 0, 8, 8),
                  child: SelectionArea(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        if (run.customPrompt.trim().isNotEmpty)
                          _promptSection(run.customPrompt.trim()),
                        if (run.allowedTools.isNotEmpty)
                          _toolsSection(run.allowedTools),
                        if (run.steps.isNotEmpty) _stepsSection(run.steps),
                        if (run.error.trim().isNotEmpty)
                          _block('失败原因', run.error.trim()),
                        if (run.report.trim().isNotEmpty)
                          _reportSection(run.report.trim()),
                      ],
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }

  /// 状态标记：跑着是细转圈，其余三态各一个确定性的字（不带颜文字 / emoji）。
  Widget _statusMark(SubagentRun run) {
    if (run.running) {
      return SizedBox(
        width: 12,
        height: 12,
        child: CircularProgressIndicator(
          strokeWidth: 1.5,
          color: LunacColors.accent,
        ),
      );
    }
    if (run.error.trim().isNotEmpty) {
      return Icon(Icons.close, size: 13, color: LunacColors.danger);
    }
    if (run.partial) {
      return Icon(Icons.error_outline, size: 13, color: LunacColors.textDim);
    }
    return Icon(Icons.check, size: 13, color: LunacColors.success);
  }

  Widget _namePill(SubagentRun run) {
    return Container(
      constraints: const BoxConstraints(maxWidth: 180),
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
      decoration: BoxDecoration(
        color: LunacColors.surfaceHover,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(4),
      ),
      child: Text(
        run.displayName,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: TextStyle(
          color: LunacColors.text,
          fontSize: 11.5,
          fontWeight: FontWeight.w600,
        ),
      ),
    );
  }

  /// 右侧实时进度：跑着给「第 N 步 · 工具」，结束给秒数。
  String _progressText(SubagentRun run) {
    if (run.running) {
      if (run.steps.isEmpty) {
        return '在跑';
      }
      return run.steps.last;
    }
    if (run.elapsedMs <= 0) {
      return run.partial ? '部分完成' : '已完成';
    }
    return '${(run.elapsedMs / 1000).toStringAsFixed(1)}s';
  }

  Widget _block(String title, String body) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            title,
            style: TextStyle(
              color: LunacColors.textMuted,
              fontSize: 11,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 2),
          Text(
            body,
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 12,
              height: 1.5,
            ),
          ),
        ],
      ),
    );
  }

  /// 专职提示词：默认 2 行预览，超过 140 字才给「展开全文 / 收起」。
  Widget _promptSection(String prompt) {
    final long = prompt.characters.length > 140;
    final open = _promptOpen;
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Text(
                '专职提示词',
                style: TextStyle(
                  color: LunacColors.textMuted,
                  fontSize: 11,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const Spacer(),
              if (long)
                InkWell(
                  onTap: () => setState(() => _promptOpen = !_promptOpen),
                  child: Text(
                    open ? '收起' : '展开全文',
                    style: TextStyle(color: LunacColors.accent, fontSize: 10.5),
                  ),
                ),
            ],
          ),
          const SizedBox(height: 2),
          Text(
            prompt,
            maxLines: long && !open ? 2 : null,
            overflow: long && !open ? TextOverflow.ellipsis : null,
            style: TextStyle(
              color: LunacColors.textDim,
              fontSize: 11.5,
              height: 1.5,
            ),
          ),
        ],
      ),
    );
  }

  Widget _toolsSection(List<String> tools) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            '允许工具',
            style: TextStyle(
              color: LunacColors.textMuted,
              fontSize: 11,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 3),
          Wrap(
            spacing: 4,
            runSpacing: 4,
            children: [
              for (final tool in tools)
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 5,
                    vertical: 1,
                  ),
                  decoration: BoxDecoration(
                    color: LunacColors.surfaceHover,
                    border: Border.all(color: LunacColors.border),
                    borderRadius: BorderRadius.circular(4),
                  ),
                  child: Text(
                    tool,
                    style: TextStyle(
                      color: LunacColors.textDim,
                      fontSize: 10.5,
                    ),
                  ),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _stepsSection(List<String> steps) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            '执行步骤',
            style: TextStyle(
              color: LunacColors.textMuted,
              fontSize: 11,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 2),
          for (final step in steps)
            Padding(
              padding: const EdgeInsets.only(top: 1),
              child: Text(
                step,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(color: LunacColors.textDim, fontSize: 11),
              ),
            ),
        ],
      ),
    );
  }

  Widget _reportSection(String report) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          '汇报结果',
          style: TextStyle(
            color: LunacColors.textMuted,
            fontSize: 11,
            fontWeight: FontWeight.w600,
          ),
        ),
        const SizedBox(height: 2),
        RepaintBoundary(
          child: ChatMarkdownView(
            text: report,
            baseStyle: TextStyle(
              color: LunacColors.text,
              fontSize: 12,
              height: 1.5,
            ),
          ),
        ),
      ],
    );
  }
}

/// v1 `.tool-live-btn`：工具卡里的小指令按钮（后台运行 / 停止）。
class _ToolLiveButton extends StatelessWidget {
  const _ToolLiveButton({
    required this.label,
    required this.onTap,
    this.danger = false,
  });

  final String label;
  final VoidCallback onTap;
  final bool danger;

  @override
  Widget build(BuildContext context) {
    return InkWell(
      borderRadius: BorderRadius.circular(5),
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
        decoration: BoxDecoration(
          color: LunacColors.surfaceHover.withValues(alpha: 0.5),
          border: Border.all(
            color: danger
                ? LunacColors.danger.withValues(alpha: 0.5)
                : LunacColors.border,
          ),
          borderRadius: BorderRadius.circular(5),
        ),
        child: Text(
          label,
          style: TextStyle(
            color: danger ? LunacColors.danger : LunacColors.textDim,
            fontSize: 10.5,
          ),
        ),
      ),
    );
  }
}
