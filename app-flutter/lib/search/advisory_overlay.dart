// 提醒中心的两个浮出件（CMD-123）：
//   * [AdvisoryToastBanner]           —— 顶栏下方 3 秒浮动提醒（悬停暂停）
//   * [AdvisoryQuestionnaireOverlay]  —— 顶栏下方左右翻页的问卷式浮层
import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../theme.dart';
import 'advisory_center.dart';

/// 3 秒浮动提醒：严重程度色条 + 标题 + 详情 + 「不再提醒 / 关闭」。
class AdvisoryToastBanner extends StatelessWidget {
  const AdvisoryToastBanner({
    super.key,
    required this.controller,
    this.maxWidth = 420,
  });

  final AdvisoryCenterController controller;
  final double maxWidth;

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: controller,
      builder: (BuildContext context, Widget? _) {
        final item = controller.activeToast;
        if (item == null) {
          return const SizedBox.shrink();
        }
        final color = advisoryColor(item.severity);
        return MouseRegion(
          key: const ValueKey('ai-advisory-toast'),
          onEnter: (_) => controller.pauseToastTimer(),
          onExit: (_) => controller.resumeToastTimer(),
          child: Container(
            constraints: BoxConstraints(maxWidth: maxWidth),
            decoration: BoxDecoration(
              color: LunacColors.surfaceRaised,
              borderRadius: BorderRadius.circular(10),
              border: Border.all(color: LunacColors.border),
              boxShadow: <BoxShadow>[
                BoxShadow(
                  color: LunacColors.shadow.withValues(alpha: 0.45),
                  blurRadius: 16,
                  offset: const Offset(0, 6),
                ),
              ],
            ),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Container(
                  width: 3,
                  height: 52,
                  decoration: BoxDecoration(
                    color: color,
                    borderRadius: const BorderRadius.horizontal(
                      left: Radius.circular(10),
                    ),
                  ),
                ),
                Expanded(
                  child: Padding(
                    padding: const EdgeInsets.fromLTRB(10, 8, 4, 8),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Icon(advisoryIcon(item.severity), size: 13, color: color),
                            const SizedBox(width: 6),
                            Expanded(
                              child: Text(
                                item.title,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  fontSize: 12.5,
                                  fontWeight: FontWeight.w600,
                                  color: LunacColors.text,
                                ),
                              ),
                            ),
                          ],
                        ),
                        if (item.detail.isNotEmpty)
                          Padding(
                            padding: const EdgeInsets.only(top: 2),
                            child: Text(
                              item.detail,
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                fontSize: 11.5,
                                color: LunacColors.textMuted,
                              ),
                            ),
                          ),
                        Row(
                          mainAxisAlignment: MainAxisAlignment.end,
                          children: <Widget>[
                            _ToastAction(
                              key: const ValueKey('ai-advisory-toast-mute'),
                              label: '不再提醒',
                              onTap: () => controller.muteCategory(item.categoryKey),
                            ),
                            _ToastAction(
                              key: const ValueKey('ai-advisory-toast-close'),
                              label: '关闭',
                              onTap: controller.dismissToast,
                            ),
                          ],
                        ),
                      ],
                    ),
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}

class _ToastAction extends StatelessWidget {
  const _ToastAction({super.key, required this.label, required this.onTap});

  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 4),
          child: Text(
            label,
            style: TextStyle(fontSize: 11.5, color: LunacColors.textDim),
          ),
        ),
      ),
    );
  }
}

/// 顶栏下方左右翻页的问卷式浮层（一次只问一条）。
class AdvisoryQuestionnaireOverlay extends StatefulWidget {
  const AdvisoryQuestionnaireOverlay({
    super.key,
    required this.controller,
    this.initialSeverity,
    this.initialItemId,
    this.onClose,
    this.maxWidth = 1400,
    this.maxHeight = 320,
  });

  final AdvisoryCenterController controller;

  /// 直接跳到某一档严重程度的第一条。
  final AdvisorySeverity? initialSeverity;

  /// 直接跳到某一条。
  final String? initialItemId;

  /// `×` / 翻到末尾时关闭浮层。
  final VoidCallback? onClose;

  final double maxWidth;
  final double maxHeight;

  @override
  State<AdvisoryQuestionnaireOverlay> createState() =>
      _AdvisoryQuestionnaireOverlayState();
}

