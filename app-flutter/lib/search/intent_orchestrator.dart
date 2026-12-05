// 意图编排：把「一句话里塞了好几件事」的输入收敛成微工单（CMD-127A）。
//
// 边界：本文件不碰 `ChatModel` / 会话发送链路，只提供
//   * [classifyPromptIntent] —— 判定直发还是走编排；
//   * [splitIntoSubtasks] / [formatConvergedPrompt] —— 纯函数，拆解与格式化；
//   * [ConvergedPlanController] —— 5 秒「吞并窗口」（burst coalescing）状态机；
//   * [ConvergedTaskCard] —— 深色卡片的可视化，hover 即暂停倒计时。
//
// 颜色一律取自 [LunacColors]，本文件零硬编码色值。
import 'dart:async';

import 'package:flutter/material.dart';

import '../theme.dart';

/// 意图轨道：直发（一句话一件事）还是编排（多件事收敛成微工单）。
enum IntentTrack { direct, orchestrated }

/// 多意图连接词（长度 > 100 时用来数「几件事」）。
const List<String> kMultiIntentConnectors = <String>[
  '并且',
  '还有',
  '顺便',
  '另外',
  '以及',
  '同时',
  '此外',
  '然后',
  '其次',
  'also',
];

/// 短查询阈值：不超过这个长度且没有编号结构的算单意图。
const int kDirectTrimmedLength = 60;

/// 长文本阈值：超过它才按连接词数量判定。
const int kLongTrimmedLength = 100;

/// 拆解结果上限（再多也不拆，避免卡片无限长）。
const int kMaxSubtasks = 8;

/// 默认吞并窗口（秒）。
const int kConvergeCountdownSeconds = 5;

/// 初始清单块（CMD-129A）的字符预算：超出就退成压缩写法，别让「让模型建清单」
/// 这一步自己变成新的提示词膨胀源。
const int kMaxTodoSeedBlockChars = 1200;

/// 单条清单项的字符上限：清单是索引，不是正文，长条目在提示词里截断。
const int kMaxTodoSeedItemChars = 120;

final RegExp _slashCommand = RegExp(r'^/[A-Za-z][\w-]*');
final RegExp _numberedDot = RegExp(r'(?<!\d)1\s*[.、)]');
final RegExp _numberedDot2 = RegExp(r'(?<!\d)2\s*[.、)]');
final RegExp _circledOne = RegExp('[①]');
final RegExp _circledTwo = RegExp('[②]');

/// 判定这条输入该直发还是走编排。
IntentTrack classifyPromptIntent(String text, {int attachmentCount = 0}) {
  final trimmed = text.trim();
  if (_slashCommand.hasMatch(trimmed)) {
    return IntentTrack.direct;
  }
  // 编号多事项：1. + 2. / 1、+ 2、/ ① + ②
  final numbered =
      (_numberedDot.hasMatch(trimmed) && _numberedDot2.hasMatch(trimmed)) ||
      (_circledOne.hasMatch(trimmed) && _circledTwo.hasMatch(trimmed));
  if (numbered) {
    return IntentTrack.orchestrated;
  }
  if (trimmed.length > kLongTrimmedLength) {
    final hits = kMultiIntentConnectors
        .where((String c) => trimmed.toLowerCase().contains(c))
        .length;
    if (hits >= 2) {
      return IntentTrack.orchestrated;
    }
  }
  if (attachmentCount >= 2 && trimmed.isNotEmpty) {
    return IntentTrack.orchestrated;
  }
  if (trimmed.length <= kDirectTrimmedLength && attachmentCount <= 1) {
    return IntentTrack.direct;
  }
  return IntentTrack.direct;
}

/// 微工单的一项。
class ConvergedSubtask {
  ConvergedSubtask({
    required this.id,
    required this.title,
    this.detail = '',
    this.enabled = true,
  });

  final String id;
  String title;
  String detail;
  bool enabled;

  /// 卡片上展示的正文（detail 为空时退回 title）。
  String get body => detail.trim().isEmpty ? title : detail;
}

/// 一次收敛出来的完整计划。
class ConvergedPlan {
  ConvergedPlan({
    required this.rawMessages,
    required this.attachments,
    required this.subtasks,
  });

