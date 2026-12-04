part of '../ai_settings_panel.dart';

// AI 设置里复用的小组件：次级按钮、AI 下拉（含自定义 / 隐藏名单浮层）、
// 两态小开关。CMD-059 从 `settings/settings_widgets.dart` 搬来，
// 行为与 ValueKey 未改，只是换住到 AI 插件自己这一栏。

class _SettingsButton extends StatelessWidget {
  const _SettingsButton({super.key, required this.label, this.onPressed});

  final String label;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) => LunacButton(
    label: label,
    compact: true,
    tone: LunacButtonTone.secondary,
    onPressed: onPressed,
  );
}

class _AiOption {
  const _AiOption({required this.value, required this.label});

  final String value;
  final String label;
}

/// 「工具」栏的可折叠卡片（CMD-125B2）：结构照抄「能力与技能」的「技能」卡。
///
/// 一段 = 一张卡：`surfaceRaised` 底 + 1px `border` 描边 + 圆角 4；
/// 标题行沿用 `_section` 那套「主题色浅底 + 左侧 3px 色条」，整行 `InkWell`
/// 都切换收起 / 展开，右侧 chevron 指示当前状态 —— 三块卡片夹在「模型」「人格」
/// 之间时仍是一组的观感，只是多了收起能力。
class _AiSettingsCard extends StatelessWidget {
  const _AiSettingsCard({
    super.key,
    required this.title,
    required this.expanded,
    required this.onToggle,
    required this.children,
    this.subtitle = '',
  });

  final String title;

  /// 标题行右侧的灰色小字（条数 / 空态说明）。
  final String subtitle;

  final bool expanded;
  final VoidCallback onToggle;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    return Container(
      decoration: BoxDecoration(
        color: LunacColors.surfaceRaised,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(4),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Material(
            color: LunacColors.accent.withValues(alpha: 0.14),
            child: InkWell(
              onTap: onToggle,
              child: Container(
                decoration: BoxDecoration(
                  border: Border(
                    left: BorderSide(width: 3, color: LunacColors.accent),
                  ),
                ),
                padding: const EdgeInsets.fromLTRB(7, 3, 4, 3),
                child: Row(
                  children: [
                    Text(
                      title,
                      style: TextStyle(
                        color: LunacColors.text,
                        fontSize: 13.5,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    if (subtitle.isNotEmpty) ...[
                      const SizedBox(width: 6),
                      Text(
                        subtitle,
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 11,
                        ),
                      ),
                    ],
                    const Spacer(),
                    Icon(
                      expanded
                          ? Icons.keyboard_arrow_up
                          : Icons.keyboard_arrow_down,
                      size: 18,
                      color: LunacColors.textDim,
                    ),
                  ],
                ),
              ),
            ),
          ),
          if (expanded) ...[
            const Divider(height: 1, thickness: 1),
            Padding(
              padding: const EdgeInsets.fromLTRB(10, 8, 10, 9),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: children,
              ),
            ),
          ],
        ],
      ),
    );
  }
}

/// v1 `.custom-select` 的 Flutter 等价物（设置 → AI 的供应商 / 模型下拉）。
///
/// 与 Flutter 自带 `DropdownButton` 的差别就是 v1 的三件特有能力：
///   · 每项右侧 `×`：自定义项从名单里摘掉、内置项进隐藏名单；
///   · 末尾「— 自定义 —」：展开成**内联输入行**，回车 / 对勾写入并选中；
///   · 当前值不在候选里也照样显示（配置文件来自别处时不丢选中项）。
///
/// [foreground] 非空时触发区就是一条「内嵌输入框 + 28px 角标」的 30px 描边整盒
/// （「模型」那一行），菜单与选中逻辑与完整下拉完全同源；否则触发区就是完整下拉本体。
class _AiDropdown extends StatefulWidget {
  const _AiDropdown({
    required this.value,
    required this.label,
    required this.options,
    required this.customLabel,
    required this.onPick,
    required this.onDelete,
    required this.onCustom,
    this.tooltip,
    this.width = 180,
    this.height = 32,
    this.foreground,
    this.emptyText = '',
    this.focusNode,
    this.boxKey,
  });

  final String value;
  final String label;
  final List<_AiOption> options;
  final String customLabel;
  final ValueChanged<String> onPick;
  final ValueChanged<String> onDelete;
  final ValueChanged<String> onCustom;
  final String? tooltip;

  /// 触发区（以及弹出的菜单浮层）的外宽：**必须**由父级 `LayoutBuilder` 传入
  /// `constraints.maxWidth`，这样下拉浮层与下面三行输入框左右缘严格对齐。
  final double width;
  final double height;

  /// 触发区里内嵌的输入框（「模型」那一行）：有值时整框仍是 30px 描边盒，
  /// 但只有右侧 28px 角标可点开菜单，输入框自己照常收键盘输入。
  final Widget? foreground;

  /// [label] 为空时的占位提示（内嵌输入框时「模型」还没填名字）。
  final String emptyText;

  /// 内嵌输入框的焦点节点（只用来让外框描边跟着聚焦换色）。
  final FocusNode? focusNode;