class _AdvisoryQuestionnaireOverlayState
    extends State<AdvisoryQuestionnaireOverlay> {
  int _slot = 0;
  String? _pivotId;

  @override
  void initState() {
    super.initState();
    _pivotId = _resolveInitialId();
    widget.controller.addListener(_onControllerChanged);
  }

  @override
  void didUpdateWidget(covariant AdvisoryQuestionnaireOverlay oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      oldWidget.controller.removeListener(_onControllerChanged);
      widget.controller.addListener(_onControllerChanged);
    }
    if (oldWidget.initialItemId != widget.initialItemId ||
        oldWidget.initialSeverity != widget.initialSeverity) {
      setState(() {
        _slot = 0;
        _pivotId = _resolveInitialId();
      });
    }
  }

  @override
  void dispose() {
    widget.controller.removeListener(_onControllerChanged);
    super.dispose();
  }

  void _onControllerChanged() {
    if (!mounted) {
      return;
    }
    // 别人把当前这条拿掉了：停在同一个位置上（自然就是「下一条」）。
    final all = widget.controller.items;
    if (_pivotId != null && !all.any((item) => item.id == _pivotId)) {
      _pivotId = null;
    }
    setState(() {});
  }

  String? _resolveInitialId() {
    final all = widget.controller.items;
    if (all.isEmpty) {
      return null;
    }
    final wanted = widget.initialItemId;
    if (wanted != null && all.any((item) => item.id == wanted)) {
      return wanted;
    }
    final severity = widget.initialSeverity;
    if (severity != null) {
      for (final item in all) {
        if (item.severity == severity) {
          return item.id;
        }
      }
    }
    return null;
  }

  /// 按 id 对齐：已经翻过就先看锚点那条，否则按条目序号对位。
  int _indexOf(List<AdvisoryItem> all) {
    final pivot = _pivotId;
    if (pivot != null) {
      final index = all.indexWhere((item) => item.id == pivot);
      if (index >= 0) {
        return index;
      }
    }
    return _slot.clamp(0, all.length - 1);
  }

  void _step(int delta, int total) {
    setState(() {
      _slot = (_indexOf(widget.controller.items) + delta).clamp(0, total - 1);
      _pivotId = null;
    });
  }

  void _ignoreCurrent(AdvisoryItem item) {
    final index = _indexOf(widget.controller.items);
    setState(() {
      _pivotId = null;
      _slot = index;
    });
    widget.controller.dismiss(item.id);
    if (widget.controller.items.isEmpty) {
      widget.onClose?.call();
    }
  }

  void _muteCurrent(AdvisoryItem item) {
    final index = _indexOf(widget.controller.items);
    setState(() {
      _pivotId = null;
      _slot = index;
    });
    widget.controller.muteCategory(item.categoryKey);
    widget.controller.dismiss(item.id);
    if (widget.controller.items.isEmpty) {
      widget.onClose?.call();
    }
  }

  @override
  Widget build(BuildContext context) {
    final all = widget.controller.items;
    if (all.isEmpty) {
      return const SizedBox.shrink();
    }
    final index = _indexOf(all);
    final item = all[index];
    final total = all.length;
    final color = advisoryColor(item.severity);
    return Align(
      alignment: Alignment.topCenter,
      child: ConstrainedBox(
        key: const ValueKey('ai-advisory-questionnaire'),
        constraints: BoxConstraints(
          maxWidth: widget.maxWidth,
          maxHeight: widget.maxHeight,
        ),
        child: Container(
          margin: const EdgeInsets.only(top: 6),
          decoration: BoxDecoration(
            color: LunacColors.surfaceRaised,
            borderRadius: BorderRadius.circular(12),
            border: Border.all(color: LunacColors.border),
            boxShadow: <BoxShadow>[
              BoxShadow(
                color: LunacColors.shadow.withValues(alpha: 0.45),
                blurRadius: 20,
                offset: const Offset(0, 8),
              ),
            ],
          ),
          padding: const EdgeInsets.fromLTRB(12, 10, 8, 8),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              Row(
                children: <Widget>[
                  Container(
                    padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
                    decoration: BoxDecoration(
                      color: color.withValues(alpha: 0.18),
                      borderRadius: BorderRadius.circular(6),
                    ),
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        Icon(advisoryIcon(item.severity), size: 11, color: color),
                        const SizedBox(width: 4),
                        Text(
                          advisoryLabel(item.severity),
                          style: TextStyle(
                            fontSize: 11,
                            fontWeight: FontWeight.w600,
                            color: color,
                          ),
                        ),
                      ],
                    ),
                  ),
                  if (item.count > 1) ...<Widget>[
                    const SizedBox(width: 6),
                    Text(
                      '× ${item.count}',
                      style: TextStyle(
                        fontSize: 11,
                        color: LunacColors.textMuted,
                      ),
                    ),
                  ],
                  const Spacer(),
                  _PagerButton(
                    key: const ValueKey('ai-advisory-pager-prev'),
                    glyph: '←',
                    tooltip: '上一条',
                    enabled: index > 0,
                    onTap: () => _step(-1, total),
                  ),
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 6),
                    child: Text(
                      '${index + 1} / $total',
                      key: const ValueKey('ai-advisory-pager-label'),
                      style: TextStyle(
                        fontSize: 11.5,
                        color: LunacColors.textDim,
                      ),
                    ),
                  ),
                  _PagerButton(
                    key: const ValueKey('ai-advisory-pager-next'),
                    glyph: '→',
                    tooltip: '下一条',
                    enabled: index < total - 1,
                    onTap: () => _step(1, total),
                  ),
                  const SizedBox(width: 4),
                  _PagerButton(
                    key: const ValueKey('ai-advisory-questionnaire-close'),
                    glyph: '×',
                    tooltip: '关闭',
                    enabled: true,
                    onTap: () => widget.onClose?.call(),
                  ),
                ],
              ),
              const SizedBox(height: 6),
              Text(
                item.title,
                style: TextStyle(
                  fontSize: 13,
                  fontWeight: FontWeight.w600,
                  color: LunacColors.text,
                ),
              ),
              if (item.detail.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.only(top: 4),
                  child: SingleChildScrollView(
                    child: Text(
                      item.detail,
                      style: TextStyle(
                        fontSize: 12,
                        height: 1.45,
                        color: LunacColors.textMuted,
                      ),
                    ),
                  ),
                ),
              const SizedBox(height: 8),
              Row(
                mainAxisAlignment: MainAxisAlignment.end,
                children: <Widget>[
                  if (item.actionLabel != null && item.onAction != null)
                    _PagerButton(
                      key: const ValueKey('ai-advisory-questionnaire-action'),
                      glyph: item.actionLabel!,
                      tooltip: item.actionLabel!,
                      enabled: true,
                      onTap: () {
                        item.onAction!.call();
                        _ignoreCurrent(item);
                      },
                    ),
                  const SizedBox(width: 4),
                  _PagerButton(
                    key: const ValueKey('ai-advisory-questionnaire-mute'),
                    glyph: '不再提醒',
                    tooltip: '不再提醒这个分类',
                    enabled: true,
                    onTap: () => _muteCurrent(item),
                  ),
                  const SizedBox(width: 4),
                  _PagerButton(
                    key: const ValueKey('ai-advisory-questionnaire-ignore'),
                    glyph: '忽略当前',
                    tooltip: '忽略这条提醒',
                    enabled: true,
                    onTap: () => _ignoreCurrent(item),
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 翻页 / 动作共用的胶囊小按钮。
class _PagerButton extends StatelessWidget {
  const _PagerButton({
    super.key,
    required this.glyph,
    required this.tooltip,
    required this.enabled,
    required this.onTap,
  });

  final String glyph;
  final String tooltip;
  final bool enabled;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final color = enabled ? LunacColors.textDim : LunacColors.textMuted;
    return Tooltip(
      message: tooltip,
      waitDuration: const Duration(milliseconds: 500),
      child: MouseRegion(
        cursor: enabled ? SystemMouseCursors.click : SystemMouseCursors.basic,
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: enabled ? onTap : null,
          child: Container(
            constraints: const BoxConstraints(minWidth: 22, minHeight: 22),
            alignment: Alignment.center,
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
            child: Text(
              glyph,
              style: TextStyle(
                fontSize: 11.5,
                color: color,
                fontWeight: FontWeight.w500,
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// 供调用方算浮层位置用：顶栏高度 + 一点间距（不与 [math] 抢活，留个显式钩子）。
double advisoryOverlayTop(double headerBottom) => math.max(0, headerBottom);