  final List<String> rawMessages;
  final List<String> attachments;
  final List<ConvergedSubtask> subtasks;

  /// 原始输入拼成的一段话（「原样直发」用）。
  String get rawText => rawMessages.where((String m) => m.trim().isNotEmpty).join('\n');

  /// 下发给 `core-agent` 的确定性初始清单（CMD-129A）：只有启用的项。
  ///
  /// 顺序 = 卡片顺序，内容 = [ConvergedSubtask.body] 压平后的单行文本；
  /// 这是 `TodoWrite` 的唯一事实源，前端预填的待办条也用同一份。
  List<String> get seedTodoItems => <String>[
    for (final s in subtasks)
      if (s.enabled) _seedItemText(s.body),
  ];
}

/// 按编号项 / 多行短横 / 多意图连接词拆成微工单（最多 [kMaxSubtasks] 条）。
List<ConvergedSubtask> splitIntoSubtasks(String text) {
  final raw = text.trim();
  if (raw.isEmpty) {
    return <ConvergedSubtask>[];
  }
  final pieces = <String>[];
  final lines = raw.split(RegExp(r'\r?\n'));
  for (final line in lines) {
    final stripped = line
        .trim()
        .replaceFirst(RegExp(r'^\s*(?:\d{1,2}\s*[.、)]|[①②③④⑤⑥⑦⑧⑨⑩]|[-*•])\s*'), '');
    if (stripped.trim().isEmpty) {
      continue;
    }
    pieces.add(stripped.trim());
  }
  // 没有多行结构时，再按多意图连接词切。
  if (pieces.length <= 1) {
    var working = raw;
    for (final c in kMultiIntentConnectors) {
      working = working.replaceAll(c, '\n');
    }
    final split = working
        .split('\n')
        .map((String s) => s.trim())
        .where((String s) => s.isNotEmpty)
        .toList();
    if (split.length > 1) {
      pieces
        ..clear()
        ..addAll(split);
    }
  }
  final capped = pieces.take(kMaxSubtasks).toList();
  return <ConvergedSubtask>[
    for (var i = 0; i < capped.length; i++)
      ConvergedSubtask(
        id: 'sub-${i + 1}',
        title: _titleOf(capped[i]),
        detail: capped[i],
      ),
  ];
}

String _titleOf(String text) {
  final flat = text.replaceAll(RegExp(r'\s+'), ' ').trim();
  if (flat.length <= 18) {
    return flat;
  }
  return '${flat.substring(0, 18)}…';
}

/// 清单项的规范写法：压成单行，超长截断（清单是索引，不是正文）。
String _seedItemText(String text) {
  final flat = text.replaceAll(RegExp(r'\s+'), ' ').trim();
  if (flat.length <= kMaxTodoSeedItemChars) {
    return flat;
  }
  return '${flat.substring(0, kMaxTodoSeedItemChars - 1)}…';
}

/// 初始清单块（CMD-129A）：确定性、零随机，同样的计划永远得到同样的字节。
///
/// 作用：在派发结构化提示词时就把清单钉死，让 `core-agent` 先 `TodoWrite`
/// 再动手，前端的待办条与后端清单因此同源，不再各写各的。
String formatTodoSeedBlock(ConvergedPlan plan) {
  final items = plan.seedTodoItems;
  if (items.isEmpty) {
    return '';
  }
  final kept = <String>[];
  var used = 0;
  for (final item in items) {
    final cost = item.length + 8;
    if (kept.isNotEmpty && used + cost > kMaxTodoSeedBlockChars) {
      break;
    }
    kept.add(item);
    used += cost;
  }
  final buffer = StringBuffer()
    ..writeln('初始清单（动手前先调用 TodoWrite 建好，逐项推进，别改写措辞）：');
  for (var i = 0; i < kept.length; i++) {
    buffer.writeln(
      '${i + 1}. [${i == 0 ? 'in_progress' : 'pending'}] ${kept[i]}',
    );
  }
  if (kept.length < items.length) {
    buffer.writeln('（其余 ${items.length - kept.length} 项按上面的顺序自行续写）');
  }
  buffer.writeln('- 每完成一项立刻把该项改成 completed 再动下一项；');
  buffer.writeln('- 清单项与上面的微工单编号一一对应，不增不减。');
  return buffer.toString().trim();
}

