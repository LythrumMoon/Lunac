// Lunac 的共享 UI 基元（Flutter v2）。
//
// 口径来自 `docs/ui-style.md` §界面 2（按钮类型与态）、§界面 3（圆角 / 间距 /
// 边框）：6-8px 硬角、1px 发丝描边、石墨底 + 香槟银强调色，语义色（红 / 黄 / 绿）
// 只用于状态与危险动作。这里**不写死任何颜色**，一律取 [LunacColors] 的当前值，
// 所以主题包切换后无需再改本文件。
//
// 与全局 `buildLunacTheme()` 的分工：theme.dart 管 Material 原生控件兜底，
// 本文件管面板里手写的那些按钮 / 输入框 / 卡片，避免每个面板各写一套。
import 'package:flutter/material.dart';

import '../theme.dart';

/// 按钮色调：动作按钮走强调色，中性走石墨，危险走语义红，ghost 无底色。
enum LunacButtonTone { primary, secondary, danger, ghost }

/// 紧凑按钮：图标（可选）+ 文字，6px 硬角 + 1px 发丝描边。
///
/// `onPressed == null` 即禁用态（灰阶文字、不再响应命中测试）。
class LunacButton extends StatelessWidget {
  const LunacButton({
    super.key,
    required this.label,
    this.onPressed,
    this.icon,
    this.tone = LunacButtonTone.secondary,
    this.compact = false,
    this.tooltip,
  });

  final String label;
  final VoidCallback? onPressed;
  final IconData? icon;
  final LunacButtonTone tone;
  final bool compact;
  final String? tooltip;

  /// 图标统一 13px（§界面 3：文案按钮图标 ≤14px）。
  static const double iconSize = 13;

  bool get _enabled => onPressed != null;

  Color get _foreground {
    if (!_enabled) {
      return LunacColors.textMuted;
    }
    switch (tone) {
      case LunacButtonTone.primary:
        // 动作按钮文字保持灰阶（§界面 2），不随强调色染色。
        return LunacColors.text;
      case LunacButtonTone.secondary:
      case LunacButtonTone.ghost:
        return LunacColors.textDim;
      case LunacButtonTone.danger:
        return LunacColors.danger;
    }
  }

  Color get _hoverForeground {
    switch (tone) {
      case LunacButtonTone.primary:
        return LunacColors.text;
      case LunacButtonTone.secondary:
      case LunacButtonTone.ghost:
        return LunacColors.text;
      case LunacButtonTone.danger:
        return LunacColors.danger;
    }
  }

  Color get _fill {
    if (!_enabled) {
      return Colors.transparent;
    }
    switch (tone) {
      case LunacButtonTone.primary:
        return LunacColors.accent.withValues(alpha: 0.16);
      case LunacButtonTone.secondary:
        return LunacColors.surfaceHover.withValues(alpha: 0.55);
      case LunacButtonTone.danger:
        return LunacColors.danger.withValues(alpha: 0.14);
      case LunacButtonTone.ghost:
        return Colors.transparent;
    }
  }

  Color get _hoverFill {
    if (!_enabled) {
      return Colors.transparent;
    }
    switch (tone) {
      case LunacButtonTone.primary:
        return LunacColors.accent.withValues(alpha: 0.24);
      case LunacButtonTone.secondary:
        return LunacColors.surfaceHover.withValues(alpha: 0.85);
      case LunacButtonTone.danger:
        return LunacColors.danger.withValues(alpha: 0.22);
      case LunacButtonTone.ghost:
        return LunacColors.surfaceHover.withValues(alpha: 0.55);
    }
  }

  Color get _borderColor {
    if (!_enabled) {
      return tone == LunacButtonTone.ghost
          ? Colors.transparent
          : LunacColors.border.withValues(alpha: 0.5);
    }
    switch (tone) {
      case LunacButtonTone.primary:
        return LunacColors.accent.withValues(alpha: 0.45);
      case LunacButtonTone.secondary:
        return LunacColors.border;
      case LunacButtonTone.danger:
        return LunacColors.danger.withValues(alpha: 0.5);
      case LunacButtonTone.ghost:
        return Colors.transparent;
    }
  }