  /// 触发区外框的 Key（测试用来量 30px / 同宽 / 描边）。
  final Key? boxKey;

  @override
  State<_AiDropdown> createState() => _AiDropdownState();
}

class _AiDropdownState extends State<_AiDropdown> {
  final MenuController _controller = MenuController();
  final TextEditingController _input = TextEditingController();
  bool _custom = false;

  /// 每条选项的固定行高与滚动区最多可见行数：7 行 = 224px。
  static const double _itemHeight = 32.0;
  static const int _maxVisibleOptions = 7;

  /// 滚动区里的选项：把「自定义」这一项过滤掉。
  ///
  /// 「自定义」是滚动区外那条固定第八行，候选里再出现一次就成了两个入口，
  /// 用户分不清点哪个。`_providerOptions` 已经把 `custom` 预设排掉，这里再兜一层。
  List<_AiOption> get _scrollableOptions => [
    for (final option in widget.options)
      if (!_isCustomOption(option)) option,
  ];

  static bool _isCustomOption(_AiOption option) {
    final value = option.value.trim().toLowerCase();
    final label = option.label.trim();
    return value == 'custom' || label == '自定义' || label == 'Custom';
  }

  /// 「模型」内嵌输入框的聚焦态：外框换强调色描边。
  bool _focused = false;

  void _onInlineFocusChange() {
    if (mounted) {
      setState(() => _focused = widget.focusNode?.hasFocus ?? false);
    }
  }

  @override
  void initState() {
    super.initState();
    widget.focusNode?.addListener(_onInlineFocusChange);
  }