/// 把启用的微工单格式化成一段微工单提示词。
String formatConvergedPrompt(ConvergedPlan plan) {
  final active = plan.subtasks.where((ConvergedSubtask s) => s.enabled).toList();
  final buffer = StringBuffer()
    ..writeln('请按微工单逐项执行，每完成一项先自检再进入下一项：');
  for (var i = 0; i < active.length; i++) {
    buffer.writeln('${i + 1}. ${active[i].body}');
  }
  buffer
    ..writeln()
    ..writeln('要求：')
    ..writeln('- 严格按编号顺序，一项一项做，做完一项再开始下一项；')
    ..writeln('- 每项完成后做一次验证（命令 / 读文件 / 跑测试），确认无误再继续；')
    ..writeln('- 最后给一份逐项结论，说明每项做了什么、验证结果如何。');
  final seed = formatTodoSeedBlock(plan);
  if (seed.isNotEmpty) {
    buffer
      ..writeln()
      ..writeln(seed);
  }
  return buffer.toString().trim();
}

/// 吞并窗口控制器：暂存 → 5 秒倒计时 → 自动下发。
class ConvergedPlanController extends ChangeNotifier {
  ConvergedPlanController({this.countdownSeconds = kConvergeCountdownSeconds});

  /// 倒计时起点（秒）。
  final int countdownSeconds;

  ConvergedPlan? activePlan;
  int secondsRemaining = kConvergeCountdownSeconds;
  bool paused = false;
  bool editing = false;

  Timer? _timer;
  void Function(String prompt, List<String> attachments)? _onDispatch;

  /// 最近一次真正下发时钉住的清单项（CMD-129A）。
  ///
  /// `executeNow()` 是「先取消再派发」，回调触发时 [activePlan] 已经清空，
  /// 所以派发前把清单快照留在这里，面板据此立刻预填待办条。
  List<String> lastDispatchedTodoItems = const <String>[];

  /// 最近一次派发是不是按微工单下发（`executeNow` 为真，`sendRawNow` 为假）。
  ///
  /// 用户 2026-12-05 口径：只有编排派发的气泡才换成「只显示清单」的特殊形态；
  /// 「原样直发」发的是用户自己的话，必须还是普通气泡。
  bool lastDispatchWasOrchestrated = false;

  /// 最近一次派发对应的**用户原始输入**（只进气泡的悬浮浮窗，不上屏）。
  String lastDispatchedOriginal = '';

  /// 是否有待下发的计划。
  bool get hasPlan => activePlan != null;

  /// 暂存计划并启动 1s 倒计时（5 → 0 自动下发）。
  void stage(
    String text,
    List<String> attachments, {
    required void Function(String prompt, List<String> attachments) onDispatch,
  }) {
    _onDispatch = onDispatch;
    final subtasks = splitIntoSubtasks(text);
    activePlan = ConvergedPlan(
      rawMessages: <String>[text],
      attachments: List<String>.of(attachments),
      subtasks: subtasks.isEmpty
          ? <ConvergedSubtask>[
              ConvergedSubtask(id: 'sub-1', title: _titleOf(text), detail: text.trim()),
            ]
          : subtasks,
    );
    secondsRemaining = countdownSeconds;
    paused = false;
    editing = false;
    _restartTimer();
    notifyListeners();
  }

