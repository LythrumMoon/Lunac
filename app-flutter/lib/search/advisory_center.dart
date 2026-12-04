// AI 助手的「提醒 / 通知中心」（CMD-123）。
//
// 边界：本文件**完全不碰** `ChatModel` 的审批 / 忙碌 / 停止状态 —— 它只认自己那
// 一份 `List<AdvisoryItem>`，任何外部想要提醒，都只调 `push()` 塞一条进来。
// 这样审批卡、忙碌指示与提醒徽标互不影响（零共享状态变量）。
//
// 落地件：
//   * [AdvisoryCenterController] —— 唯一状态源（排序 / 合并 / 持久化 / 3 秒 toast）
//   * [AiHeaderAdvisoryButton]   —— 顶栏左上角 `AI 助手` 胶囊（空态只是一行字）
//   * [AdvisoryToastBanner]      —— 顶栏下方的 3 秒浮动提醒
//   * [AdvisoryQuestionnaireOverlay] —— 顶栏下方左右翻页的问卷式浮层
//
// 持久化只走 `plugin_kv` 的 `ai` 命名空间（与 `mind_graph` / `terminal_panel` 同一档），
// 不新增任何包、不引任何裸色值（颜色一律取自 [LunacColors]）。
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';

import '../platform/plugin_kv.dart';
import '../theme.dart';

/// 提醒的严重程度。优先级：critical > warning > info。
enum AdvisorySeverity { critical, warning, info }

/// `plugin_kv` 里的归属命名空间（与 AI 面板其它状态同一档）。
const String kAdvisoryKvId = 'ai';

/// 「提醒总开关」的键（默认 `true`）。
const String kAdvisoryNotificationsKvKey = 'advisory_notifications_enabled';

/// 「已静音分类」的键（JSON 字符串数组）。
const String kAdvisoryMutedKvKey = 'advisory_muted_categories';

/// 悬停桥时长：从按钮挪进浮出的跨表，这 150ms 内不算「离开」。
const Duration kAdvisoryHoverBridgeDelay = Duration(milliseconds: 150);

/// 胶囊展开时长（与右上角那排按钮同一条曲线）。
const Duration kAdvisoryExpandDuration = Duration(milliseconds: 180);

/// 严重程度 -> 颜色。红 > 黄 > 绿。
Color advisoryColor(AdvisorySeverity severity) => switch (severity) {
  AdvisorySeverity.critical => LunacColors.danger,
  AdvisorySeverity.warning => LunacColors.warning,
  AdvisorySeverity.info => LunacColors.success,
};

/// 严重程度 -> 排序权重（越小越靠前）。
int advisoryRank(AdvisorySeverity severity) => switch (severity) {
  AdvisorySeverity.critical => 0,
  AdvisorySeverity.warning => 1,
  AdvisorySeverity.info => 2,
};

/// 严重程度 -> 中文短语（跨表每一行用）。
String advisoryLabel(AdvisorySeverity severity) => switch (severity) {
  AdvisorySeverity.critical => '严重警告',
  AdvisorySeverity.warning => '一般提醒',
  AdvisorySeverity.info => '建议提示',
};

/// 严重程度 -> 图标（critical / warning 用圈叹号，info 用圈 i）。
IconData advisoryIcon(AdvisorySeverity severity) => switch (severity) {
  AdvisorySeverity.critical || AdvisorySeverity.warning => Icons.error_outline,
  AdvisorySeverity.info => Icons.info_outline,
};

/// 一条提醒。
@immutable
class AdvisoryItem {
  const AdvisoryItem({
    required this.id,
    required this.categoryKey,
    required this.severity,
    required this.title,
    this.detail = '',
    this.actionLabel,
    this.onAction,
    this.count = 1,
    required this.createdAt,
    this.turnIndex,
  });

  final String id;

  /// 归并键：同键的提醒合成一条并把 [count] 累加（不刷屏）。
  final String categoryKey;
  final AdvisorySeverity severity;
  final String title;
  final String detail;
  final String? actionLabel;
  final VoidCallback? onAction;

  /// 累计出现次数（同 [categoryKey] 合并时 +1，默认 1）。
  final int count;
  final DateTime createdAt;

  /// 来自哪一轮对话（可空；纯展示信息）。
  final int? turnIndex;