  Color get _hoverBorderColor {
    if (!_enabled) {
      return _borderColor;
    }
    switch (tone) {
      case LunacButtonTone.primary:
        return LunacColors.accent.withValues(alpha: 0.65);
      case LunacButtonTone.secondary:
        return LunacColors.accent.withValues(alpha: 0.5);
      case LunacButtonTone.danger:
        return LunacColors.danger;
      case LunacButtonTone.ghost:
        return Colors.transparent;
    }
  }

  @override
  Widget build(BuildContext context) {
    final textStyle = TextStyle(
      color: _foreground,
      fontSize: compact ? 11.5 : 12,
      fontWeight: FontWeight.w500,
      height: 1.2,
    );
    final content = Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (icon != null) ...[
          Icon(icon, size: iconSize, color: _foreground),
          const SizedBox(width: 4),
        ],
        Text(label, style: textStyle),
      ],
    );

    final button = _LunacButtonBody(
      enabled: _enabled,
      onPressed: onPressed,
      fill: _fill,
      hoverFill: _hoverFill,
      borderColor: _borderColor,
      hoverBorderColor: _hoverBorderColor,
      foreground: _foreground,
      hoverForeground: _hoverForeground,
      padding: compact
          ? const EdgeInsets.symmetric(horizontal: 8, vertical: 3)
          : const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      child: content,
    );

    final hasTooltip = tooltip != null && tooltip!.isNotEmpty;
    return Semantics(
      button: true,
      enabled: _enabled,
      label: label,
      child: hasTooltip ? Tooltip(message: tooltip!, child: button) : button,
    );
  }
}

/// 悬停态需要一个 StatefulWidget：`MouseRegion` 的 enter/exit 得落到字段上。
class _LunacButtonBody extends StatefulWidget {
  const _LunacButtonBody({
    required this.enabled,
    required this.onPressed,
    required this.fill,
    required this.hoverFill,
    required this.borderColor,
    required this.hoverBorderColor,
    required this.foreground,
    required this.hoverForeground,
    required this.padding,
    required this.child,
  });

  final bool enabled;
  final VoidCallback? onPressed;
  final Color fill;
  final Color hoverFill;
  final Color borderColor;
  final Color hoverBorderColor;
  final Color foreground;
  final Color hoverForeground;
  final EdgeInsetsGeometry padding;
  final Widget child;

  @override
  State<_LunacButtonBody> createState() => _LunacButtonBodyState();
}

class _LunacButtonBodyState extends State<_LunacButtonBody> {
  bool _hovered = false;

  void _setHovered(bool value) {
    if (_hovered == value) {
      return;
    }
    setState(() => _hovered = value);
  }

  @override
  Widget build(BuildContext context) {
    final hovered = _hovered && widget.enabled;
    return MouseRegion(
      cursor: widget.enabled
          ? SystemMouseCursors.click
          : SystemMouseCursors.basic,
      onEnter: (_) => _setHovered(true),
      onExit: (_) => _setHovered(false),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: widget.onPressed,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 120),
          curve: Curves.easeOut,
          padding: widget.padding,
          decoration: BoxDecoration(
            color: hovered ? widget.hoverFill : widget.fill,
            borderRadius: BorderRadius.circular(6),
            border: Border.all(
              color: hovered ? widget.hoverBorderColor : widget.borderColor,
              width: 1,
            ),
          ),
          child: DefaultTextStyle(
            style: DefaultTextStyle.of(context).style.merge(
                  TextStyle(color: widget.foreground),
                ),
            child: IconTheme(
              data: IconThemeData(
                size: LunacButton.iconSize,
                color: hovered
                    ? widget.hoverForeground
                    : widget.foreground,
              ),
              child: widget.child,
            ),
          ),
        ),
      ),
    );
  }
}

