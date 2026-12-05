// CMD-102：可复用的「悬停展开」动作按钮。
//
// 静默态只是一枚 28x28 的暗色图标（无边框、无底色，不占额外横向空间）；
// 鼠标进入后用 180ms `Curves.easeOutCubic` 同步做三件事：
//   1. 从**左侧中点** (x=0, y=h/2) 对称向上、向下描出圆角矩形描边，最后在右侧中点闭合；
//   2. 按钮宽度平滑展开，把右侧的亮色文字标签让出来；
//   3. 图标轻微放大，颜色从 `textDim` 过渡到正文色。
//
// 全部用 Flutter 自身动画 + `CustomPainter`，零新包、零硬编码颜色。
import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../theme.dart';

/// 静默态 / 展开态共用的高度。
const double hoverRevealButtonHeight = 28;

/// 展开后标签左右额外留白。
const double _labelGap = 8;

class HoverRevealActionButton extends StatefulWidget {
  const HoverRevealActionButton({
    super.key,
    required this.icon,
    required this.label,
    this.tooltip,
    this.onPressed,
    this.iconColor,
    this.labelColor,
    this.hoverIconColor,
    this.hoverLabelColor,
    this.active = false,
    this.lockedExpanded = false,
    this.height = hoverRevealButtonHeight,
    this.radius = 6,
  });

  /// 静默态与展开态都显示的图标。
  final IconData icon;

  /// 展开后显示的亮色文字。
  final String label;

  /// 悬停提示（可选）。侧栏「更多设置」用 `'AI 设置'`，便于设置面板的测试入口。
  final String? tooltip;

  /// 点击回调；为 null 时按钮禁用（仍然保留悬停动画之外的可视态）。
  final VoidCallback? onPressed;

  final Color? iconColor;
  final Color? labelColor;

  /// 展开态的图标 / 标签色；null ⇒ 跟随主题正文色。
  ///
  /// CMD-105：插件窗的「关闭」键要保留语义红，所以静默态仍走 [iconColor]，
  /// 悬停态单独指定。
  final Color? hoverIconColor;
  final Color? hoverLabelColor;

  /// 常驻高亮（如「预览」已展开 / 「置顶」已生效）：淡强调底 + 完整描边。
  final bool active;

  /// 锁定展开（CMD-109）：下拉菜单打开期间按钮常驻「亮描边 + 展开胶囊 +
  /// 亮色标签」，不依赖鼠标是否还在按钮上；置回 false 且未悬停时平滑收回。
  final bool lockedExpanded;

  final double height;
  final double radius;

  @override
  State<HoverRevealActionButton> createState() => _HoverRevealActionButtonState();
}