  /// 合并：保留首条的时间与 id，次数 +1，其余字段用最新的。
  AdvisoryItem mergeInto(AdvisoryItem newer) => AdvisoryItem(
    id: id,
    categoryKey: categoryKey,
    severity: newer.severity,
    title: newer.title,
    detail: newer.detail,
    actionLabel: newer.actionLabel ?? actionLabel,
    onAction: newer.onAction ?? onAction,
    count: count + 1,
    createdAt: createdAt,
    turnIndex: newer.turnIndex ?? turnIndex,
  );
}

/// 提醒中心的唯一状态源。
class AdvisoryCenterController extends ChangeNotifier {
  AdvisoryCenterController({
    this.toastDuration = const Duration(seconds: 3),
    this._loadValue,
    this._saveValue,
  }) {
    _restore();
  }

  /// toast 停留时长（测试可调小；生产固定 3 秒）。
  final Duration toastDuration;

  /// 读写注入（测试用）；null ⇒ 走真实的 `plugin_kv`。
  final String? Function(String key)? _loadValue;
  final void Function(String key, Object? value)? _saveValue;

  final List<AdvisoryItem> _items = [];
  final Set<String> _muted = {};
  bool _notificationsEnabled = true;
  AdvisoryItem? _toast;
  Timer? _toastTimer;
  Duration _toastLeft = const Duration(seconds: 3);
  DateTime? _toastPausedAt;

  /// 当前全部提醒：先按严重程度、再按时间倒序（新的在上）。
  List<AdvisoryItem> get items => List<AdvisoryItem>.unmodifiable(_items);

  /// 提醒总开关。
  bool get notificationsEnabled => _notificationsEnabled;

  /// 已静音的归并键集合。
  Set<String> get mutedCategories => Set<String>.unmodifiable(_muted);

  /// 正在展示的 3 秒提醒（null ⇒ 没有）。
  AdvisoryItem? get activeToast => _toast;

  /// 最高严重程度；没有提醒时为 null。
  AdvisorySeverity? get highestSeverity {
    AdvisorySeverity? highest;
    for (final item in _items) {
      if (highest == null || advisoryRank(item.severity) < advisoryRank(highest)) {
        highest = item.severity;
      }
    }
    return highest;
  }

  /// 某一档严重程度的条数（跨表每行用）。
  int countFor(AdvisorySeverity severity) =>
      _items.where((item) => item.severity == severity).length;

  /// 塞一条提醒进来。
  ///
  /// 同 [AdvisoryItem.categoryKey] 合并；静音 / 总开关关闭时**依然记录**，
  /// 只是不弹 toast —— 徽标计数必须始终准确。
  void push(AdvisoryItem item) {
    final index = _items.indexWhere(
      (existing) => existing.categoryKey == item.categoryKey,
    );
    if (index >= 0) {
      _items[index] = _items[index].mergeInto(item);
    } else {
      _items.add(item);
    }
    _sort();
    if (_notificationsEnabled && !_muted.contains(item.categoryKey)) {
      _startToast(_firstOf(item.categoryKey));
    }
    notifyListeners();
  }

  /// 静音一个分类：不再弹 toast，但已记录的条目留在 [items] 里。
  void muteCategory(String categoryKey) {
    if (categoryKey.isEmpty || !_muted.add(categoryKey)) {
      return;
    }
    _persistMuted();
    if (_toast?.categoryKey == categoryKey) {
      _clearToast();
    }
    notifyListeners();
  }

  /// 取消静音。
  void unmuteCategory(String categoryKey) {
    if (!_muted.remove(categoryKey)) {
      return;
    }
    _persistMuted();
    notifyListeners();
  }

  /// 总开关（写盘后立即生效）。
  void setNotificationsEnabled(bool enabled) {
    if (_notificationsEnabled == enabled) {
      return;
    }
    _notificationsEnabled = enabled;
    _persist(_kvKeyNotifications, enabled);
    if (!enabled) {
      _clearToast();
    }
    notifyListeners();
  }

  /// 丢掉某一条提醒（问卷的「忽略当前」走这里）。
  void dismiss(String id) {
    final removed = _items.where((item) => item.id == id).toList();
    if (removed.isEmpty) {
      return;
    }
    _items.removeWhere((item) => item.id == id);
    if (_toast != null && removed.any((item) => item.id == _toast!.id)) {
      _clearToast();
    }
    notifyListeners();
  }