/// 标准输入框装饰：内凹石墨底 + 6px 硬角，**不画描边**。
///
/// 与 `buildLunacTheme().inputDecorationTheme` 同口径（共用 [borderlessInputBorder]），
/// 区别只在可逐处覆盖 [fillColor] / [contentPadding]（例如搜索框要比设置项更扁）。
/// 描边只在校验出错时出现（语义红），其余状态一律 [BorderSide.none] —— 一圈
/// 1px 描边在石墨底上只会让输入区看起来像卡片，反而模糊了「可输入」的边界。
InputDecoration lunacInputDecoration({
  String? hintText,
  String? labelText,
  Widget? prefixIcon,
  Widget? suffixIcon,
  EdgeInsetsGeometry? contentPadding,
  Color? fillColor,
}) {
  final radius = BorderRadius.circular(6);
  final borderless = borderlessInputBorder(radius);
  OutlineInputBorder errorBorderOf() => OutlineInputBorder(
        borderRadius: radius,
        borderSide: BorderSide(color: LunacColors.danger),
      );
  return InputDecoration(
    hintText: hintText,
    labelText: labelText,
    prefixIcon: prefixIcon,
    suffixIcon: suffixIcon,
    prefixIconColor: LunacColors.textMuted,
    suffixIconColor: LunacColors.textMuted,
    isDense: true,
    filled: true,
    fillColor: fillColor ?? LunacColors.background,
    contentPadding:
        contentPadding ?? const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
    hintStyle: TextStyle(color: LunacColors.textMuted, fontSize: 12),
    labelStyle: TextStyle(color: LunacColors.textDim, fontSize: 12),
    border: borderless,
    enabledBorder: borderless,
    focusedBorder: borderless,
    disabledBorder: borderless,
    errorBorder: errorBorderOf(),
    focusedErrorBorder: errorBorderOf(),
  );
}

/// 面板顶部条：40px 一级高度，可选返回键 / 副标题 / 右侧动作，底部 1px 接缝。
class LunacPanelHeader extends StatelessWidget {
  const LunacPanelHeader({
    super.key,
    required this.title,
    this.onBack,
    this.backTooltip = '返回（Esc）',
    this.subtitle,
    this.trailing,
  });

  final String title;
  final VoidCallback? onBack;

  /// 返回键的提示文案（纯文字，不带 emoji）。
  final String backTooltip;
  final String? subtitle;
  final List<Widget>? trailing;

  /// 面板头高度（含底部接缝）：紧凑面板统一 40px。
  static const double height = 40;

  @override
  Widget build(BuildContext context) {
    final items = trailing ?? const <Widget>[];
    return Container(
      height: height,
      padding: const EdgeInsets.symmetric(horizontal: 10),
      decoration: BoxDecoration(
        color: Colors.transparent,
        border: Border(
          bottom: BorderSide(color: LunacColors.divider),
        ),
      ),
      child: Row(
        children: [
          if (onBack != null) ...[
            LunacButton(
              label: '返回',
              icon: Icons.arrow_back,
              tone: LunacButtonTone.ghost,
              compact: true,
              tooltip: backTooltip,
              onPressed: onBack,
            ),
            const SizedBox(width: 6),
          ],
          Flexible(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 14,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                if (subtitle != null)
                  Text(
                    subtitle!,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 11,
                    ),
                  ),
              ],
            ),
          ),
          if (items.isNotEmpty) ...[
            const SizedBox(width: 8),
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                for (var i = 0; i < items.length; i++) ...[
                  if (i > 0) const SizedBox(width: 4),
                  items[i],
                ],
              ],
            ),
          ],
        ],
      ),
    );
  }
}

/// 石墨卡片：8px 硬角 + 1px 发丝描边（主题包可换 [fill]）。
class LunacCard extends StatelessWidget {
  const LunacCard({
    super.key,
    required this.child,
    this.fill,
    this.padding,
    this.margin,
    this.borderColor,
  });

  final Widget child;
  final Color? fill;
  final EdgeInsetsGeometry? padding;
  final EdgeInsetsGeometry? margin;
  final Color? borderColor;

  @override
  Widget build(BuildContext context) {
    return Container(
      margin: margin,
      padding: padding,
      decoration: BoxDecoration(
        color: fill ?? LunacColors.surface,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: borderColor ?? LunacColors.border, width: 1),
      ),
      child: child,
    );
  }
}