class _HoverRevealActionButtonState extends State<HoverRevealActionButton>
    with SingleTickerProviderStateMixin {
  late final AnimationController _controller = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 180),
  );
  late final Animation<double> _curve = CurvedAnimation(
    parent: _controller,
    curve: Curves.easeOutCubic,
  );

  double _labelWidth = 0;

  /// 当前指针是否停在按钮上（解锁后决定要不要退回静默态）。
  bool _hovered = false;

  static const TextStyle _labelStyle = TextStyle(
    fontSize: 11,
    fontWeight: FontWeight.w500,
    height: 1.1,
  );

  @override
  void initState() {
    super.initState();
    _measureLabel();
    if (widget.lockedExpanded) {
      _controller.value = 1.0;
    }
  }

  @override
  void didUpdateWidget(covariant HoverRevealActionButton oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.label != widget.label) {
      _measureLabel();
    }
    // CMD-109：锁定态翻转时同步控制器 —— 锁定 ⇒ 停满；解锁且当前没有
    // 悬停 ⇒ 平滑退回 0.0（仍在悬停则保持展开，由 onExit 收尾）。
    if (oldWidget.lockedExpanded != widget.lockedExpanded) {
      if (widget.lockedExpanded) {
        _controller.forward();
      } else if (!_hovered) {
        _controller.reverse();
      }
    }
  }

  void _measureLabel() {
    final painter = TextPainter(
      text: TextSpan(text: widget.label, style: _labelStyle),
      maxLines: 1,
      textDirection: TextDirection.ltr,
    )..layout();
    _labelWidth = painter.width;
    painter.dispose();
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  void _setHovered(bool hovered) {
    _hovered = hovered;
    if (!mounted) {
      return;
    }
    if (hovered) {
      _controller.forward();
    } else if (!widget.lockedExpanded) {
      _controller.reverse();
    }
  }

  @override
  Widget build(BuildContext context) {
    final enabled = widget.onPressed != null;
    final baseIcon = widget.iconColor ?? LunacColors.textDim;
    final baseLabel = widget.labelColor ?? LunacColors.textDim;
    final hoverIcon = widget.hoverIconColor ?? LunacColors.text;
    final hoverLabel = widget.hoverLabelColor ?? LunacColors.text;
    final targetWidth = widget.height + _labelGap * 2 + _labelWidth;

    // CMD-105：整个按钮一个重绘层。悬停动画只改**自身宽度 / 描边 / 透明度**，
    // 不再让 `RenderRepaintBoundary` 之上的兄弟节点跟着重绘。
    return RepaintBoundary(
      child: MouseRegion(
        cursor: enabled ? SystemMouseCursors.click : SystemMouseCursors.basic,
        onEnter: (_) => _setHovered(true),
        onExit: (_) => _setHovered(false),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: widget.onPressed,
          child: AnimatedBuilder(
            animation: _curve,
            builder: (context, _) {
              // CMD-109：锁展开直接按 1.0 渲染 —— 不依赖动画帧，`pumpWidget`
              // 之后第一帧就是亮描边 + 完整标签。
              final t = widget.lockedExpanded ? 1.0 : _curve.value;
              final width =
                  widget.height + (targetWidth - widget.height) * t;
              final iconColor = Color.lerp(baseIcon, hoverIcon, t)!;
              final labelColor = Color.lerp(baseLabel, hoverLabel, t)!;
              // 标签可用的宽度：展开过程中从 0 平滑长出来。`ClipRect` 裁掉
              // 还没让出来的文字，避免 `Positioned(left + right)` 在 28px 宽时
              // 算出负宽度（旧的 relayout 抖动 / 断言就出自这里）。
              final labelRoom = math.max(
                0.0,
                width - widget.height - _labelGap * 2,
              );
              final content = SizedBox(
                width: width,
                height: widget.height,
                child: ClipRect(
                  child: Stack(
                    clipBehavior: Clip.none,
                    children: [
                      if (widget.active)
                        Positioned.fill(
                          child: DecoratedBox(
                            decoration: BoxDecoration(
                              color: LunacColors.accent.withValues(alpha: 0.16),
                              borderRadius: BorderRadius.circular(widget.radius),
                            ),
                          ),
                        ),
                      if (widget.active || t > 0.01)
                        Positioned.fill(
                          child: CustomPaint(
                            painter: _RevealBorderPainter(
                              // 常驻态直接画满整圈；悬停态仍从左侧中点描边。
                              progress: widget.active ? 1 : t,
                              radius: widget.radius,
                              color: LunacColors.accent.withValues(
                                alpha: widget.active
                                    ? 0.65
                                    : 0.55 + 0.35 * t,
                              ),
                            ),
                          ),
                        ),
                      Positioned(
                        left: 0,
                        top: 0,
                        bottom: 0,
                        width: widget.height,
                        child: Center(
                          child: Transform.scale(
                            scale: 1 + 0.06 * t,
                            child: Icon(
                              widget.icon,
                              size: 15,
                              color: enabled
                                  ? iconColor
                                  : iconColor.withValues(alpha: 0.45),
                            ),
                          ),
                        ),
                      ),
                      if (labelRoom > 0.5)
                        Positioned(
                          left: widget.height + _labelGap,
                          width: labelRoom,
                          top: 0,
                          bottom: 0,
                          child: ClipRect(
                            child: Align(
                              alignment: Alignment.centerLeft,
                              child: Opacity(
                                opacity: widget.active
                                    ? math.max(t, 0.8)
                                    : t,
                                child: Text(
                                  widget.label,
                                  maxLines: 1,
                                  softWrap: false,
                                  overflow: TextOverflow.clip,
                                  style:
                                      _labelStyle.copyWith(color: labelColor),
                                ),
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                ),
              );
              final tooltip = widget.tooltip;
              if (tooltip == null || tooltip.isEmpty) {
                return content;
              }
              return Tooltip(message: tooltip, child: content);
            },
          ),
        ),
      ),
    );
  }
}

/// 从左侧中点对称向上 / 向下描边的圆角矩形画笔。
///
/// [progress] 0 = 一条线都不画，1 = 两条半框在右侧中点闭合，形成一个完整的
/// 圆角方形描边。
class _RevealBorderPainter extends CustomPainter {
  const _RevealBorderPainter({
    required this.progress,
    required this.radius,
    required this.color,
  });

  final double progress;
  final double radius;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    if (progress <= 0 || size.width <= 1 || size.height <= 1) {
      return;
    }
    final inset = 0.5;
    final rect = Rect.fromLTWH(
      inset,
      inset,
      (size.width - inset * 2).clamp(0.0, double.infinity),
      (size.height - inset * 2).clamp(0.0, double.infinity),
    );
    final r = math.min(radius, math.min(rect.width, rect.height) / 2);
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.1
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round
      ..color = color;

    _strokeHalf(canvas, _upPath(rect, r), paint);
    _strokeHalf(canvas, _downPath(rect, r), paint);
  }

  void _strokeHalf(Canvas canvas, Path path, Paint paint) {
    final metrics = path.computeMetrics().toList();
    if (metrics.isEmpty) {
      return;
    }
    final metric = metrics.first;
    final end = metric.length * progress.clamp(0.0, 1.0);
    if (end <= 0) {
      return;
    }
    canvas.drawPath(metric.extractPath(0, end), paint);
  }

  /// 左中点 -> 左上圆角 -> 上边 -> 右上圆角 -> 右中点。
  Path _upPath(Rect rect, double r) {
    return Path()
      ..moveTo(rect.left, rect.center.dy)
      ..lineTo(rect.left, rect.top + r)
      ..arcTo(
        Rect.fromCircle(center: Offset(rect.left + r, rect.top + r), radius: r),
        math.pi,
        math.pi / 2,
        false,
      )
      ..lineTo(rect.right - r, rect.top)
      ..arcTo(
        Rect.fromCircle(
          center: Offset(rect.right - r, rect.top + r),
          radius: r,
        ),
        -math.pi / 2,
        math.pi / 2,
        false,
      )
      ..lineTo(rect.right, rect.center.dy);
  }

  /// 左中点 -> 左下圆角 -> 下边 -> 右下圆角 -> 右中点。
  Path _downPath(Rect rect, double r) {
    return Path()
      ..moveTo(rect.left, rect.center.dy)
      ..lineTo(rect.left, rect.bottom - r)
      ..arcTo(
        Rect.fromCircle(
          center: Offset(rect.left + r, rect.bottom - r),
          radius: r,
        ),
        math.pi,
        -math.pi / 2,
        false,
      )
      ..lineTo(rect.right - r, rect.bottom)
      ..arcTo(
        Rect.fromCircle(
          center: Offset(rect.right - r, rect.bottom - r),
          radius: r,
        ),
        math.pi / 2,
        -math.pi / 2,
        false,
      )
      ..lineTo(rect.right, rect.center.dy);
  }

  @override
  bool shouldRepaint(covariant _RevealBorderPainter oldDelegate) {
    return oldDelegate.progress != progress ||
        oldDelegate.radius != radius ||
        oldDelegate.color != color;
  }
}
