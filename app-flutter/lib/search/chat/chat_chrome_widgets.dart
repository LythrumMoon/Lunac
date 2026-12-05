part of '../chat_panel.dart';

/// 附件路径是不是图片（输入框缩略图 / 用户气泡缩略图共用）。
///
/// 只按扩展名判断：不读文件头、不建临时文件 —— 气泡每次重建都读盘代价太大，
/// 而且扩展名与 Windows 资源管理器 / 预览区的判断口径一致。
bool chatAttachmentIsImage(String path) {
  final lower = path.trim().toLowerCase();
  for (final ext in const [
    '.png',
    '.jpg',
    '.jpeg',
    '.gif',
    '.bmp',
    '.webp',
    '.ico',
    '.tif',
    '.tiff',
  ]) {
    if (lower.endsWith(ext)) {
      return true;
    }
  }
  return false;
}

/// 一段已展开正文里的图片附件路径（按出现顺序去重）。
List<String> chatImagePathsIn(String text) {
  final seen = <String>{};
  final out = <String>[];
  for (final segment in splitAttachments(text)) {
    final path = segment.path;
    if (path == null || !chatAttachmentIsImage(path)) {
      continue;
    }
    if (seen.add(path.toLowerCase())) {
      out.add(path);
    }
  }
  return out;
}

/// 图片附件缩略图（Cmd-080：输入框 48px 圆角方块 + 右上角移除徽标；
/// 用户气泡里同一件控件只去掉移除徽标）。
class _ChatImageThumb extends StatelessWidget {
  const _ChatImageThumb({
    super.key,
    required this.path,
    this.onTap,
    this.onRemove,
  });

  final String path;
  final VoidCallback? onTap;
  final VoidCallback? onRemove;

  static const double size = 48;