  /// 只关掉浮动的 toast（条目继续留在列表里）。
  void dismissToast() {
    if (_toast == null) {
      return;
    }
    _clearToast();
    notifyListeners();
  }

  /// 清空全部提醒。
  void clearAll() {
    if (_items.isEmpty && _toast == null) {
      return;
    }
    _items.clear();
    _clearToast();
    notifyListeners();
  }

  /// 鼠标停在 toast 上：3 秒倒计时暂停。
  void pauseToastTimer() {
    if (_toast == null || _toastTimer == null) {
      return;
    }
    _toastTimer!.cancel();
    _toastTimer = null;
    _toastPausedAt = DateTime.now();
  }

  /// 鼠标离开 toast：接着把剩下的时间走完。
  void resumeToastTimer() {
    if (_toast == null || _toastTimer != null) {
      return;
    }
    final pausedAt = _toastPausedAt;
    if (pausedAt != null) {
      _toastLeft -= DateTime.now().difference(pausedAt);
      _toastPausedAt = null;
    }
    if (_toastLeft <= Duration.zero) {
      _toastLeft = Duration.zero;
      dismissToast();
      return;
    }
    _toastTimer = Timer(_toastLeft, dismissToast);
  }

  @override
  void dispose() {
    _toastTimer?.cancel();
    _toastTimer = null;
    super.dispose();
  }

  // ── 内部 ──────────────────────────────────────────────────────────────
  String get _kvKeyNotifications => kAdvisoryNotificationsKvKey;

  AdvisoryItem _firstOf(String categoryKey) => _items.firstWhere(
    (item) => item.categoryKey == categoryKey,
    orElse: () => _items.last,
  );

  void _sort() => _items.sort((a, b) {
    final bySeverity = advisoryRank(a.severity) - advisoryRank(b.severity);
    if (bySeverity != 0) {
      return bySeverity;
    }
    return b.createdAt.compareTo(a.createdAt);
  });

  void _startToast(AdvisoryItem item) {
    _toastTimer?.cancel();
    _toast = item;
    _toastLeft = toastDuration;
    _toastPausedAt = null;
    _toastTimer = Timer(toastDuration, dismissToast);
  }

  void _clearToast() {
    _toastTimer?.cancel();
    _toastTimer = null;
    _toast = null;
    _toastPausedAt = null;
    _toastLeft = toastDuration;
  }

  void _restore() {
    final rawEnabled = _read(_kvKeyNotifications);
    if (rawEnabled != null) {
      _notificationsEnabled = rawEnabled != 'false';
    }
    final rawMuted = _read(kAdvisoryMutedKvKey);
    if (rawMuted != null && rawMuted.isNotEmpty) {
      try {
        final decoded = jsonDecode(rawMuted);
        if (decoded is List) {
          for (final entry in decoded) {
            if (entry is String && entry.isNotEmpty) {
              _muted.add(entry);
            }
          }
        }
      } catch (_) {
        // 存档坏了就当没静音过，不阻塞面板渲染。
      }
    }
  }

  String? _read(String key) {
    final injected = _loadValue;
    if (injected != null) {
      return injected(key);
    }
    final reply = readPluginKv(kAdvisoryKvId, key);
    if (!reply.ok || !reply.found) {
      return null;
    }
    final value = reply.value;
    return value?.toString();
  }

  void _persist(String key, Object? value) {
    final injected = _saveValue;
    if (injected != null) {
      injected(key, value);
      return;
    }
    writePluginKv(id: kAdvisoryKvId, key: key, value: value);
  }

  void _persistMuted() =>
      _persist(kAdvisoryMutedKvKey, _muted.toList(growable: false));
}

// ── 顶栏左上角的胶囊按钮 ──────────────────────────────────────────────────

/// 顶栏左上角的 `AI 助手`：没有提醒时只是一行字，有提醒才长成胶囊 + 徽标。
class AiHeaderAdvisoryButton extends StatefulWidget {
  const AiHeaderAdvisoryButton({
    super.key,
    required this.controller,
    required this.onOpenPanel,
    this.onOpenSeverity,
    this.hoverBridgeDelay = kAdvisoryHoverBridgeDelay,
    this.expandDuration = kAdvisoryExpandDuration,
    this.expandCurve = Curves.easeOutCubic,
  });