  /// 追发补充：合并文本、去重附件、追加新微工单，倒计时回到起点。
  void absorbFollowUp(String text, List<String> attachments) {
    final plan = activePlan;
    final incoming = text.trim();
    if (plan == null) {
      return;
    }
    if (incoming.isNotEmpty) {
      plan.rawMessages.add(incoming);
      final fresh = splitIntoSubtasks(incoming);
      final seen = plan.subtasks.map((ConvergedSubtask s) => s.detail.trim()).toSet();
      for (final item in fresh) {
        if (seen.add(item.detail.trim())) {
          plan.subtasks.add(
            ConvergedSubtask(
              id: 'sub-${plan.subtasks.length + 1}',
              title: item.title,
              detail: item.detail,
            ),
          );
        }
      }
      if (plan.subtasks.length > kMaxSubtasks) {
        plan.subtasks.removeRange(kMaxSubtasks, plan.subtasks.length);
      }
    }
    for (final path in attachments) {
      if (!plan.attachments.contains(path)) {
        plan.attachments.add(path);
      }
    }
    secondsRemaining = countdownSeconds;
    paused = false;
    _restartTimer();
    notifyListeners();
  }

  void pauseCountdown() {
    if (paused || activePlan == null) {
      return;
    }
    paused = true;
    _timer?.cancel();
    _timer = null;
    notifyListeners();
  }

  void resumeCountdown() {
    if (!paused || activePlan == null) {
      return;
    }
    paused = false;
    _restartTimer();
    notifyListeners();
  }

  void toggleEditing() {
    editing = !editing;
    notifyListeners();
  }

  void toggleSubtask(String id) {
    final plan = activePlan;
    if (plan == null) {
      return;
    }
    for (final s in plan.subtasks) {
      if (s.id == id) {
        s.enabled = !s.enabled;
      }
    }
    notifyListeners();
  }

  void updateSubtaskDetail(String id, String detail) {
    final plan = activePlan;
    if (plan == null) {
      return;
    }
    for (final s in plan.subtasks) {
      if (s.id == id) {
        s
          ..detail = detail
          ..title = _titleOf(detail);
      }
    }
    notifyListeners();
  }

  /// 立刻按微工单下发。
  void executeNow() {
    final plan = activePlan;
    if (plan == null) {
      return;
    }
    final prompt = formatConvergedPrompt(plan);
    final attachments = List<String>.of(plan.attachments);
    lastDispatchedTodoItems = List<String>.unmodifiable(plan.seedTodoItems);
    lastDispatchWasOrchestrated = true;
    lastDispatchedOriginal = plan.rawText;
    cancel();
    _onDispatch?.call(prompt, attachments);
  }

  /// 原样直发（不拆解）。
  void sendRawNow() {
    final plan = activePlan;
    if (plan == null) {
      return;
    }
    final raw = plan.rawText;
    final attachments = List<String>.of(plan.attachments);
    // 原样直发不下清单：用户要的就是原文照发。
    lastDispatchedTodoItems = const <String>[];
    lastDispatchWasOrchestrated = false;
    lastDispatchedOriginal = '';
    cancel();
    _onDispatch?.call(raw, attachments);
  }

  /// 取消并清空（不发任何东西）。
  void cancel() {
    _timer?.cancel();
    _timer = null;
    activePlan = null;
    paused = false;
    editing = false;
    secondsRemaining = countdownSeconds;
    notifyListeners();
  }

  void _restartTimer() {
    _timer?.cancel();
    _timer = Timer.periodic(const Duration(seconds: 1), (Timer timer) {
      if (activePlan == null) {
        timer.cancel();
        _timer = null;
        return;
      }
      if (paused) {
        return;
      }
      secondsRemaining--;
      if (secondsRemaining <= 0) {
        secondsRemaining = 0;
        notifyListeners();
        executeNow();
        return;
      }
      notifyListeners();
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    _timer = null;
    _onDispatch = null;
    super.dispose();
  }
}

/// 收敛后的微工单卡片。
class ConvergedTaskCard extends StatelessWidget {
  const ConvergedTaskCard({
    super.key,
    required this.controller,
    this.onHoverChanged,
  });

  final ConvergedPlanController controller;

  /// hover 变化回调（测试与外部可选接入）。
  final ValueChanged<bool>? onHoverChanged;

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: controller,
      builder: (BuildContext context, Widget? _) {
        final plan = controller.activePlan;
        if (plan == null) {
          return const SizedBox.shrink();
        }
        return MouseRegion(
          onEnter: (_) {
            controller.pauseCountdown();
            onHoverChanged?.call(true);
          },
          onExit: (_) {
            controller.resumeCountdown();
            onHoverChanged?.call(false);
          },
          child: _card(context, plan),
        );
      },
    );
  }