  @override
  void didUpdateWidget(_AiDropdown oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.focusNode != widget.focusNode) {
      oldWidget.focusNode?.removeListener(_onInlineFocusChange);
      widget.focusNode?.addListener(_onInlineFocusChange);
    }
  }

  @override
  void dispose() {
    widget.focusNode?.removeListener(_onInlineFocusChange);
    _input.dispose();
    super.dispose();
  }

  void _resetCustom() {
    if (_custom) {
      setState(() => _custom = false);
    }
    _input.clear();
  }

  void _close() {
    _controller.close();
    _resetCustom();
  }

  void _commitCustom() {
    final value = _input.text.trim();
    if (value.isEmpty) {
      return;
    }
    widget.onCustom(value);
    _close();
  }

  @override
  Widget build(BuildContext context) {
    // 菜单浮层的外宽锁成触发区外宽（用户 2026-11-25）：`fixedSize` 的宽度
    // 给 [widget.width]，浮层因此既不缩也不涨；`alignment` 从默认的 `topEnd`
    // 改成 `bottomStart` —— 左缘贴住触发区左缘（默认是右缘对齐，下拉比输入框
    // 窄的时候左缘会错位），并且顶边落在触发区**底边**，往下方展开。
    final menuWidth = widget.width < 40 ? 180.0 : widget.width;
    return MenuAnchor(
      controller: _controller,
      // `bottomStart` 按文字方向翻转 dx，所以用固定 `Offset` 语义的 +4 下移。
      alignmentOffset: const Offset(0, 4),
      onClose: _resetCustom,
      style: MenuStyle(
        backgroundColor: WidgetStatePropertyAll(LunacColors.surfaceHover),
        // 内边距为 0：浮层宽度 = 内容宽度，而内容每项本身就是 `menuWidth`，
        // 于是浮层外宽严格等于触发区外宽（加内边距就会宽出 8~24px）。
        padding: const WidgetStatePropertyAll(EdgeInsets.zero),
        // `bottomStart`：浮层左缘贴住触发区左缘、并且从触发区底边往下展开。
        alignment: AlignmentDirectional.bottomStart,
        // `fixedSize` 是唯一真正夹住浮层外宽的入口（min/maxSize 只影响内容排布，
        // 面板本身走 `IntrinsicWidth`）。高度必须给 `infinity` 才表示「不锁高」：
        // `MenuStyle` 会把**有限**的固定高度直接当作 min == max，给 0 就把浮层
        // 压成 0 高（内容还在，但点不到）。
        fixedSize: WidgetStatePropertyAll<Size>(
          Size(menuWidth, double.infinity),
        ),
        minimumSize: WidgetStatePropertyAll<Size>(Size(menuWidth, 0)),
        maximumSize: WidgetStatePropertyAll<Size>(
          Size(menuWidth, double.infinity),
        ),
        shape: WidgetStatePropertyAll(
          RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(8),
            side: BorderSide(color: LunacColors.border),
          ),
        ),
      ),
      menuChildren: [
        if (_custom)
          SizedBox(
            width: menuWidth,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 4),
              child: Row(
                children: [
                  Expanded(
                    child: SizedBox(
                      height: 28,
                      child: TextField(
                        controller: _input,
                        autofocus: true,
                        onSubmitted: (_) => _commitCustom(),
                        style: TextStyle(color: LunacColors.text, fontSize: 12),
                        cursorColor: LunacColors.accent,
                        decoration: lunacInputDecoration(
                          hintText: '输入名称',
                          fillColor: LunacColors.surface,
                          contentPadding: const EdgeInsets.symmetric(
                            horizontal: 8,
                            vertical: 6,
                          ),
                        ),
                      ),
                    ),
                  ),
                  IconButton(
                    tooltip: '确定',
                    icon: const Icon(Icons.check, size: 15),
                    color: LunacColors.accent,
                    visualDensity: VisualDensity.compact,
                    onPressed: _commitCustom,
                  ),
                ],
              ),
            ),
          )
        else
          // 固定版式（CMD-039）：7 行滚动区 + 1px 分隔线 + 第八行「自定义」。
          // 总高上限 7*32 + 1 + 32 = 257px，浮层因此永远贴着触发区下沿，
          // 「自定义」也不会随列表滚走、不会在滚动区末尾再出现一份。
          SizedBox(
            width: menuWidth,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                ConstrainedBox(
                  constraints: const BoxConstraints(
                    maxHeight: _maxVisibleOptions * _itemHeight,
                  ),
                  child: SingleChildScrollView(
                    key: const ValueKey('ai-dropdown-scroll'),
                    // 菜单面板自己已经挂了一个 `PrimaryScrollController`，
                    // 内层若再绑一次就有两个 ScrollPosition → 滚动条断言直接抛。
                    primary: false,
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        for (final option in _scrollableOptions)
                          SizedBox(
                            width: menuWidth,
                            height: _itemHeight,
                            child: InkWell(
                              onTap: () {
                                widget.onPick(option.value);
                                _close();
                              },
                              child: Padding(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 8,
                                ),
                                child: Row(
                                  children: [
                                    SizedBox(
                                      width: 16,
                                      child: option.value == widget.value
                                          ? Icon(
                                              Icons.check,
                                              size: 12,
                                              color: LunacColors.accent,
                                            )
                                          : null,
                                    ),
                                    Expanded(
                                      child: Text(
                                        option.label,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(
                                          color: option.value == widget.value
                                              ? LunacColors.text
                                              : LunacColors.textDim,
                                          fontSize: 12,
                                        ),
                                      ),
                                    ),
                                    GestureDetector(
                                      onTap: () =>
                                          widget.onDelete(option.value),
                                      child: Padding(
                                        padding: const EdgeInsets.symmetric(
                                          horizontal: 4,
                                        ),
                                        child: Icon(
                                          Icons.close,
                                          size: 12,
                                          color: LunacColors.textMuted,
                                        ),
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ),
                      ],
                    ),
                  ),
                ),
                const Divider(height: 1, thickness: 1),
                SizedBox(
                  width: menuWidth,
                  height: _itemHeight,
                  child: InkWell(
                    onTap: () => setState(() => _custom = true),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 8),
                      child: Align(
                        alignment: Alignment.centerLeft,
                        child: Text(
                          widget.customLabel,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: LunacColors.textDim,
                            fontSize: 12,
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
      ],
      builder: (context, controller, child) {
        final foreground = widget.foreground;
        final button = InkWell(
          // 内嵌输入框时只有右侧 28px 角标负责开关菜单，输入框本身要能收键盘。
          onTap: foreground != null
              ? null
              : () =>
                    controller.isOpen ? controller.close() : controller.open(),
          borderRadius: BorderRadius.circular(6),
          child: Container(
            key: widget.boxKey,
            height: widget.height,
            padding: EdgeInsets.symmetric(
              horizontal: foreground != null ? 0 : 8,
              vertical: foreground != null ? 0 : 5,
            ),
            decoration: BoxDecoration(
              color: LunacColors.surface,
              // 整圈 1px 描边（聚焦时换成强调色）——「提供商」「模型」两行的
              // 触发区和下面三行的输入盒因此完全同宽同高同描边。
              border: Border.all(
                color: _focused ? LunacColors.accent : LunacColors.border,
              ),
              borderRadius: BorderRadius.circular(6),
            ),
            child: foreground != null
                ? Row(
                    children: [
                      Expanded(child: foreground),
                      const SizedBox(width: 1),
                      SizedBox(
                        width: 28,
                        height: widget.height,
                        child: InkWell(
                          onTap: () => controller.isOpen
                              ? controller.close()
                              : controller.open(),
                          child: Center(
                            child: Icon(
                              Icons.expand_more,
                              size: 16,
                              color: LunacColors.textMuted,
                            ),
                          ),
                        ),
                      ),
                    ],
                  )
                : Row(
                    children: [
                      Expanded(
                        child: Text(
                          widget.label.isEmpty
                              ? widget.emptyText
                              : widget.label,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: widget.label.isEmpty
                                ? LunacColors.textMuted
                                : LunacColors.text,
                            fontSize: 12,
                          ),
                        ),
                      ),
                      const SizedBox(width: 4),
                      Icon(
                        Icons.expand_more,
                        size: 16,
                        color: LunacColors.textMuted,
                      ),
                    ],
                  ),
          ),
        );
        final tooltip = widget.tooltip;
        return tooltip == null
            ? button
            : Tooltip(message: tooltip, child: button);
      },
    );
  }
}