  final AdvisoryCenterController controller;

  /// 点按钮：打开问卷式浮层（看全部）。
  final VoidCallback onOpenPanel;

  /// 点跨表某一行：按严重程度直接跳进去。
  final void Function(AdvisorySeverity severity)? onOpenSeverity;

  /// 150ms 悬停桥：从按钮挪到浮出的跨表这段时间不算「离开」。
  final Duration hoverBridgeDelay;

  /// 展开时长（与右上角那排按钮同一条 `easeOutCubic`）。
  final Duration expandDuration;
  final Curve expandCurve;

  @override
  State<AiHeaderAdvisoryButton> createState() => _AiHeaderAdvisoryButtonState();
}

class _AiHeaderAdvisoryButtonState extends State<AiHeaderAdvisoryButton>
    with SingleTickerProviderStateMixin {
  final GlobalKey _anchorKey = GlobalKey();
  late final AnimationController _pop = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 260),
    value: 1,
  );
  OverlayEntry? _tableEntry;
  Timer? _bridge;
  bool _hovered = false;
  int _lastTotal = 0;

  @override
  void initState() {
    super.initState();
    _lastTotal = widget.controller.items.length;
    widget.controller.addListener(_onControllerChanged);
  }

  @override
  void didUpdateWidget(covariant AiHeaderAdvisoryButton oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      oldWidget.controller.removeListener(_onControllerChanged);
      _lastTotal = widget.controller.items.length;
      widget.controller.addListener(_onControllerChanged);
      _hideTable();
    }
  }

  @override
  void dispose() {
    widget.controller.removeListener(_onControllerChanged);
    _bridge?.cancel();
    _hideTable();
    _pop.dispose();
    super.dispose();
  }

  void _onControllerChanged() {
    final total = widget.controller.items.length;
    if (_lastTotal == 0 && total > 0) {
      // 0 -> >0 的第一次到达：弹一下。
      _pop.forward(from: 0);
    } else if (total == 0) {
      _hideTable();
      _hovered = false;
    }
    _lastTotal = total;
    if (mounted) {
      setState(() {});
      _tableEntry?.markNeedsBuild();
    }
  }

  void _cancelHide() {
    _bridge?.cancel();
    _bridge = null;
  }

  void _scheduleHide() {
    _cancelHide();
    _bridge = Timer(widget.hoverBridgeDelay, _hideTable);
  }

  void _hideTable() {
    _cancelHide();
    final entry = _tableEntry;
    _tableEntry = null;
    entry?.remove();
    if (mounted && _hovered) {
      setState(() => _hovered = false);
    } else {
      _hovered = false;
    }
  }

  void _showTable() {
    if (_tableEntry != null || widget.controller.items.isEmpty) {
      return;
    }
    final anchor = _anchorKey.currentContext?.findRenderObject();
    if (anchor is! RenderBox || !anchor.hasSize) {
      return;
    }
    final overlay = Overlay.maybeOf(context, rootOverlay: true);
    if (overlay == null) {
      return;
    }
    final origin = anchor.localToGlobal(Offset.zero);
    final entry = OverlayEntry(
      builder: (_) => Positioned(
        left: origin.dx,
        top: origin.dy + anchor.size.height + 6,
        child: MouseRegion(
          onEnter: (_) => _cancelHide(),
          onExit: (_) => _scheduleHide(),
          child: _AdvisoryBreakdownTable(
            controller: widget.controller,
            onPick: _pickSeverity,
          ),
        ),
      ),
    );
    _tableEntry = entry;
    overlay.insert(entry);
  }

  void _pickSeverity(AdvisorySeverity severity) {
    _hideTable();
    widget.onOpenSeverity?.call(severity);
  }

  @override
  Widget build(BuildContext context) {
    final items = widget.controller.items;
    final severity = widget.controller.highestSeverity;
    if (items.isEmpty || severity == null) {
      return Text(
        'AI 助手',
        key: const ValueKey('ai-advisory-plain-label'),
        style: TextStyle(
          fontSize: 13,
          fontWeight: FontWeight.w500,
          color: LunacColors.textDim,
        ),
      );
    }
    final color = advisoryColor(severity);
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) {
        _cancelHide();
        setState(() => _hovered = true);
        _showTable();
      },
      onExit: (_) => _scheduleHide(),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: widget.onOpenPanel,
        child: ScaleTransition(
          scale: CurvedAnimation(parent: _pop, curve: Curves.easeOutBack),
          child: AnimatedContainer(
            key: _anchorKey,
            duration: widget.expandDuration,
            curve: widget.expandCurve,
            padding: EdgeInsets.fromLTRB(_hovered ? 10 : 8, 5, _hovered ? 6 : 7, 5),
            decoration: BoxDecoration(
              border: Border.all(color: LunacColors.border),
              borderRadius: BorderRadius.circular(999),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Text(
                  'AI 助手',
                  style: TextStyle(
                    fontSize: 13,
                    fontWeight: FontWeight.w500,
                    color: _hovered ? LunacColors.text : LunacColors.textDim,
                  ),
                ),
                const SizedBox(width: 6),
                _AdvisoryBadge(
                  color: color,
                  severity: severity,
                  count: items.length,
                  showIcon: _hovered,
                  duration: widget.expandDuration,
                  curve: widget.expandCurve,
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// 胶囊里那颗实心圆徽标：常态只显示数字，悬停时多一颗圈形图标。
class _AdvisoryBadge extends StatelessWidget {
  const _AdvisoryBadge({
    required this.color,
    required this.severity,
    required this.count,
    required this.showIcon,
    required this.duration,
    required this.curve,
  });

  final Color color;
  final AdvisorySeverity severity;
  final int count;
  final bool showIcon;
  final Duration duration;
  final Curve curve;

  @override
  Widget build(BuildContext context) {
    return AnimatedContainer(
      duration: duration,
      curve: curve,
      padding: EdgeInsets.symmetric(horizontal: showIcon ? 6 : 5, vertical: 2),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.85),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          AnimatedSize(
            duration: duration,
            curve: curve,
            child: showIcon
                ? Padding(
                    padding: const EdgeInsets.only(right: 3),
                    child: Icon(
                      advisoryIcon(severity),
                      size: 11,
                      color: LunacColors.background,
                    ),
                  )
                : const SizedBox.shrink(),
          ),
          Text(
            '$count',
            key: const ValueKey('ai-advisory-badge-count'),
            style: TextStyle(
              fontSize: 11,
              height: 1.1,
              fontWeight: FontWeight.w700,
              color: LunacColors.background,
            ),
          ),
        ],
      ),
    );
  }
}

/// 悬停浮出的跨表：每个非零严重程度一行。
class _AdvisoryBreakdownTable extends StatelessWidget {
  const _AdvisoryBreakdownTable({required this.controller, required this.onPick});

  final AdvisoryCenterController controller;
  final void Function(AdvisorySeverity severity) onPick;

  @override
  Widget build(BuildContext context) {
    final rows = <Widget>[];
    for (final severity in AdvisorySeverity.values) {
      final count = controller.countFor(severity);
      if (count <= 0) {
        continue;
      }
      final color = advisoryColor(severity);
      rows.add(
        MouseRegion(
          cursor: SystemMouseCursors.click,
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: () => onPick(severity),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Container(
                    width: 16,
                    height: 16,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: color.withValues(alpha: 0.22),
                      borderRadius: BorderRadius.circular(5),
                    ),
                    child: Icon(
                      advisoryIcon(severity),
                      size: 11,
                      color: color,
                    ),
                  ),
                  const SizedBox(width: 8),
                  Text(
                    advisoryLabel(severity),
                    key: ValueKey<String>('ai-advisory-row-${severity.name}'),
                    style: TextStyle(fontSize: 12, color: LunacColors.textDim),
                  ),
                  const SizedBox(width: 6),
                  Text(
                    '· $count',
                    style: TextStyle(
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                      color: color,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      );
    }
    return Material(
      color: Colors.transparent,
      child: Container(
        decoration: BoxDecoration(
          color: LunacColors.surfaceRaised,
          borderRadius: BorderRadius.circular(10),
          border: Border.all(color: LunacColors.border),
          boxShadow: <BoxShadow>[
            BoxShadow(
              color: LunacColors.shadow.withValues(alpha: 0.5),
              blurRadius: 18,
              offset: const Offset(0, 6),
            ),
          ],
        ),
        padding: const EdgeInsets.symmetric(vertical: 4),
        child: Column(mainAxisSize: MainAxisSize.min, children: rows),
      ),
    );
  }
}