  @override
  Widget build(BuildContext context) {
    final thumb = Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(8),
      ),
      clipBehavior: Clip.antiAlias,
      child: Image.file(
        File(path),
        fit: BoxFit.cover,
        errorBuilder: (context, error, stackTrace) => Center(
          child: Icon(
            Icons.image_outlined,
            size: size * 0.42,
            color: LunacColors.textMuted,
          ),
        ),
      ),
    );
    return Tooltip(
      message: path,
      child: SizedBox(
        width: size + (onRemove == null ? 0 : 6),
        height: size + (onRemove == null ? 0 : 6),
        child: Stack(
          clipBehavior: Clip.none,
          children: [
            Positioned(
              left: 0,
              top: 0,
              child: InkWell(
                borderRadius: BorderRadius.circular(8),
                onTap: onTap,
                child: thumb,
              ),
            ),
            if (onRemove != null)
              Positioned(
                right: 0,
                top: 0,
                child: Tooltip(
                  message: '移除附件',
                  child: InkWell(
                    borderRadius: BorderRadius.circular(999),
                    onTap: onRemove,
                    child: Container(
                      width: 16,
                      height: 16,
                      decoration: BoxDecoration(
                        color: LunacColors.background,
                        shape: BoxShape.circle,
                        border: Border.all(color: LunacColors.border),
                      ),
                      child: Icon(
                        Icons.close,
                        size: 11,
                        color: LunacColors.textDim,
                      ),
                    ),
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// 斜杠命令候选的一条（CMD-044：带别名与分组）。
class _SlashItem {
  const _SlashItem(
    this.fill,
    this.name,
    this.description, {
    this.aliases = const [],
    this.category = '',
  });

  /// 采纳后填入输入框的内容（`/memory ` 带尾空格，方便接着补 `clear`）。
  final String fill;

  /// 命令名（**不含**斜杠，小写）。
  final String name;
  final String description;

  /// 同义写法（同样不含斜杠）。`_parseSlash` 会把它们折算成 [name]。
  final List<String> aliases;

  /// 候选菜单里的分组标题（会话与上下文 / 运行开关 / …）。
  final String category;

  /// 这个名字是否命中 [query]：命令名、任一别名、中文描述都算。
  bool matches(String query) {
    if (query.isEmpty) {
      return true;
    }
    if (name.contains(query) || description.contains(query)) {
      return true;
    }
    for (final alias in aliases) {
      if (alias.contains(query)) {
        return true;
      }
    }
    return false;
  }
}

/// 输入框控制器：把 `[[file:…]]` 渲染成可见胶囊（§待办 3-28.18）。
///
/// 内部文本仍是占位符（插入 / 删除 / 移动都按普通文字处理），只改**显示**。
/// IME 组字区间存在时退回默认实现，避免中文输入被拆坏。
class AttachmentTextEditingController extends TextEditingController {
  AttachmentTextEditingController({super.text});

  static final RegExp _tokenPattern = RegExp(r'\[\[file:([^\]]+)\]\]');

  @override
  TextSpan buildTextSpan({
    required BuildContext context,
    TextStyle? style,
    required bool withComposing,
  }) {
    // 长文打字卡顿的主因之一（CMD-043）：每敲一个字都要为整段文本跑一遍正则，
    // 再拼一串子 `TextSpan`。普通正文（绝大多数按键）根本没有占位符 ⇒ 直接返回
    // 叶子 span：零正则扫描、零子 span 数组。
    final text = this.text;
    if (!text.contains('[[file:')) {
      if (!value.isComposingRangeValid || !withComposing) {
        return TextSpan(style: style, text: text);
      }
      return super.buildTextSpan(
        context: context,
        style: style,
        withComposing: withComposing,
      );
    }
    if (!value.isComposingRangeValid || !withComposing) {
      final spans = <InlineSpan>[];
      var cursor = 0;
      for (final match in _tokenPattern.allMatches(text)) {
        if (match.start > cursor) {
          spans.add(TextSpan(text: text.substring(cursor, match.start)));
        }
        spans.add(
          TextSpan(
            text: ' ${attachmentName(match.group(1)!)} ',
            style: TextStyle(
              color: LunacColors.accent,
              backgroundColor: LunacColors.accent.withValues(alpha: 0.14),
              fontWeight: FontWeight.w600,
            ),
          ),
        );
        cursor = match.end;
      }
      if (cursor < text.length) {
        spans.add(TextSpan(text: text.substring(cursor)));
      }
      return TextSpan(style: style, children: spans);
    }
    return super.buildTextSpan(
      context: context,
      style: style,
      withComposing: withComposing,
    );
  }
}

/// 用户气泡正文：`[Attached file] "path"` 在**原位**渲染成文件胶囊。
class _AttachmentAwareText extends StatelessWidget {
  const _AttachmentAwareText({required this.text, required this.style});

  final String text;
  final TextStyle style;

  @override
  Widget build(BuildContext context) {
    final segments = splitAttachments(text);
    if (segments.every((segment) => !segment.isFile)) {
      return Text(text, style: style);
    }
    final spans = <InlineSpan>[];
    for (final segment in segments) {
      if (!segment.isFile) {
        if (segment.text.isNotEmpty) {
          spans.add(TextSpan(text: segment.text));
        }
        continue;
      }
      final path = segment.path!;
      // 图片附件由气泡顶部的大缩略图展示；正文里不再重复一颗小胶囊。
      if (chatAttachmentIsImage(path)) {
        continue;
      }
      spans.add(
        WidgetSpan(
          alignment: PlaceholderAlignment.middle,
          child: Tooltip(
            message: path,
            child: Container(
              margin: const EdgeInsets.symmetric(horizontal: 2),
              padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
              decoration: BoxDecoration(
                color: LunacColors.accent.withValues(alpha: 0.14),
                borderRadius: BorderRadius.circular(999),
                border: Border.all(
                  color: LunacColors.accent.withValues(alpha: 0.25),
                ),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(
                    Icons.insert_drive_file_outlined,
                    size: 11,
                    color: LunacColors.accent,
                  ),
                  const SizedBox(width: 3),
                  Text(
                    attachmentName(path),
                    style: TextStyle(
                      color: LunacColors.accent,
                      fontSize: 11,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      );
    }
    return Text.rich(TextSpan(style: style, children: spans));
  }
}

/// 用户气泡（v1 `.chat-msg-user`）：左留 1/6 空档、其余满宽；悬浮时右下角出现复制。
class _UserBubble extends StatefulWidget {
  const _UserBubble({
    required this.text,
    this.onRewind,
    this.onRetry,
    this.onOpenImage,
    this.armed = false,
    this.microOrder = const <String>[],
    this.microOriginal = '',
  });

  final String text;

  /// 「回退到此处」：第一次点只上膛（`armed=true` 显示确认），第二次才执行。
  final VoidCallback? onRewind;

  /// 「重试」：把对话回退到这条提问并原样重发（**不动磁盘文件**）。
  final VoidCallback? onRetry;

  /// 点图片缩略图：把原图送到左侧预览区（null = 不可点，测试里的纯文本气泡）。
  final ValueChanged<String>? onOpenImage;

  /// 回退已上膛：动作条常驻并显示红色「确认回退」。
  final bool armed;

  /// 微工单派发（CMD-127A）的清单项；非空 ⇒ 这条气泡换成「只显示清单」的形态。
  ///
  /// 用户 2026-12-05 口径：微工单的提示词是内部产物，一般在对话里**不提示给用户**，
  /// 只列最后发给模型的清单；[text] 里那段完整提示词因此不上屏。
  final List<String> microOrder;

  /// 用户原始输入（未经格式化的原话），只在悬浮浮窗里出现。
  final String microOriginal;

  @override
  State<_UserBubble> createState() => _UserBubbleState();
}

class _UserBubbleState extends State<_UserBubble> {
  bool _hovering = false;

  /// 悬浮浮窗的锚点（挂在气泡左上角，浮窗往下展开）。
  final LayerLink _link = LayerLink();
  OverlayEntry? _originalEntry;

  bool get _isMicro => widget.microOrder.isNotEmpty;

  @override
  void dispose() {
    _hideOriginal();
    super.dispose();
  }

  /// 弹出「原始消息」浮窗（微工单气泡专用）。
  ///
  /// 用 `Overlay` 而不是就地展开：浮窗不能改变对话流高度 —— 一改高度，列表视口
  /// 就会重排、滚动位置跟着抖（见 `test/chat_viewport_test.dart` 的约定）。
  void _showOriginal() {
    if (_originalEntry != null || !_isMicro) {
      return;
    }
    final overlay = Overlay.maybeOf(context);
    if (overlay == null) {
      return;
    }
    final raw = stripImageAttachments(widget.microOriginal);
    if (raw.isEmpty) {
      return;
    }
    final entry = OverlayEntry(
      builder: (BuildContext _) => Positioned(
        width: 420,
        child: CompositedTransformFollower(
          link: _link,
          showWhenUnlinked: false,
          targetAnchor: Alignment.topLeft,
          followerAnchor: Alignment.bottomLeft,
          offset: const Offset(0, -6),
          child: Material(
            color: Colors.transparent,
            child: Container(
              key: const ValueKey('user-bubble-original-popup'),
              constraints: const BoxConstraints(maxHeight: 320),
              padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
              decoration: BoxDecoration(
                color: LunacColors.surfaceRaised,
                borderRadius: BorderRadius.circular(8),
                border: Border.all(color: LunacColors.border),
                boxShadow: const <BoxShadow>[
                  BoxShadow(color: Color(0x40000000), blurRadius: 12),
                ],
              ),
              child: SingleChildScrollView(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Text(
                      '原始消息',
                      style: TextStyle(
                        fontSize: 11,
                        fontWeight: FontWeight.w600,
                        color: LunacColors.textMuted,
                      ),
                    ),
                    const SizedBox(height: 4),
                    SelectionArea(
                      child: Text(
                        raw,
                        style: TextStyle(
                          fontSize: 12.5,
                          height: 1.45,
                          color: LunacColors.text,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
    _originalEntry = entry;
    overlay.insert(entry);
  }

  void _hideOriginal() {
    _originalEntry?.remove();
    _originalEntry = null;
  }

  /// 微工单气泡的正文：**只列清单**，不摊开下发给模型的那段提示词。
  Widget _microOrderBody() {
    return Column(
      key: const ValueKey('user-bubble-micro-order'),
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        Text(
          '微工单 · ${widget.microOrder.length} 项',
          style: TextStyle(
            fontSize: 11,
            fontWeight: FontWeight.w600,
            color: LunacColors.textMuted,
          ),
        ),
        const SizedBox(height: 4),
        for (var i = 0; i < widget.microOrder.length; i++)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 1.5),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                SizedBox(
                  width: 18,
                  child: Text(
                    '${i + 1}.',
                    style: TextStyle(
                      fontSize: 12.5,
                      color: LunacColors.textMuted,
                    ),
                  ),
                ),
                Expanded(
                  child: Text(
                    widget.microOrder[i],
                    style: TextStyle(
                      fontSize: 12.5,
                      height: 1.45,
                      color: LunacColors.text,
                    ),
                  ),
                ),
              ],
            ),
          ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    return FractionallySizedBox(
      widthFactor: 5 / 6,
      alignment: Alignment.centerRight,
      child: CompositedTransformTarget(
        link: _link,
        child: MouseRegion(
          onEnter: (_) {
            setState(() => _hovering = true);
            // 微工单气泡：悬浮在清单上，浮窗里给出用户原话（含图片时已剔掉）。
            _showOriginal();
          },
          onExit: (_) {
            setState(() => _hovering = false);
            _hideOriginal();
          },
          child: Container(
            margin: const EdgeInsets.symmetric(vertical: 6),
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
            decoration: BoxDecoration(
              color: LunacColors.accent.withValues(alpha: 0.08),
              border: Border.all(
                color: LunacColors.accent.withValues(alpha: 0.15),
              ),
              borderRadius: BorderRadius.circular(10),
            ),
            child: Stack(
            children: [
              Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  // 微工单气泡不铺图片缩略图：图片本身在输入时就已展示过，
                  // 这里再铺一次只会把清单挤下去（用户 2026-12-05 口径）。
                  if (!_isMicro && chatImagePathsIn(widget.text).isNotEmpty) ...[
                    Wrap(
                      spacing: 6,
                      runSpacing: 6,
                      children: [
                        for (final path in chatImagePathsIn(widget.text))
                          _ChatImageThumb(
                            key: ValueKey('chat-bubble-image-$path'),
                            path: path,
                            onTap: widget.onOpenImage == null
                                ? null
                                : () => widget.onOpenImage!(path),
                          ),
                      ],
                    ),
                    const SizedBox(height: 6),
                  ],
                  if (_isMicro)
                    _microOrderBody()
                  else
                    // 用户可以鼠标拖选自己这条提问里的任意一段并复制（CMD-043）：
                    // `SelectionArea` 只包正文，动作按钮留在外面 —— 包进去按钮就选不中了。
                    SelectionArea(
                      child: _AttachmentAwareText(
                        text: widget.text,
                        style: TextStyle(
                          color: LunacColors.text,
                          fontSize: 13,
                          height: 1.5,
                        ),
                      ),
                    ),
                ],
              ),
              if (_hovering || widget.armed)
                Positioned(
                  right: 0,
                  bottom: 0,
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      if (widget.onRewind != null)
                        widget.armed
                            ? Tooltip(
                                message: '再点一次确认回退（对话与该轮之后改过的文件一起回退）',
                                child: InkWell(
                                  borderRadius: BorderRadius.circular(4),
                                  onTap: widget.onRewind,
                                  child: Container(
                                    padding: const EdgeInsets.symmetric(
                                      horizontal: 6,
                                      vertical: 2,
                                    ),
                                    decoration: BoxDecoration(
                                      border: Border.all(
                                        color: LunacColors.danger.withValues(
                                          alpha: 0.5,
                                        ),
                                      ),
                                      borderRadius: BorderRadius.circular(4),
                                    ),
                                    child: Text(
                                      '确认回退',
                                      style: TextStyle(
                                        color: LunacColors.danger,
                                        fontSize: 10,
                                      ),
                                    ),
                                  ),
                                ),
                              )
                            : _BubbleIconButton(
                                tooltip: '回退到此处（移除其后消息，仅回退对话）',
                                icon: Icons.undo,
                                onTap: widget.onRewind!,
                              ),
                      if (widget.onRetry != null)
                        _BubbleIconButton(
                          // 用户 2026-12-05 口径：重试**不再**回退工作区文件，只把这句话
                          // 重新发一次。写成「回退」会让人以为改过的文件也会被还原。
                          tooltip: '重试此对话并重新发送（不改动工作区文件）',
                          icon: Icons.refresh,
                          onTap: widget.onRetry!,
                        ),
                      // 微工单气泡上「复制」给的是清单，不是那段内部提示词。
                      _CopyButton(
                        text: _isMicro ? widget.microOrder.join('\n') : widget.text,
                        size: 18,
                      ),
                    ],
                  ),
                ),
            ],
          ),
        ),
      ),
      ),
    );
  }
}

/// 气泡动作条上的一枚小图标键（v1 `.msg-actions`）。
class _BubbleIconButton extends StatelessWidget {
  const _BubbleIconButton({
    required this.tooltip,
    required this.icon,
    required this.onTap,
  });

  final String tooltip;
  final IconData icon;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Tooltip(
      message: tooltip,
      child: InkWell(
        borderRadius: BorderRadius.circular(4),
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.all(3),
          child: Icon(icon, size: 14, color: LunacColors.textMuted),
        ),
      ),
    );
  }
}

/// 出错旁注（§待办 3-28.4 + `forbidden.md` §禁用 59）：
///
/// 能归类的失败显示三要素，**原始错误（状态码 / URL / JSON 体）默认收起** ——
/// 它只在本机可见，点开才显示；认不出类别时原样显示那句话（不硬套模板）。
class _ErrorReport extends StatefulWidget {
  const _ErrorReport({required this.text});

  final String text;

  @override
  State<_ErrorReport> createState() => _ErrorReportState();
}

class _ErrorReportState extends State<_ErrorReport> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final hint = failureHintFor(
      toolName: '',
      text: widget.text,
      genericFallback: false,
    );
    if (hint == null) {
      return Padding(
        padding: const EdgeInsets.symmetric(vertical: 6),
        child: Text(
          widget.text,
          style: TextStyle(
            color: LunacColors.danger,
            fontSize: 12,
            height: 1.5,
          ),
        ),
      );
    }
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 6),
      child: Container(
        padding: const EdgeInsets.all(10),
        decoration: BoxDecoration(
          color: LunacColors.background,
          border: Border.all(color: LunacColors.danger),
          borderRadius: BorderRadius.circular(8),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            ..._failureLines(hint),
            const SizedBox(height: 6),
            InkWell(
              onTap: () => setState(() => _open = !_open),
              child: Text(
                _open ? '收起原始信息' : '查看原始信息（只在本机显示）',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
              ),
            ),
            if (_open)
              Padding(
                padding: const EdgeInsets.only(top: 4),
                child: SelectableText(
                  widget.text,
                  style: TextStyle(
                    color: LunacColors.textDim,
                    fontSize: 11,
                    height: 1.4,
                    fontFamily: 'Consolas',
                    fontFamilyFallback: const ['Courier New', 'monospace'],
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// 上下文水位条（§待办 3-28.8）：常显「当前上下文占预算多少」。
///
/// 数值全部是**实测**：预算与两档阈值来自 `system/init`（agent 的
/// `max_context_tokens` / `ELIDE_RATIO` / `DROP_RATIO`），当前体积来自
/// `usage_delta` 的 `in + read + create`。不估算、不发额外请求。
///
/// `level == none`（老 agent 没上报预算 / 本会话还没发过请求）时**不占位** ——
/// 画一根没有数据的条比不画更糟。
class _ContextWaterBar extends StatelessWidget {
  const _ContextWaterBar({
    required this.level,
    required this.ratio,
    required this.tokens,
    required this.limit,
    required this.elideRatio,
    required this.dropRatio,
  });

  final ContextLevel level;
  final double? ratio;
  final int tokens;
  final int limit;
  final double elideRatio;
  final double dropRatio;

  @override
  Widget build(BuildContext context) {
    if (level == ContextLevel.none || ratio == null) {
      return const SizedBox.shrink();
    }
    final percent = (ratio! * 100).floor();
    final color = level == ContextLevel.drop
        ? LunacColors.danger
        : (level == ContextLevel.elide || level == ContextLevel.watch
              ? LunacColors.warning
              : LunacColors.success);
    final hint = switch (level) {
      ContextLevel.drop =>
        '已过丢弃水位（${(dropRatio * 100).round()}%）：下一次请求会把旧消息换成摘要，前缀缓存整段作废',
      ContextLevel.elide =>
        '已过瘦身水位（${(elideRatio * 100).round()}%）：下一次请求可能压缩，会改写前缀缓存',
      ContextLevel.watch => '接近压缩水位：下一次可能压缩，会改写前缀缓存',
      _ => '离瘦身水位（${(elideRatio * 100).round()}%）还有余量',
    };
    final label = '上下文 $percent%';
    return Tooltip(
      message:
          '$hint\n'
          '实测 $tokens / $limit tokens（drop=${(dropRatio * 100).round()}% · '
          'elide=${(elideRatio * 100).round()}%）',
      waitDuration: const Duration(milliseconds: 400),
      child: Padding(
        padding: const EdgeInsets.only(left: 8),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(label, style: TextStyle(color: color, fontSize: 11)),
            const SizedBox(width: 6),
            // 40×4 的细条：宽度就是水位，不加过渡动画（每 500ms 一跳已经够平滑）。
            SizedBox(
              width: 40,
              height: 4,
              child: ClipRRect(
                borderRadius: BorderRadius.circular(2),
                child: LinearProgressIndicator(
                  value: ratio,
                  minHeight: 4,
                  backgroundColor: LunacColors.border,
                  valueColor: AlwaysStoppedAnimation<Color>(color),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// 「从此分叉」图标按钮（§待办 3-28.6）：把到这条回答为止的正文复制成一条新会话。
///
/// 与「回退到此处」相邻但语义相反 —— 回退销毁后面的内容，分叉保留原会话。
class _ForkButton extends StatelessWidget {
  const _ForkButton({required this.onTap});

  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return IconButton(
      tooltip: '从此分叉（原会话保持不变）',
      icon: const Icon(Icons.call_split, size: 13),
      color: LunacColors.textMuted,
      visualDensity: VisualDensity.compact,
      padding: EdgeInsets.zero,
      constraints: const BoxConstraints(minWidth: 22, minHeight: 22),
      onPressed: onTap,
    );
  }
}

/// 一个「复制」图标按钮（v1 `.msg-actions` / `.flow-actions` 的复制键）：
/// 点了之后 1.2 秒内换成对勾，避免「点了没反应」。
class _CopyButton extends StatefulWidget {
  const _CopyButton({required this.text, this.size = 22});

  final String text;
  final double size;

  @override
  State<_CopyButton> createState() => _CopyButtonState();
}

class _CopyButtonState extends State<_CopyButton> {
  bool _copied = false;
  bool _hovering = false;
  Timer? _timer;

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _copy() async {
    try {
      await Clipboard.setData(ClipboardData(text: widget.text));
    } catch (_) {
      return; // 无剪贴板（极少见）：静默，不弹假成功。
    }
    if (!mounted) {
      return;
    }
    setState(() => _copied = true);
    _timer?.cancel();
    _timer = Timer(const Duration(milliseconds: 1200), () {
      if (mounted) {
        setState(() => _copied = false);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final alpha = _copied || _hovering ? 1.0 : 0.45;
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => setState(() => _hovering = true),
      onExit: (_) => setState(() => _hovering = false),
      child: GestureDetector(
        onTap: _copy,
        child: Tooltip(
          message: _copied ? '已复制' : '复制',
          child: SizedBox(
            width: widget.size,
            height: widget.size,
            child: Icon(
              _copied ? Icons.check : Icons.copy_rounded,
              size: 13,
              color: _copied
                  ? LunacColors.accent
                  : LunacColors.textDim.withValues(alpha: alpha),
            ),
          ),
        ),
      ),
    );
  }
}

/// 最终回答下方的动作条（CMD-080）。
///
/// 左对齐、颜色用正文亮色（`LunacColors.text` / `textDim`），不再贴右下角：
/// 用户要的是「读完这段回答，顺手复制 / 分叉，再看这轮花了多少」。
/// 指标只在回合收口并结算过之后出现；老历史（无指标）只保留两颗图标。
class _AnswerActions extends StatelessWidget {
  const _AnswerActions({
    required this.entry,
    required this.onFork,
    this.fails = 0,
  });

  final ChatEntry entry;
  final VoidCallback onFork;

  /// 本回合失败的命令数（CMD-124D2）：失败数字并到这条末尾指标条上，
  /// 对话顶端不再单独悬一条 `耗时 … · N 次失败`。
  final int fails;

  @override
  Widget build(BuildContext context) {
    final hasMetrics =
        entry.outputTokens > 0 || entry.durationMs > 0;
    final breakdown =
        '输入 ${entry.inputTokens} / 缓存读 ${entry.cacheReadTokens} / '
        '缓存写 ${entry.cacheCreateTokens} / 输出 ${entry.outputTokens} tokens';
    final parts = <String>[
      if (entry.outputTokens > 0) '${entry.outputTokens} tokens',
      if (entry.tokensPerSecond != null)
        '${entry.tokensPerSecond!.toStringAsFixed(1)} tok/s',
      if (entry.durationMs > 0) formatChatElapsed(entry.durationMs),
      if (fails > 0) '$fails 次失败',
    ];
    return Row(
      key: ValueKey('chat-answer-actions-${entry.seq}'),
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        _CopyButton(text: entry.text),
        _ForkButton(onTap: onFork),
        if (hasMetrics) ...[
          const SizedBox(width: 6),
          Text(
            '·',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
          const SizedBox(width: 6),
          Tooltip(
            message: breakdown,
            waitDuration: const Duration(milliseconds: 350),
            child: Text(
              parts.join(' · '),
              key: ValueKey('chat-answer-metrics-${entry.seq}'),
              style: TextStyle(
                color: LunacColors.textDim,
                fontSize: 11,
                fontFeatures: const [FontFeature.tabularFigures()],
              ),
            ),
          ),
        ],
      ],
    );
  }
}

/// 耗时的人类可读形态：`1.2s` / `1m 05s`（与顶栏统计同口径，不出现毫秒）。
String formatChatElapsed(int durationMs) {
  if (durationMs < 60000) {
    return '${(durationMs / 1000).toStringAsFixed(1)}s';
  }
  final totalSeconds = durationMs ~/ 1000;
  final minutes = totalSeconds ~/ 60;
  final seconds = totalSeconds % 60;
  return '${minutes}m ${seconds.toString().padLeft(2, '0')}s';
}

/// 待发送队列卡片（CMD-043）：输入栏正上方那一块，只在有排队消息时出现。
///
/// 为什么要有它：生成中按「排队」发送时，消息**不能**先插进对话流（那会打断正在跑的
/// 回合与任务抽屉的轮次）。于是队列必须有自己的可见位置 —— 一眼看到「有几条在等」、
/// 「当前回复完成后会自动发」、以及每条都能立即插话 / 放回输入框 / 取消。
class _QueuedMessagesCard extends StatelessWidget {
  const _QueuedMessagesCard({
    required this.items,
    required this.busy,
    required this.paused,
    required this.onSteer,
    required this.onEditBack,
    required this.onCancel,
    required this.onClear,
    required this.onSendNext,
  });

  final List<QueuedChatMessage> items;

  /// 当前回合是否还在跑（决定状态提示文案）。
  final bool busy;

  /// 队列已停住（回合被用户停止 / 暂停 ⇒ 需要用户手动发下一条）。
  final bool paused;

  final ValueChanged<QueuedChatMessage> onSteer;
  final ValueChanged<QueuedChatMessage> onEditBack;
  final ValueChanged<QueuedChatMessage> onCancel;
  final VoidCallback onClear;
  final VoidCallback onSendNext;

  @override
  Widget build(BuildContext context) {
    final status = paused ? '已暂停，可手动发送或编辑' : '当前回复完成后自动发送';
    return Container(
      key: const ValueKey('chat-queued-card'),
      margin: const EdgeInsets.fromLTRB(10, 0, 10, 4),
      padding: const EdgeInsets.fromLTRB(10, 6, 8, 6),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          Row(
            children: [
              Icon(Icons.schedule, size: 13, color: LunacColors.accent),
              const SizedBox(width: 5),
              Text(
                '待发送队列 (${items.length})',
                style: TextStyle(
                  color: LunacColors.text,
                  fontSize: 11.5,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  status,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
                ),
              ),
              if (!busy)
                _QueuedTextButton(label: '发送下一条', onTap: onSendNext),
              const SizedBox(width: 4),
              _QueuedTextButton(label: '清空', onTap: onClear),
            ],
          ),
          const SizedBox(height: 2),
          // 最多摊开 4 条（更长的留在队列里但不再占高度）：输入区不能被队列挤掉，
          // 也不引入第二层滚动条。
          for (var i = 0; i < items.length && i < 4; i++)
            _queuedRow(i, items[i]),
          if (items.length > 4)
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Text(
                '还有 ${items.length - 4} 条在队列里',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
              ),
            ),
        ],
      ),
    );
  }

  Widget _queuedRow(int index, QueuedChatMessage item) {
    final preview = item.text.replaceAll(RegExp(r'\s+'), ' ').trim();
    return Padding(
      key: ValueKey('chat-queued-row-${item.id}'),
      padding: const EdgeInsets.only(top: 3),
      child: Row(
        children: [
          Container(
            width: 16,
            height: 16,
            alignment: Alignment.center,
            decoration: BoxDecoration(
              color: LunacColors.accent.withValues(alpha: 0.14),
              borderRadius: BorderRadius.circular(4),
            ),
            child: Text(
              '${index + 1}',
              style: TextStyle(
                color: LunacColors.accent,
                fontSize: 10,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              preview.isEmpty ? '（只有附件）' : preview,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textDim, fontSize: 11.5),
            ),
          ),
          if (item.attachments.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(left: 6),
              child: Container(
                padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1),
                decoration: BoxDecoration(
                  color: LunacColors.accent.withValues(alpha: 0.10),
                  borderRadius: BorderRadius.circular(999),
                ),
                child: Text(
                  '${item.attachments.length} 个附件',
                  style: TextStyle(color: LunacColors.accent, fontSize: 10),
                ),
              ),
            ),
          _QueuedIconButton(
            tooltip: '立即插话发送',
            icon: Icons.bolt,
            onTap: () => onSteer(item),
          ),
          _QueuedIconButton(
            tooltip: '放回输入框编辑',
            icon: Icons.edit_outlined,
            onTap: () => onEditBack(item),
          ),
          _QueuedIconButton(
            tooltip: '取消发送',
            icon: Icons.close,
            onTap: () => onCancel(item),
          ),
        ],
      ),
    );
  }
}

/// 队列卡片里的紧凑文字键（「清空」/「发送下一条」）：纯文字，无 emoji。
class _QueuedTextButton extends StatelessWidget {
  const _QueuedTextButton({required this.label, required this.onTap});

  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return InkWell(
      borderRadius: BorderRadius.circular(4),
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 2),
        child: Text(
          label,
          style: TextStyle(color: LunacColors.accent, fontSize: 10.5),
        ),
      ),
    );
  }
}

/// 队列卡片里的一枚小图标键。
class _QueuedIconButton extends StatelessWidget {
  const _QueuedIconButton({
    required this.tooltip,
    required this.icon,
    required this.onTap,
  });

  final String tooltip;
  final IconData icon;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Tooltip(
      message: tooltip,
      child: InkWell(
        borderRadius: BorderRadius.circular(4),
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.all(3),
          child: Icon(icon, size: 14, color: LunacColors.textDim),
        ),
      ),
    );
  }
}

/// 历史抽屉的搜索条（用户 2026-11-22）：紧凑一行，`Icons.search` 打头；
/// 有词时右侧出现清空键。命中的判定交给 `textMatches`（中文 / 拼音 / 英文子序列），
/// 本控件只负责画与回传输入。
class _HistorySearchBar extends StatelessWidget {
  const _HistorySearchBar({
    required this.controller,
    required this.query,
    required this.onChanged,
    required this.onClear,
  });

  final TextEditingController controller;

  /// 当前输入（用来决定清空键出不出现 —— 必须是**已生效**的词，不是 controller 的抖动值）。
  final String query;
  final ValueChanged<String> onChanged;
  final VoidCallback onClear;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 6),
      child: TextField(
        controller: controller,
        style: TextStyle(color: LunacColors.text, fontSize: 12),
        cursorColor: LunacColors.accent,
        cursorHeight: 14,
        textAlignVertical: TextAlignVertical.center,
        onChanged: onChanged,
        // 共享内凹口径（`lunacInputDecoration`）；覆盖三处 —— 底色贴近抽屉底
        // （`surface` 而非更深的 `background`）、内边距压到 6px、图标槽收窄到 26px，
        // 三者合起来才保得住历史抽屉的单行高度。
        decoration: lunacInputDecoration(
          hintText: '搜索对话记录…',
          fillColor: LunacColors.surface,
          contentPadding: const EdgeInsets.symmetric(horizontal: 6, vertical: 6),
          prefixIcon: Icon(Icons.search, size: 14, color: LunacColors.textMuted),
          suffixIcon: query.isEmpty
              ? null
              : IconButton(
                  tooltip: '清空搜索',
                  icon: const Icon(Icons.close, size: 14),
                  color: LunacColors.textMuted,
                  visualDensity: VisualDensity.compact,
                  constraints: const BoxConstraints(minWidth: 26, minHeight: 26),
                  padding: EdgeInsets.zero,
                  onPressed: onClear,
                ),
        ).copyWith(
          prefixIconConstraints: const BoxConstraints(minWidth: 26),
          suffixIconConstraints: const BoxConstraints(minWidth: 26),
        ),
      ),
    );
  }
}