  Widget _card(BuildContext context, ConvergedPlan plan) {
    return ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 1400),
      child: Container(
        decoration: BoxDecoration(
          color: LunacColors.surfaceRaised,
          borderRadius: BorderRadius.circular(10),
          border: Border.all(color: LunacColors.border),
        ),
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            _header(plan),
            const SizedBox(height: 8),
            _body(plan),
            const SizedBox(height: 10),
            _footer(),
          ],
        ),
      ),
    );
  }

  Widget _header(ConvergedPlan plan) {
    final String badge = controller.paused
        ? '已暂停 · 可继续补充发送'
        : '${controller.secondsRemaining}s 后自动执行';
    return Row(
      children: <Widget>[
        Icon(Icons.auto_awesome_outlined, size: 15, color: LunacColors.accent),
        const SizedBox(width: 6),
        Expanded(
          child: Text(
            '已自动整理为 ${plan.subtasks.where((ConvergedSubtask s) => s.enabled).length} 项微工单',
            key: const ValueKey('converged-header-title'),
            style: TextStyle(
              fontSize: 12.5,
              fontWeight: FontWeight.w600,
              color: LunacColors.text,
            ),
          ),
        ),
        Container(
          key: const ValueKey('converged-countdown-badge'),
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
          decoration: BoxDecoration(
            color: LunacColors.accent.withValues(alpha: 0.12),
            borderRadius: BorderRadius.circular(6),
            border: Border.all(color: LunacColors.accent.withValues(alpha: 0.40)),
          ),
          child: Text(
            badge,
            style: TextStyle(fontSize: 11.5, color: LunacColors.textDim),
          ),
        ),
      ],
    );
  }

  Widget _body(ConvergedPlan plan) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        for (var i = 0; i < plan.subtasks.length; i++) _row(i, plan.subtasks[i]),
      ],
    );
  }

  Widget _row(int index, ConvergedSubtask item) {
    final Color tint = item.enabled ? LunacColors.text : LunacColors.textMuted;
    return Padding(
      key: ValueKey<String>('converged-subtask-${item.id}'),
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          GestureDetector(
            onTap: () => controller.toggleSubtask(item.id),
            child: Padding(
              padding: const EdgeInsets.only(top: 1, right: 8),
              child: Icon(
                item.enabled
                    ? Icons.check_box_outlined
                    : Icons.check_box_outline_blank,
                size: 15,
                color: item.enabled ? LunacColors.accent : LunacColors.textMuted,
              ),
            ),
          ),
          SizedBox(
            width: 20,
            child: Text(
              '${index + 1}.',
              style: TextStyle(fontSize: 12.5, color: LunacColors.textMuted),
            ),
          ),
          Expanded(
            child: controller.editing
                ? TextFormField(
                    key: ValueKey<String>('converged-edit-${item.id}'),
                    initialValue: item.body,
                    maxLines: null,
                    style: TextStyle(fontSize: 12.5, color: LunacColors.text),
                    decoration: const InputDecoration(hintText: '微调这一项'),
                    onChanged: (String value) =>
                        controller.updateSubtaskDetail(item.id, value),
                  )
                : Text(
                    item.body,
                    style: TextStyle(fontSize: 12.5, height: 1.4, color: tint),
                  ),
          ),
        ],
      ),
    );
  }

  Widget _footer() {
    return Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: <Widget>[
        FilledButton(
          key: const ValueKey('converged-execute-now'),
          onPressed: controller.executeNow,
          child: const Text('立即执行'),
        ),
        OutlinedButton(
          key: const ValueKey('converged-toggle-editing'),
          onPressed: controller.toggleEditing,
          child: Text(controller.editing ? '完成编辑' : '编辑微调'),
        ),
        OutlinedButton(
          key: const ValueKey('converged-send-raw'),
          onPressed: controller.sendRawNow,
          child: const Text('原样直发'),
        ),
        TextButton(
          key: const ValueKey('converged-cancel'),
          onPressed: controller.cancel,
          child: const Text('取消'),
        ),
      ],
    );
  }
}
