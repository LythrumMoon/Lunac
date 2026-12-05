// M2 对话流的纯数据模型：把 stream-json 事件折叠成可渲染的条目。
//
// 为什么单独一层（不在 UI 里做）：
//   · 事件形状（增量 / 整包 / 工具输出 / 审批）只在协议一处定义，UI 只管画；
//   · 纯 Dart、不碰 FFI，单测可以直接喂事件断言折叠结果。
//
// 关键去重：`--include-partial-messages` 会先给 `stream_event` 增量、随后再给
// `assistant` 整包。文本 / 思考以整包为准（覆盖增量），工具调用只在整包里出现一次，
// 因此界面不会出现「同一段话说两遍」。
import 'dart:convert';

import 'package:flutter/foundation.dart' show visibleForTesting;

import 'canonical_path.dart';
// ── 上下文水位（§待办 3-28.8）─────────────────────────────────────────
//
// 三档的**真实数值**只有 agent 一处定义（`core-agent/src/main.rs` 的
// `ELIDE_RATIO = 0.85` / `DROP_RATIO = 0.95`），经 `system/init` 下发给界面；
// 这里的两个 fallback 只在「agent 太旧、没上报」时兜底，且只在 `contextLimit > 0`
// 的前提下才会被用到（老 agent 连预算都不报 ⇒ 水位条根本不画）。
const double contextElideFallback = 0.85;
const double contextDropFallback = 0.95;

/// 预警档（纯界面语义，**不是**压缩触发点）：到这条线就先告诉用户
/// 「下一次可能压缩，会改写前缀缓存」，压缩本身仍只看 agent 的 0.85 / 0.95。
const double contextWatchRatio = 0.60;

/// 水位的四档（`none` = 没有预算或还没发过请求）。
enum ContextLevel { none, calm, watch, elide, drop }

/// 按实测水位定档。`ratio` 传 null = 无数据。
///
/// 顺序必须是 **drop → elide → watch**：阈值相等时（比如 agent 把两档配成同一个数）
/// 取更危险的那一档，宁可提前提示也不要「明明要丢了还显示平静」。
ContextLevel contextLevelOf(
  double? ratio, {
  double elideRatio = contextElideFallback,
  double dropRatio = contextDropFallback,
}) {
  if (ratio == null) {
    return ContextLevel.none;
  }
  if (ratio >= dropRatio) {
    return ContextLevel.drop;
  }
  if (ratio >= elideRatio) {
    return ContextLevel.elide;
  }
  if (ratio >= contextWatchRatio) {
    return ContextLevel.watch;
  }
  return ContextLevel.calm;
}

/// 失败三要素（§待办 3-28.4）：**哪一步没成 / 最可能的原因 / 用户可以做什么**。
///
/// 为什么要有这一层：以前工具失败只显示结果首行（`✗ 工具失败: xxx`），系统旁注也只有
/// 一句结论 —— 用户既不知道「哪一步」也不知道「下一步做什么」。三要素是同一个形状，
/// 失败卡与出错旁注共用。
class FailureHint {
  const FailureHint({
    required this.step,
    required this.cause,
    required this.next,
  });

  /// 哪一步没成（含工具名）。
  final String step;

  /// 最可能的原因（**只写能判定的**，判不出就给笼统说法，不猜）。
  final String cause;

  /// 用户可以做什么。
  final String next;
}

/// 把一条失败文本归到「三要素」；认不出时给通用三段（不返回 null，除非根本没有文本）。
///
/// **原始状态码 / URL / JSON 不进来**：这里只做关键词判定（`forbidden.md` §禁用 59
/// 要求原始错误只进日志）；判定用的字符串只在内部用，不出现在返回文案里。
/// 顺序是「越具体越先」：审批被拒 → 工作区锁 → 超时 → 限流 → 上下文超限 → 鉴权 →
/// 网络 → 权限 → 命令不存在 → 文件不存在 → 服务端 → 通用。
FailureHint? failureHintFor({
  required String toolName,
  required String text,
  bool genericFallback = true,
}) {
  final raw = text.trim();
  if (raw.isEmpty) {
    return null;
  }
  final body = raw.startsWith('⚠') ? raw.substring(1).trim() : raw;
  final lower = body.toLowerCase();
  final tool = toolName.trim().isEmpty ? '这一步' : toolName.trim();
  bool has(List<String> needles) =>
      needles.any((n) => lower.contains(n.toLowerCase()));

  if (has(['user denied', 'denied this action', '用户拒绝', '审批被拒'])) {
    return FailureHint(
      step: '$tool 没有执行（审批被拒）',
      cause: '这次调用需要你批准，而它被拒绝了',
      next: '确认无误后重发，并在审批卡上点「允许」；只读操作可以先让我解释清楚再做',
    );
  }
  if (has(['工作区锁', 'workspace lock', 'workspace-lock', '另一个 lunac'])) {
    return FailureHint(
      step: '$tool 没有拿到工作区',
      cause: '这个工作区正被另一个会话 / 进程占用（同一个工作区只允许一个写者）',
      next: '关掉另一个正在跑的会话，或在设置里换一个工作区后重试',
    );
  }
  if (has(['timed out', 'timeout', 'etimedout', '超时'])) {
    return FailureHint(
      step: '$tool 没有在时限内完成',
      cause: '对端迟迟没有响应（网络慢 / 服务端排队 / 命令本身卡住）',
      next: '稍后重试；命令类的可以拆小或先只读试跑一次，确认是慢还是卡死',
    );
  }
  if (has(['429', 'rate limit', 'rate_limit', 'too many requests', '限流'])) {
    return FailureHint(
      step: '$tool 的请求被端点挡回',
      cause: '短时间内请求太多（触发了端点的速率限制）',
      next: '等几十秒再重试；连续出现就降低并发、或换一个模型 / 端点',
    );
  }
  if (has([
    'context length',
    'context_length_exceeded',
    'prompt is too long',
    'too many tokens',
    '上下文超',
    '超出上下文',
  ])) {
    return FailureHint(
      step: '这次请求没能发出去',
      cause: '上下文已经超过模型的窗口上限',
      next: '用「更多 → 压缩上下文」压一次，或开一个新会话只带必要文件',
    );
  }
  if (has([
        'unauthorized',
        'invalid api key',
        'invalid_api_key',
        'incorrect api key',
        'token is not set',
        'api key is not set',
        'key is not set',
        '鉴权失败',
        '密钥无效',
      ]) ||
      // 只认独立的 401 / 403（工具输出里的数字太多，`contains('401')` 会误判）。
      RegExp(r'\b40[13]\b').hasMatch(lower)) {
    return FailureHint(
      step: '这次请求没有发出去（鉴权失败）',
      cause: '端点不接受当前的密钥 / 模型配置（或根本没配）',
      next: '到「AI 设置 → 模型」检查 Base URL / API Key / 模型名，保存后点「重试」',
    );
  }
  if (has([
    'econnrefused',
    'econnreset',
    'enotfound',
    'getaddrinfo',
    'failed to lookup',
    '连接被拒绝',
    '网络不可达',
    '连接失败',
  ])) {
    return FailureHint(
      step: '$tool 连不上目标',
      cause: '网络不通、域名解析失败，或对端端口没有在监听',
      next: '确认地址与端口正确、网络可达；本地服务类先看它是否已经启动',
    );
  }
  if (has([
    'eacces',
    'eperm',
    'access is denied',
    'permission denied',
    '拒绝访问',
    '权限不足',
  ])) {
    return FailureHint(
      step: '$tool 被系统拒绝',
      cause: '当前用户对目标文件 / 目录没有权限（或文件被占用）',
      next: '换一个有权限的路径，或先关掉占用该文件的程序；不要用提权来绕过',
    );
  }
  if (has([
    'command not found',
    '不是内部或外部命令',
    'not recognized as an internal or external command',
    '无法识别',
    'no such command',
  ])) {
    return FailureHint(
      step: '$tool 要跑的命令不存在',
      cause: '命令名拼错，或这个工具没有安装 / 不在 PATH 里',
      next: '确认命令名，或在机器上装好它再重试（也可以让我先列一下可用命令）',
    );
  }
  if (has([
    'no such file',
    'enoent',
    'cannot find path',
    '找不到路径',
    '找不到文件',
    '系统找不到指定的',
    'does not exist',
  ])) {
    return FailureHint(
      step: '$tool 找不到目标文件 / 目录',
      cause: '路径写错、文件被移动或删除（也可能是工作区换过）',
      next: '让我先列一下目录确认路径，再重试这一步',
    );
  }
  if (has([
    'internal server error',
    'bad gateway',
    'service unavailable',
    'gateway timeout',
    'overloaded',
    '服务端错误',
  ])) {
    return FailureHint(
      step: '$tool 的请求被服务端拒绝',
      cause: '端点自己出错了（过载 / 临时故障），不是你的操作有问题',
      next: '过一会儿重试；持续出现就换端点或稍后再用',
    );
  }
  if (!genericFallback) {
    // 认不出具体类别时**不编**三段：调用方（比如出错旁注）本来就有一句人话可显示。
    return null;
  }
  return FailureHint(
    step: '$tool 没有成功',
    cause: '工具返回了错误（具体原因见这张卡里的原始输出）',
    next: '先看原始输出定位；修好后重发这一步，连续失败时换一个更小的操作验证',
  );
}

/// 任务抽屉的标题：取该任务里**主要内容**的首行，压掉 Markdown 标记与多余空白。
///
/// 2026-11-20 用户口径：不再用「任务 1 / 任务 2」这种编号，只保留这一条任务在做什么
/// 的概括。空内容回落到 [fallback]（例如只有过程、还没有用户提问的那一段）。
String summarizeTaskTitle(String text, {String fallback = '过程记录'}) {
  var line = text
      .split(RegExp(r'\r?\n'))
      .map((item) => item.trim())
      .firstWhere((item) => item.isNotEmpty, orElse: () => '');
  line = line
      .replaceFirst(RegExp(r'^[#>*`\-\d.\s]+'), '')
      .replaceAll(RegExp(r'\s+'), ' ')
      .trim();
  if (line.isEmpty) {
    line = fallback.trim().isEmpty ? '过程记录' : fallback.trim();
  }
  if (line.runes.length > 48) {
    line = '${String.fromCharCodes(line.runes.take(48))}…';
  }
  return line;
}

/// 一条可渲染的对话条目。
enum ChatEntryKind {
  user,
  assistant,
  thinking,
  toolUse,
  toolResult,
  notice,
  error,
  approval,
  file,

  /// `TaskPhase {state:"start", title}`：用户可见的「小待办任务」条。
  /// 只作为分节锚点，正文由紧随其后的过程条目填充。
  taskPhaseStart,

  /// `TaskPhase {state:"done", summary}`：该小待办的小总结，固定渲染在任务条/命令之后。
  taskPhaseDone,

  /// 一次上下文压缩（CMD-045）：卡片**原地**落在时间线上，位置就是压缩发生的那一刻。
  ///
  /// 它不进 `messages`（压缩不是一次提问），但必须进 `entries` —— 否则「这一段被压缩了」
  /// 这个事实在对话流里没有任何痕迹，用户只会看到历史突然从 A 跳到 B。
  /// 摘要本体放在 `ChatEntry.compaction`（[CompactionRecord]），不塞进 `text`。
  compaction,
}

/// 一次压缩的完整快照（CMD-045）。
///
/// 五段结构来自 agent 的 `SUMMARY_PROMPT`（OpenCode 形态）：`goal` / `instructions` /
/// `discoveries` / `accomplished` / `relevantFiles`。前端**不解析**摘要正文去分段 ——
/// 段是 agent 用 `parse_compaction_sections()` 切好的，这里只原样收着渲染。
///
/// 落盘形态就是 `toJson()`：`chat.db` 的会话里存一份顶层 `compaction`（活跃会话的恢复源）
/// 加上一条 `kind:"compaction"` 的 step（时间线上的位置）。两者同源，
/// 见 `ChatModel._appendCompaction()`。
class CompactionRecord {
  CompactionRecord({
    this.summary = '',
    this.sections = const {},
    this.conclusions = const [],
    this.elided = 0,
    this.dropped = 0,
    this.pointersCount = 0,
    this.compactedAtMs = 0,
    this.focus = '',
    this.seq = 0,
  });

  /// 摘要正文（markdown，五段齐全）。空 = 这次只有瘦身、没有说话可留的摘要。
  final String summary;

  /// 段键 -> 段正文（`goal` / `instructions` / `discoveries` / `accomplished` /
  /// `relevantFiles`）。缺失的段不会出现在这里（agent 只放非空段）。
  final Map<String, String> sections;

  /// 这次沉淀进结论索引的结论正文（给卡片展开后的「已沉淀结论」）。
  final List<String> conclusions;

  final int elided;
  final int dropped;

  /// 回注的指针条数（可重跑调用）。
  final int pointersCount;

  /// 压缩发生时刻（epoch 毫秒）。卡片折叠时显示它。
  final int compactedAtMs;

  /// `/compact <关注点>` 那段文字（没有就空）。只用于展示「按什么重点压缩的」。
  final String focus;

  /// 卡片在对话流里的位置序号（= `ChatEntry.seq`）。恢复时用它把卡片插回原处。
  final int seq;

  static const List<String> sectionOrder = [
    'goal',
    'instructions',
    'discoveries',
    'reasoningDigest',
    'attempts',
    'accomplished',
    'relevantFiles',
    'nextStep',
    'coverage',
  ];

  static const Map<String, String> sectionTitles = {
    'goal': '目标',
    'instructions': '指令与约束',
    'discoveries': '发现',
    'reasoningDigest': '推理摘要',
    'attempts': '尝试与失败',
    'accomplished': '已完成与待办',
    'relevantFiles': '相关文件',
    'nextStep': '未决问题与下一步',
    'coverage': '已读覆盖',
  };

  /// 有没有任何可展示的内容（全空 ⇒ 不插卡片，只留一条旁注）。
  bool get isEmpty =>
      summary.trim().isEmpty &&
      sections.isEmpty &&
      conclusions.isEmpty &&
      elided == 0 &&
      dropped == 0;

  /// 折叠时那一行：`上下文已压缩：省略 2 个工具结果，丢弃 9 条早期消息`。
  String get headline {
    final parts = <String>[
      if (elided > 0) '省略 $elided 个工具结果',
      if (dropped > 0) '丢弃 $dropped 条早期消息',
      if (pointersCount > 0) '保留 $pointersCount 条可重跑调用',
      if (conclusions.isNotEmpty) '沉淀 ${conclusions.length} 条结论',
    ];
    if (parts.isEmpty) {
      return '上下文已压缩';
    }
    return '上下文已压缩：${parts.join('，')}';
  }

  CompactionRecord copyWith({int? seq}) => CompactionRecord(
    summary: summary,
    sections: sections,
    conclusions: conclusions,
    elided: elided,
    dropped: dropped,
    pointersCount: pointersCount,
    compactedAtMs: compactedAtMs,
    focus: focus,
    seq: seq ?? this.seq,
  );

  Map<String, Object?> toJson() => {
    'summary': summary,
    if (sections.isNotEmpty)
      'sections': {
        for (final entry in sections.entries) entry.key: entry.value,
      },
    if (conclusions.isNotEmpty) 'conclusions': conclusions,
    'elided': elided,
    'dropped': dropped,
    'pointersCount': pointersCount,
    'compactedAtMs': compactedAtMs,
    if (focus.isNotEmpty) 'focus': focus,
    'seq': seq,
  };

  /// 从 `system/context_compacted` 事件读（agent 的字段名是 camelCase 的
  /// `pointersCount` / `compactedAtMs`）。
  factory CompactionRecord.fromEvent(Map<String, dynamic> event) {
    final sections = <String, String>{};
    final rawSections = event['sections'];
    if (rawSections is Map) {
      for (final key in sectionOrder) {
        final value = rawSections[key];
        if (value is String && value.trim().isNotEmpty) {
          sections[key] = value;
        }
      }
    }
    final conclusions = <String>[];
    final rawConclusions = event['conclusions'];
    if (rawConclusions is List) {
      for (final item in rawConclusions) {
        if (item is String && item.trim().isNotEmpty) {
          conclusions.add(item);
        }
      }
    }
    return CompactionRecord(
      summary: event['summary'] is String ? event['summary'] as String : '',
      sections: sections,
      conclusions: conclusions,
      elided: _intOf(event['elided']),
      dropped: _intOf(event['dropped']),
      pointersCount: _intOf(event['pointersCount']),
      compactedAtMs: _intOf(event['compactedAtMs']),
      // CMD-045R：`toJson()` 一直写这两个，`fromEvent` 却从没读回来 ——
      // 于是 `chat.db` 一轮往返之后关注点丢失、卡片位置退回 0（恢复时插到流首）。
      // agent 省略 `focus` 时按空串处理（与 `toJson()` 的「空则不写」对称）。
      focus: event['focus'] is String ? (event['focus'] as String).trim() : '',
      seq: _intOf(event['seq']),
    );
  }

  /// 从 `chat.db` 读回（`toJson()` 的逆）。
  factory CompactionRecord.fromJson(dynamic json) {
    if (json is! Map) {
      return CompactionRecord();
    }
    return CompactionRecord.fromEvent(Map<String, dynamic>.from(json));
  }

  static int _intOf(dynamic value) {
    if (value is int) {
      return value;
    }
    if (value is num) {
      return value.toInt();
    }
    return 0;
  }
}

/// 一次专职子代理运行的快照（CMD-051）。
///
/// 挂在 `toolUse` 条目上（`ChatEntry.subagent`），是那张任务卡的**唯一**数据源：
/// `tool_use` 到达时先用入参播种，`task_started` / `task_progress` / `task_done` /
/// `tool_result` 再逐件补全。落盘走 [toJson]，重开会话由 [SubagentRun.fromJson] 还原。
class SubagentRun {
  SubagentRun({
    this.taskId = '',
    this.toolUseId = '',
    this.name = '',
    this.role = 'general',
    this.description = '',
    this.customPrompt = '',
    this.allowedTools = const [],
    this.reused = false,
    this.steps = const [],
    this.running = true,
    this.elapsedMs = 0,
    this.partial = false,
    this.error = '',
    this.report = '',
    this.background = false,
  });

  final String taskId;
  final String toolUseId;

  /// 专职名字（模型给的 `name`，已规范化）；空 = 无名子代理，标题回落角色标签。
  final String name;
  final String role;
  final String description;

  /// 专属提示词（`system_prompt`，已由 agent 侧清洗并截到 4,000 字）。
  final String customPrompt;
  final List<String> allowedTools;

  /// 这次是**复用**了会话里同名档案（折叠态显示「复用」小标签）。
  final bool reused;

  /// 已发生的工具步骤（`第 N 步：Read` 这种人话短句）。
  final List<String> steps;
  final bool running;
  final int elapsedMs;

  /// 撞了轮数 / 预算上限 ⇒ 报告是**部分**的。
  final bool partial;

  /// 失败原因（`error` 与 `report` 互斥：失败时没有报告）。
  final String error;

  /// 子代理的最终报告（`tool_result` 到达后填）。
  final String report;
  final bool background;

  static const Map<String, String> _roleLabels = {
    'explore': '探索',
    'coding': '编码',
    'review': '审查',
    'research': '调研',
    'general': '通用',
  };

  /// 保留的步骤条数上限（`task_progress` 每轮可能来两条，20 轮上限下留足余量）。
  static const int _maxSteps = 60;

  /// 卡片标题：有名字用名字，没有就用角色中文名（不是「Agent」）。
  String get displayName {
    final trimmed = name.trim();
    if (trimmed.isNotEmpty) {
      return trimmed;
    }
    return _roleLabels[role.trim().toLowerCase()] ?? '通用';
  }

  /// 能力标签：从工具集推断，**角色优先**（角色本身就是能力声明）。
  ///
  /// 工具侧判据只看「有没有任何一个能写 / 能跑命令」的成员 —— 与
  /// `subagent_role.rs` 的白名单同口径，名字大小写不敏感。
  String get capabilityLabel {
    final r = role.trim().toLowerCase();
    if (r == 'review') {
      return '审查';
    }
    if (r == 'research') {
      return '联网';
    }
    if (r == 'coding') {
      return '可写';
    }
    const mutating = {
      'write',
      'edit',
      'notebookedit',
      'applypatch',
      'cmd',
      'powershell',
    };
    final canMutate = allowedTools.any(
      (t) => mutating.contains(t.trim().toLowerCase()),
    );
    if (r == 'explore' || (allowedTools.isNotEmpty && !canMutate)) {
      return '只读';
    }
    return '通用';
  }

  SubagentRun copyWith({
    String? taskId,
    String? toolUseId,
    String? name,
    String? role,
    String? description,
    String? customPrompt,
    List<String>? allowedTools,
    bool? reused,
    List<String>? steps,
    bool? running,
    int? elapsedMs,
    bool? partial,
    String? error,
    String? report,
    bool? background,
  }) => SubagentRun(
    taskId: taskId ?? this.taskId,
    toolUseId: toolUseId ?? this.toolUseId,
    name: name ?? this.name,
    role: role ?? this.role,
    description: description ?? this.description,
    customPrompt: customPrompt ?? this.customPrompt,
    allowedTools: allowedTools ?? this.allowedTools,
    reused: reused ?? this.reused,
    steps: steps ?? this.steps,
    running: running ?? this.running,
    elapsedMs: elapsedMs ?? this.elapsedMs,
    partial: partial ?? this.partial,
    error: error ?? this.error,
    report: report ?? this.report,
    background: background ?? this.background,
  );

  Map<String, Object?> toJson() => {
    'taskId': taskId,
    'toolUseId': toolUseId,
    'name': name,
    'role': role,
    'description': description,
    'customPrompt': customPrompt,
    'allowedTools': allowedTools,
    'reused': reused,
    'steps': steps,
    'running': running,
    'elapsedMs': elapsedMs,
    'partial': partial,
    'error': error,
    'report': report,
    'background': background,
  };

  /// 从 `chat.db` 读回。脏数据一律回落默认值，**不抛**：旧会话里可能有半截对象。
  factory SubagentRun.fromJson(dynamic json) {
    if (json is! Map) {
      return SubagentRun();
    }
    String str(String key) {
      final v = json[key];
      return v is String ? v : '';
    }

    bool flag(String key, {bool fallback = false}) {
      final v = json[key];
      return v is bool ? v : fallback;
    }

    int number(String key) {
      final v = json[key];
      if (v is int) {
        return v;
      }
      if (v is num) {
        return v.toInt();
      }
      return 0;
    }

    return SubagentRun(
      taskId: str('taskId'),
      toolUseId: str('toolUseId'),
      name: str('name'),
      role: str('role').isEmpty ? 'general' : str('role'),
      description: str('description'),
      customPrompt: str('customPrompt'),
      allowedTools: [
        for (final t
            in (json['allowedTools'] is List
                ? json['allowedTools'] as List
                : const []))
          if (t is String && t.trim().isNotEmpty) t,
      ],
      reused: flag('reused'),
      steps: [
        for (final s
            in (json['steps'] is List ? json['steps'] as List : const []))
          if (s is String) s,
      ],
      // 缺字段的旧快照按「已结束」读：卡片不该因为恢复了会话就永远转圈。
      running: flag('running', fallback: false),
      elapsedMs: number('elapsedMs'),
      partial: flag('partial'),
      error: str('error'),
      report: str('report'),
      background: flag('background'),
    );
  }
}

class ChatEntry {
  ChatEntry({
    required this.kind,
    this.text = '',
    this.toolName,
    this.toolUseId,
    this.requestId,
    this.detail,
    this.input,
    this.analysis,
    this.riskHint,
    this.handled = false,
    this.subtype,
    this.elicitMessage = '',
    this.elicitFields = const [],
    this.trustProject = '',
    this.trustServers = const [],
    this.samplingServer = '',
    this.samplingMessages = 0,
    this.samplingMaxTokens = 0,
    this.samplingViaHttp = false,
    this.filePath = '',
    this.fileName = '',
    this.fileKind = 'other',
    this.fileSize = 0,
    this.filePreview = '',
    this.askAnswers,
    this.compaction,
    this.subagent,
    this.outputTokens = 0,
    this.durationMs = 0,
    this.inputTokens = 0,
    this.cacheReadTokens = 0,
    this.cacheCreateTokens = 0,
    this.seq = 0,
    this.microOrder = const <String>[],
    this.microOriginal = '',
  });

  final ChatEntryKind kind;

  /// 条目在会话里的单调序号（由 `ChatModel._addEntry` 分配）。
  ///
  /// 任务抽屉按「待办阶段」分组时用它判断条目归属；不能用 `entries` 下标，
  /// 因为流式阶段会移除「准备中」的工具卡，下标会整体前移。
  int seq;

  /// 正文（用户消息 / 助手文本 / 思考 / 工具结果 / 提示 / 错误）。
  String text;

  /// 微工单派发（CMD-127A）时下发给模型的清单项。
  ///
  /// 用户 2026-12-05 口径：微工单的**完整提示词是内部产物，不该在对话流里摊开**。
  /// 气泡只按这份清单逐条显示；非空即表示这条提问来自编排派发，不是用户原话。
  final List<String> microOrder;

  /// 微工单派发前的**原始输入**（用户真正敲的话，未经格式化）。
  ///
  /// 只在气泡的悬浮浮窗里出现；落盘见 `stepsJson()`，还原见 `stepEntryOf()`。
  final String microOriginal;

  /// 压缩卡片的完整快照（只在 `kind == ChatEntryKind.compaction` 时有值）。
  ///
  /// 摘要本体放这里而不是 `text`：`text` 会被 `_maxEntryChars` / `stepsJson` 的正文预算
  /// 按「一行旁注」的尺寸裁剪，而压缩摘要正是**唯一**不能被截断的那段。
  CompactionRecord? compaction;

  /// 专职子代理卡片（`kind == toolUse && toolName == 'Agent'` 时才有值）。
  ///
  /// 由 `_applyAssistant` 的 `tool_use` 播种，随后被 `task_*` 事件与 `tool_result` 补全；
  /// 落盘 / 还原见 `stepsJson()` / `stepEntryOf()`。别的工具条目一律为 `null`。
  SubagentRun? subagent;

  /// 这一条**最终回答**所属回合的输出 tokens（CMD-080）。
  ///
  /// 只在回合收口时结算一次（见 `_applyResult`）；中间的小输出 / 思考块为 0。
  /// 回答下方的动作条用它显示 `N tokens · X tok/s · 耗时`。
  int outputTokens = 0;

  /// 这一条最终回答所属回合的墙钟耗时（毫秒，0 = 老历史 / 尚未结算）。
  int durationMs = 0;

  /// 同回合的输入 / 缓存读 / 缓存写 tokens（只给动作条 tooltip 的明细）。
  int inputTokens = 0;
  int cacheReadTokens = 0;
  int cacheCreateTokens = 0;

  /// 输出速度（tokens / 秒）；耗时未知或为 0 时返回 null（不编一个假数字）。
  double? get tokensPerSecond =>
      durationMs > 0 ? outputTokens / (durationMs / 1000) : null;

  /// 工具名（`toolUse` / `approval`）。
  final String? toolName;
  final String? toolUseId;

  /// 审批请求 id（`approval`）。
  final String? requestId;

  /// 工具入参 / 审批详情的紧凑 JSON。
  String? detail;

  /// 审批请求的原始入参（只给边界账本取 `target` / `evidence` 用，不参与渲染）。
  final Map<String, dynamic>? input;

  /// agent 随 `can_use_tool` 附上的静态分析（危险 / 不可判定 / 凭据 / 可证只读）。
  ///
  /// 只给审批卡上的「为什么问我」与账本原因码用；没有它就没法解释真实判定。
  final Map<String, dynamic>? analysis;

  /// agent 的**审批前**本地安全预筛结论：`low` / `medium` / `high`（CMD-042）。
  ///
  /// 只在用户开了本地预筛且判出来了才有值；没值 = 卡上不显示徽标。
  final String? riskHint;

  /// 审批是否已处理（处理过就不再显示按钮）。
  bool handled;

  /// 审批子类型：`can_use_tool` / `elicitation` / `mcp_trust` / `mcp_sampling`。
  final String? subtype;

  /// `elicitation`：服务端要求用户补充说明的提示与表单字段。
  final String elicitMessage;
  final List<ElicitField> elicitFields;

  /// `mcp_trust`：项目路径 + 待信任的服务器清单。
  final String trustProject;
  final List<McpTrustServer> trustServers;

  /// `mcp_sampling`：借用本机模型的服务器与请求概要。
  final String samplingServer;
  final int samplingMessages;
  final int samplingMaxTokens;
  final bool samplingViaHttp;

  /// `file`：agent 通过 `SendUserFile` 呈递的文件（只带元信息，不读内容）。
  final String filePath;
  final String fileName;
  final String fileKind;
  final int fileSize;
  final String filePreview;

  /// `AskUserQuestion`：用户提交的结构化答案（键 = 题目原文，值 = 字符串或字符串数组）。
  ///
  /// 只用于交互卡提交后的回执摘要与测试断言；不落盘（审批卡本来就不进历史）。
  Map<String, Object?>? askAnswers;
}

/// elicitation 表单的一个字段（JSON Schema 子集：enum / boolean / number / string）。
class ElicitField {
  const ElicitField({
    required this.key,
    required this.label,
    required this.type,
    this.options = const [],
    this.description,
    this.defaultValue,
    this.required = false,
  });

  final String key;

  /// 显示名（`title`，缺省用 key）。
  final String label;

  /// `string` / `number` / `integer` / `boolean`。
  final String type;

  /// `enum` 值（非空时渲染下拉框）。
  final List<String> options;

  /// 输入框占位提示（`description`）。
  final String? description;

  final String? defaultValue;
  final bool required;
}

/// `mcp_trust` 卡片里的一台服务器。
class McpTrustServer {
  const McpTrustServer({
    required this.name,
    required this.transport,
    required this.target,
  });

  final String name;
  final String transport;
  final String target;
}

/// 一条进历史的纯文本消息（工具卡 / 审批卡不进历史）。
class ChatMessage {
  const ChatMessage(this.role, this.content);

  /// `user` / `assistant`。
  final String role;
  final String content;
}

/// 一条**待发送**的用户消息（CMD-043）。
///
/// 生成中按「排队」发送时，这条消息不进对话流、也不写 stdin：先落在
/// [ChatModel.queuedMessages] 里，由输入框上方的「待发送队列」卡片展示，
/// 当前回合干净收口后才自动发出。这样活跃回合的 `turnIndex` / 任务抽屉
/// 不会被一条提前插进来的提问打断。
class QueuedChatMessage {
  const QueuedChatMessage({
    required this.id,
    required this.text,
    this.attachments = const [],
    required this.createdAtMs,
  });

  /// 队列内唯一 id（取消 / 插话 / 放回编辑都按它寻址）。
  final String id;

  /// 已展开附件占位符的正文（与 `addUser` 收到的一致）。
  final String text;

  /// 附件绝对路径（去重后的顺序）。
  final List<String> attachments;

  /// 入队时刻（毫秒）。
  final int createdAtMs;
}

/// 一条已在后台运行的命令（agent `system/background_started`）。
class BackgroundCommand {
  const BackgroundCommand({
    required this.id,
    required this.toolUseId,
    required this.label,
    this.pid = 0,
  });

  /// agent 给的后台 id（`bg_<pid>_<seq>`；`background_done` 按它移除）。
  final String id;

  /// 原来那条 `tool_use` 的 id（取消时经 `tool_control` 的 `stop` 发回去）。
  final String toolUseId;

  /// 命令摘要（agent 截到 120 字）。
  final String label;

  /// 子进程 PID（0 = agent 没给）。
  final int pid;
}

/// 一条后台子代理（`task_started` / `task_done` 的 `background: true` 那一支）。
///
/// 这是 §待办 3-28.7 的数据面：跨回合还在跑的子代理必须能被看见（活动面板）、
/// 能被终止（`stop_task`）、完成后能回答「跑了多久 / 花了多少」。
class BackgroundTask {
  BackgroundTask({
    required this.id,
    required this.label,
    required this.role,
    required this.startedMs,
  });

  /// agent 的 `task_id`（`task-<n>`）；终止时按它寻址。
  final String id;

  /// `Agent` 的 `description`（短标签）。
  final String label;

  /// `general` / `explore` / `coding` / `review` / `research`。
  final String role;

  /// 起点（agent 的 `started_ms`；没有就是 0 ⇒ 不显示「已跑」）。
  final int startedMs;

  /// 最近一次 `task_progress` 的工具名（空 = 还没有）。
  String? tool;

  /// 最近一次的轮次（0 = 还没收到）。
  int round = 0;

  /// 还在跑（`task_done` 到达后为 false）。
  bool running = true;

  /// 收口结果：`done` / `partial` / `failed` / `cancelled`。
  String status = '';

  /// 总耗时（`task_done.ms`）。
  int elapsedMs = 0;

  /// 烧掉的加权单位（`task_done.spent`；只有后台子代理给）。
  int spent = 0;

  /// 专职名字（`agent_name`，CMD-051）；空 = 无名子代理。
  String agentName = '';

  /// 这次复用了会话里同名的专职档案。
  bool reused = false;

  /// 专职提示词（`custom_prompt`）。
  String customPrompt = '';

  /// 名称优先：有专职名字就显示名字，否则回落到 `description`。
  String get title => agentName.trim().isNotEmpty
      ? agentName.trim()
      : (label.isEmpty ? id : label);

  /// 能力标签，与 `SubagentRun.capabilityLabel` 同口径（角色优先）。
  String get capabilityLabel {
    final r = role.trim().toLowerCase();
    return switch (r) {
      'review' => '审查',
      'research' => '联网',
      'coding' => '可写',
      'explore' => '只读',
      _ => '通用',
    };
  }

  /// 收口后的状态词（跑着时为空）。
  String get statusText {
    if (running) {
      return tool == null || tool!.isEmpty ? '在跑' : '在跑 · $tool';
    }
    return switch (status) {
      'partial' => '部分完成',
      'failed' => '失败',
      'cancelled' => '已终止',
      _ => '已完成',
    };
  }
}

/// 一条待办（`TodoWrite` 入参里的 `todos[]`）。
class TodoItem {
  const TodoItem({required this.content, required this.status});

  final String content;

  /// `pending` / `in_progress` / `completed`。
  final String status;
}

/// 一条待办在对话流里的「阶段」：从它成为当前待办开始，到下一次待办切换为止。
///
/// 2026-11-21 用户口径：任务抽屉要**按待办**分组，而不是按每条助手小输出分组；
/// 且改一个待办的标题不能让其它待办的抽屉跟着变。阶段在 `TodoWrite` 到达时创建/
/// 更新，`startSeq` 之后的条目归属这个阶段；标题在阶段里冻结，只有当前阶段被
/// 重命名时才更新。
class TodoPhase {
  TodoPhase({
    required this.id,
    required this.startSeq,
    required this.slot,
    required this.content,
    required this.title,
  });

  final int id;
  final int startSeq;

  /// 在 `TodoWrite` 清单里的下标（用于识别「同一个待办被改名」）。
  final int slot;

  String content;
  String title;
}

/// 一次 `system/init` 的 SYSTEM / CONTEXT 快照（§待办 3-28.12 ① 的逐轮时间线）。
///
/// 只存字符数与哈希，**不存正文** —— 系统提示词可能含人格 / 记忆原文，界面没有逐字
/// 阅读它的需求；哈希让「前缀缓存为什么失效」在轨迹里可对照。
class PromptSnapshot {
  const PromptSnapshot({
    required this.turn,
    required this.systemChars,
    required this.systemSha,
    required this.contextPresent,
    required this.contextChars,
    required this.contextSha,
  });

  /// 第几轮（从 1 起；时间线被裁剪后仍然单调递增，不重编号）。
  final int turn;
  final int systemChars;
  final String systemSha;
  final bool contextPresent;
  final int contextChars;
  final String contextSha;

  String get systemHashShort =>
      systemSha.length <= 12 ? systemSha : systemSha.substring(0, 12);
  String get contextHashShort =>
      contextSha.length <= 12 ? contextSha : contextSha.substring(0, 12);

  Map<String, Object?> toJson() => {
    'turn': turn,
    'system': {'chars': systemChars, 'sha256': systemSha},
    'context': {
      'present': contextPresent,
      'chars': contextChars,
      'sha256': contextSha,
    },
  };

  /// 解析失败（缺 turn / 没有可读的哈希）⇒ `null`，由调用方决定降级。
  static PromptSnapshot? fromJson(dynamic json) {
    if (json is! Map) {
      return null;
    }
    final system = json['system'];
    final context = json['context'];
    final systemSha = system is Map && system['sha256'] is String
        ? system['sha256'] as String
        : '';
    final contextSha = context is Map && context['sha256'] is String
        ? context['sha256'] as String
        : '';
    if (systemSha.isEmpty && contextSha.isEmpty) {
      return null;
    }
    final turn = json['turn'] is num ? (json['turn'] as num).toInt() : 0;
    return PromptSnapshot(
      turn: turn > 0 ? turn : 1,
      systemChars: system is Map && system['chars'] is num
          ? (system['chars'] as num).toInt()
          : 0,
      systemSha: systemSha,
      contextPresent: context is Map && context['present'] == true,
      contextChars: context is Map && context['chars'] is num
          ? (context['chars'] as num).toInt()
          : 0,
      contextSha: contextSha,
    );
  }
}

/// 会话级单例：面板关闭 / 重开时保留对话（agent 进程本身也常驻，见 v1 同语义）。
final ChatModel chatSession = ChatModel();

class ChatModel {
  final List<ChatEntry> entries = <ChatEntry>[];

  /// 会话标识（第一次发消息时生成；历史落盘按它覆盖）。
  String? sessionId;
  DateTime? createdAt;

  /// 这段对话是不是刚从 `chat.db` 恢复出来的（CMD-070B）。
  ///
  /// 恢复出来的历史保留旧版「一轮一条任务抽屉」的完整视图；用户在这之上继续提问
  /// （`addUser`）后立刻转回实时视图（只画最新一轮 + 单行过程折叠）。
  bool restored = false;

  /// 纯文本对话（历史落盘 / `set_history` 回灌用）。
  final List<ChatMessage> messages = <ChatMessage>[];

  /// 待办清单：`TodoWrite` 每轮发的是完整清单，整体替换（与 v1 任务抽屉同口径）。
  final List<TodoItem> todos = <TodoItem>[];

  /// 按回合保存的待办快照（键 = 用户提问序号，0 起）。
  ///
  /// 任务抽屉的标题要用「这一轮对应的待办」，而不是把整段用户提问直接塞进标题；
  /// `TodoWrite` 到达时记一份，后续该回合的抽屉都从这里取名。
  final Map<int, List<TodoItem>> turnTodos = <int, List<TodoItem>>{};

  /// 待办阶段（2026-11-21）：每个待办从「成为当前项」到「下一次切换」是一段。
  final List<TodoPhase> todoPhases = <TodoPhase>[];

  /// 条目单调序号；只增不减（`clear` 后也继续，避免旧阶段误命中新条目）。
  int _nextEntrySeq = 1;

  int _nextPhaseId = 1;
  TodoPhase? _currentPhase;

  /// 当前回合第一条过程条目之前的位置（第一个 `TodoWrite` 用它认领本轮早先的思考）。
  int _turnStartSeq = 0;

  TodoPhase? get currentTodoPhase => _currentPhase;

  TodoPhase? phaseById(int id) {
    for (final phase in todoPhases) {
      if (phase.id == id) {
        return phase;
      }
    }
    return null;
  }

  /// 某条对话条目属于哪个待办阶段；没有 `TodoWrite` 或早于第一个阶段 ⇒ null。
  TodoPhase? phaseForEntry(ChatEntry entry) {
    TodoPhase? found;
    for (final phase in todoPhases) {
      if (phase.startSeq <= entry.seq) {
        found = phase;
      } else {
        break;
      }
    }
    return found;
  }

  /// 清单里**下一个要做**的待办标题（CMD-043）：进行中优先，其次待办，都没有 ⇒ null。
  ///
  /// 为什么要这个来源：`TaskPhase(done)` 关掉当前任务条之后、下一段工作开始时，
  /// 模型可能还没发下一条 `TaskPhase(start)`。这段空档原先会退回用户提问的概括
  /// （`taskTitle`），任务条会「闪一下用户的原话」；有了它就能**立刻**用待办清单
  /// 里的下一项命名，标题从 Todo #1 直接跳到 Todo #2。
  String? nextActiveTodoTitle() {
    for (final status in const ['in_progress', 'pending']) {
      for (final item in todos) {
        if (item.status != status) {
          continue;
        }
        final content = item.content.trim();
        if (content.isNotEmpty) {
          return content;
        }
      }
    }
    return null;
  }

  /// 生成中「排队」待发的用户消息（CMD-043）。
  ///
  /// 回合收口（`result` 且不是用户暂停）后由面板取走首条自动发送；
  /// 用户停止 / 暂停时原样保留，等用户手动发。
  final List<QueuedChatMessage> queuedMessages = <QueuedChatMessage>[];

  int _nextQueuedId = 1;

  /// 入队一条待发送消息。返回入队后的元素（界面按 `id` 寻址）。
  QueuedChatMessage enqueueMessage(
    String text, {
    List<String> attachments = const [],
  }) {
    final item = QueuedChatMessage(
      id: 'q${_nextQueuedId++}',
      text: text,
      attachments: List<String>.of(attachments),
      createdAtMs: DateTime.now().millisecondsSinceEpoch,
    );
    queuedMessages.add(item);
    return item;
  }

  /// 取走队首（自动发送用）；队列空 ⇒ null。
  QueuedChatMessage? takeNextQueued() =>
      queuedMessages.isEmpty ? null : queuedMessages.removeAt(0);

  /// 按 id 取走一条（立即插话 / 放回输入框 / 取消都用它）。
  QueuedChatMessage? removeQueued(String id) {
    for (var i = 0; i < queuedMessages.length; i++) {
      if (queuedMessages[i].id == id) {
        return queuedMessages.removeAt(i);
      }
    }
    return null;
  }

  /// 清空待发送队列。
  void clearQueue() => queuedMessages.clear();

  /// 后台运行中的命令（v1 `backgroundCmds`）：只由 `background_started` /
  /// `background_done` 两条事件驱动，前端不自己推断「跑完没有」。
  final List<BackgroundCommand> backgroundCommands = <BackgroundCommand>[];

  /// 后台子代理（§待办 3-28.7）：`task_started(background:true)` 加、
  /// `task_progress` 更新、`task_done` 收口。同样只由事件驱动。
  ///
  /// 与 `backgroundCommands` 分开：那条通路是「一条 shell 命令」，这条是「一个会继续
  /// 烧 token 的子代理」，取消动作、状态文案、预算归因都不同。
  final List<BackgroundTask> backgroundTasks = <BackgroundTask>[];

  /// 还在跑的后台子代理数（活动面板的角标 / 页签文案用）。
  int get runningBackgroundTasks =>
      backgroundTasks.where((task) => task.running).length;

  /// `system/init` 上报的模型名。
  String? modelName;

  /// 本次会话 AI 改过的文件（绝对路径，按首次出现顺序去重；v1 任务抽屉的「更改文件」页）。
  final List<String> changedFiles = <String>[];

  /// 规范路径键 -> 已记录的那一条（用于把三种写法合并成一行）。
  final Map<String, String> _changedFileKeys = <String, String>{};

  /// 记一笔文件改动（同一个文件的多种写法只留一次）。
  ///
  /// **为什么按规范键去重**（CMD-130A）：工具回执给的是 `harness.rs`，预览请求给的
  /// 可能是 `core-agent/src/harness.rs`，另一个工具又给绝对路径 —— 三行都进列表，
  /// 用户看到「同一个文件出现三遍」。键的规则见 `canonical_path.dart`。
  void noteChangedFile(String path, {String workspace = ''}) {
    if (path.isEmpty) {
      return;
    }
    final key = canonicalFileKey(path, workspace);
    if (key.isEmpty || _changedFileKeys.containsKey(key)) {
      return;
    }
    _changedFileKeys[key] = path;
    changedFiles.add(path);
  }

  /// agent 的 `Preview` 工具事件（`system/preview_open`）：由面板取出后交给预览窗。
  final List<Map<String, dynamic>> previewRequests = <Map<String, dynamic>>[];

  /// agent 的 `SetWorkspace` 结果（`system/workspace_changed`）：由面板取出后写入
  /// `chat_settings`，让预览窗与下一次 agent 启动都跟随新工作区。
  final List<String> workspaceChanges = <String>[];

  /// 是否有一轮正在跑（用户消息发出 → `result` 到达）。
  bool busy = false;

  /// 用量（`usage_delta` 累加；仅展示，不参与计费）。
  int inputTokens = 0;
  int outputTokens = 0;

  /// 会话累计用量（v1 `usageTotals`）：命中缓存 / 未命中 / 缓存写入 / 输出 / 请求数。
  /// 正常收尾以 `result.usage` 为准（权威值，还含子代理 / 复盘）；异常收尾用本轮
  /// `usage_delta` 的累计值兜底 —— 与 v1 同一口径（2026-10-06）。
  int hitTokens = 0;
  int missTokens = 0;
  int cacheCreateTokens = 0;
  int totalOutputTokens = 0;
  int requestCount = 0;

  /// 压缩统计：解释「命中率为什么掉了」（v1 表盘的 compact note）。
  int elidedItems = 0;
  int droppedItems = 0;

  /// 上下文水位（§待办 3-28.8）：**预算与阈值都来自 `system/init`**（agent 的
  /// `max_context_tokens` / `ELIDE_RATIO` / `DROP_RATIO`），前端不复制数字。
  /// `contextLimit == 0` = 老版本 agent 没上报 ⇒ 水位条不画（不估一个假预算）。
  int contextLimit = 0;
  double elideRatio = contextElideFallback;
  double dropRatio = contextDropFallback;

  /// 上一次请求的实测上下文体积（`usage_delta` 的 `in + read + create`）。
  ///
  /// 这是「当前上下文占预算多少」的唯一实测来源 —— 不按字符数估算，
  /// 也不为它多发一次请求（压缩判断本来就要算这个数，见 agent 的 `measured_tokens`）。
  int lastContextTokens = 0;

  /// 技能清单统计（§待办 3-28.11）：来自 `system/init.skills_listing`。
  ///
  /// `omitted > 0` = 清单超预算，那些技能**没进系统提示词**（模型不知道它们存在）。
  /// 本轮先只在对话里给一次旁注；v2 还没有技能设置页（见 `§待办 3-31`）。
  int skillTotal = 0;
  int skillListed = 0;
  bool _skillBudgetNoticed = false;

  /// SYSTEM / CONTEXT 两栏（§待办 3-28.12 ①）：来自 `system/init`，**只有字符数与哈希**，
  /// 没有正文 —— agent 的提示词可能含人格 / 记忆原文，界面不需要逐字读它。
  /// 同一份提示词 ⇒ 同一串哈希，所以「前缀缓存为什么失效」在界面上看得见。
  int systemChars = 0;
  String systemSha = '';
  bool contextPresent = false;
  int contextChars = 0;
  String contextSha = '';

  /// 逐轮时间线（§待办 3-28.12 ①）：每次 `system/init` 追加一条，最多保留
  /// [maxPromptSnapshots] 条（丢最旧；`turn` 编号继续递增，不重编）。
  final List<PromptSnapshot> promptTimeline = <PromptSnapshot>[];
  static const int maxPromptSnapshots = 50;

  String get systemHashShort =>
      systemSha.length <= 12 ? systemSha : systemSha.substring(0, 12);
  String get contextHashShort =>
      contextSha.length <= 12 ? contextSha : contextSha.substring(0, 12);

  int get skillOmitted =>
      skillTotal > skillListed ? skillTotal - skillListed : 0;

  /// 当前水位（0..1）；没有预算或还没发过请求时返回 null。
  double? get contextWaterLevel => contextLimit > 0 && lastContextTokens > 0
      ? (lastContextTokens / contextLimit).clamp(0.0, 1.0)
      : null;

  /// 用量快照版本：每累计一次 +1，表盘据此重读。
  int usageRevision = 0;

  // 本轮逐请求累计（`usage_delta`），异常收尾（拿不到 `result.usage`）时兜底。
  int _turnInput = 0;
  int _turnRead = 0;
  int _turnCreate = 0;
  int _turnOutput = 0;
  int _turnRequests = 0;

  /// 正在接收增量的助手文本 / 思考条目（整包到达时覆盖）。
  ChatEntry? _openAssistant;
  ChatEntry? _openThinking;

  /// 工具输出按 `tool_use_id` 追加到同一条结果条目。
  final Map<String, ChatEntry> _toolResults = <String, ChatEntry>{};

  /// 「准备中」的工具卡（§待办 3-28.17）：`content_block_start` 先建一张，
  /// 整包 `assistant` 到达时**复用它**（按 `tool_use_id` 对上），不再新增第二条。
  final Map<String, ChatEntry> _draftToolCards = <String, ChatEntry>{};

  /// 正在流式接收的 `input_json_delta`：按流事件里的 block `index` 累积。
  final Map<int, StringBuffer> _toolJsonBuffers = <int, StringBuffer>{};

  /// `index` → 那张准备中的卡（delta 不带 `tool_use_id`，只能按 index 找回）。
  final Map<int, ChatEntry> _draftByIndex = <int, ChatEntry>{};

  /// `TodoWrite` 的 tool_use id：它的结果不进对话流（清单只在任务抽屉里）。
  final Set<String> _todoToolIds = <String>{};

  /// `TaskPhase` 的 tool_use id：它只产出「任务条 / 小总结」两个锚点，结果同样不进对话流。
  final Set<String> _taskPhaseToolIds = <String>{};

  /// `/compact` 的占位旁注：agent 回 `context_compacted` 时原地改成结果（不新建节点）。
  ChatEntry? _compactNote;

  /// 计划模式横幅（单例，与 v1 同语义）：反复进出只更新同一条，不刷屏。
  ChatEntry? _planNote;

  /// 「立即插入」但 agent 还没确认消费的消息条目（FIFO）。
  ///
  /// `steer_inserted` = 轮首安全点注入成功 ⇒ 出队；`steer_dropped` = 回合已结束没赶上
  /// ⇒ 出队并**撤掉那个气泡**，正文放回输入框（用户按发送时它已经在界面上了，
  /// 不撤回就是一条「发出去却永远没回音」的消息）。
  final List<ChatEntry> _pendingSteers = <ChatEntry>[];

  /// 最近一条被丢弃的插入正文；面板 `takeDroppedSteer()` 取一次填回输入框。
  String? _droppedSteer;

  /// 子代理的累计用量（`result.usage.subagent` 的归因，**不**再计入上面的总量）。
  ///
  /// agent 在 `result.usage` 里另外报一份「其中来自子代理 / 复盘的部分」——
  /// 只用于活动面板的归因展示，加起来会把钱算两遍。
  int subagentTokens = 0;
  int subagentRequests = 0;

  /// 每轮墙钟耗时（毫秒，按回合序号；v1 `SessionProcess.durationMs` 同口径）。
  ///
  /// 回合信息条要显示「耗时 X 秒」，而条目里没有时间信息 ⇒ 随会话落盘。
  final List<int> turnDurationsMs = <int>[];

  /// 本轮开始时刻（`addUser` 记，`result` 收口时结算）。
  DateTime? _turnStartedAt;

  int _assistantSinceUser = 0;

  /// 会话里最后一条用户提问（CMD-097）：中断 / 可续跑时随快照落盘，
  /// 下次启动的会话栏据此提示「继续哪一句」。
  String _lastUserPrompt = '';

  /// 本会话改过的文件（绝对路径，按出现顺序去重）。
  ///
  /// 只认精确写类工具（`Write` / `Edit` / `NotebookEdit` / `ApplyPatch`），
  /// 命令类工具不推断 —— 与 [changedFilesOf] / [writeToolPaths] 同一口径。
  List<String> get modifiedFiles {
    final seen = <String>{};
    final files = <String>[];
    for (final entry in entries) {
      if (entry.kind != ChatEntryKind.toolUse) {
        continue;
      }
      for (final path in writeToolPaths(entry)) {
        if (path.isNotEmpty && seen.add(path.toLowerCase())) {
          files.add(path);
        }
      }
    }
    return files;
  }

  /// 单条**工具输出**上限：工具输出可能很大，界面只要尾部的关键信息。
  static const int _maxEntryChars = 4000;

  /// 单条**思考 / 正文 / 用户消息**的落盘上限（2026-11-21）。
  ///
  /// 4k 的尾部截断会把长思考的开头整段吃掉（用户报「历史里思考只剩 4001 字」）。
  /// 这三类文本是对话过程本身，放宽到 200k；真正的工具输出仍按 4k 尾部裁剪。
  static const int _maxTextStepChars = 200000;

  /// 过程快照落盘的体积上限（单条按上面两类上限，整会话 2M）。
  static const int _maxStepsChars = 2000000;

  void clear() {
    entries.clear();
    messages.clear();
    restored = false;
    _pendingSteers.clear();
    _droppedSteer = null;
    // 待发送队列是会话内的临时状态：换会话 / 新建对话时不能带到下一条会话。
    clearQueue();
    todos.clear();
    turnTodos.clear();
    todoPhases.clear();
    _currentPhase = null;
    _nextPhaseId = 1;
    _turnStartSeq = 0;
    changedFiles.clear();
    backgroundCommands.clear();
    turnDurationsMs.clear();
    _turnStartedAt = null;
    sessionId = null;
    createdAt = null;
    modelName = null;
    busy = false;
    inputTokens = 0;
    outputTokens = 0;
    hitTokens = 0;
    missTokens = 0;
    cacheCreateTokens = 0;
    totalOutputTokens = 0;
    requestCount = 0;
    elidedItems = 0;
    droppedItems = 0;
    usageRevision = 0;
    subagentTokens = 0;
    subagentRequests = 0;
    _turnInput = 0;
    _turnRead = 0;
    _turnCreate = 0;
    _turnOutput = 0;
    _turnRequests = 0;
    _openAssistant = null;
    _openThinking = null;
    // 准备中的工具卡（§待办 3-28.17）：整包 assistant 到达后这些表已经空了；
    // 异常收尾（没有整包）时剩下的残影必须清掉，否则下一轮的 delta 会写进上一轮的卡。
    _draftToolCards.clear();
    _toolJsonBuffers.clear();
    _draftByIndex.clear();
    _toolResults.clear();
    _todoToolIds.clear();
    _taskPhaseToolIds.clear();
    _compactNote = null;
    _planNote = null;
    _assistantSinceUser = 0;
    _lastUserPrompt = '';
    promptTimeline.clear();
    systemChars = 0;
    systemSha = '';
    contextPresent = false;
    contextChars = 0;
    contextSha = '';
  }

  /// 落一条用户提问。[steerInsert] = 这条是「立即插入」（进待确认队列，
  /// 由 `steer_inserted` / `steer_dropped` 二选一出队）。
  ///
  /// [microOrder] 非空 = 这条提问来自微工单派发（CMD-127A）：`text` 是下发给模型的
  /// 完整提示词，但它**不直接上屏**，气泡只显示清单项；[microOriginal] 是用户原本
  /// 敲的话，只进悬浮浮窗。
  void addUser(
    String text, {
    bool steerInsert = false,
    List<String> microOrder = const <String>[],
    String microOriginal = '',
  }) {
    restored = false;
    final startingNewTurn = !busy;
    _addEntry(
      ChatEntry(
        kind: ChatEntryKind.user,
        text: text,
        microOrder: List<String>.unmodifiable(microOrder),
        microOriginal: microOriginal,
      ),
    );
    messages.add(ChatMessage('user', text));
    if (text.trim().isNotEmpty) {
      _lastUserPrompt = text;
    }
    if (steerInsert) {
      _pendingSteers.add(entries.last);
    }
    if (startingNewTurn) {
      // 新回合从这条提问之后开始算待办阶段；插入式提问（steer）不打断当前阶段。
      _currentPhase = null;
      _turnStartSeq = _nextEntrySeq;
    }
    _turnStartedAt = DateTime.now();
    sessionId ??= 'sess-${DateTime.now().microsecondsSinceEpoch}';
    createdAt ??= DateTime.now();
    _openAssistant = null;
    _openThinking = null;
    _assistantSinceUser = 0;
    // 新一轮：逐请求累计归零（上一轮已在 `_applyResult` 结账）。
    _turnInput = 0;
    _turnRead = 0;
    _turnCreate = 0;
    _turnOutput = 0;
    _turnRequests = 0;
    busy = true;
  }

  /// 删除当前会话后调用：下次落盘重新分配 id，删掉的那条不会被写回来（v1 同语义）。
  void forgetSessionId() {
    sessionId = null;
    createdAt = DateTime.now();
  }

  /// §待办 3-28.6：从某条**助手消息**分叉出一份新会话的落盘快照（原会话逐字节不变）。
  ///
  /// 只带「到这条回答为止」的纯文本 `messages`：过程快照按回合归属，跨会话截取容易
  /// 出现「工具卡配不上结果」的半截回合，宁可不带（正文完整，过程块空着）。
  /// 标题沿用首条提问 + 「（分支）」；与已有标题重名时加编号（`existingTitles`）。
  /// 这条回答不在正文里（流式半截 / 已被裁剪）⇒ null。
  Map<String, Object?>? forkSnapshotAt(
    ChatEntry entry, {
    Set<String> existingTitles = const {},
  }) {
    if (entry.kind != ChatEntryKind.assistant) {
      return null;
    }
    var index = -1;
    for (var i = messages.length - 1; i >= 0; i--) {
      if (messages[i].role == 'assistant' &&
          messages[i].content == entry.text) {
        index = i;
        break;
      }
    }
    if (index < 0) {
      return null;
    }
    final kept = messages.sublist(0, index + 1);
    final firstUser = kept.firstWhere(
      (message) => message.role == 'user',
      orElse: () => kept.first,
    );
    var base = _sessionTitleBase(firstUser.content);
    if (base.isEmpty) {
      base = '未命名对话';
    }
    var title = '$base（分支）';
    if (existingTitles.contains(title)) {
      var n = 2;
      while (existingTitles.contains('$base（分支 $n）')) {
        n++;
      }
      title = '$base（分支 $n）';
    }
    final now = DateTime.now();
    return {
      'id': 'sess-${now.microsecondsSinceEpoch}',
      'title': title,
      'createdAt': now.millisecondsSinceEpoch,
      'updatedAt': now.millisecondsSinceEpoch,
      'messages': [
        for (final message in kept)
          {'role': message.role, 'content': message.content},
      ],
    };
  }

  /// 历史落盘用的快照；还没有任何消息时返回 null。
  ///
  /// [workspace] 写入当前绑定工作区（默认空串）；[markResumable] = true 表示
  /// 应用退出 / 用户切走时这一轮仍未结束，落盘状态记为 `resumable` 并保留
  /// [interruptedPrompt]，供左侧多会话栏「可断点续跑」使用（CMD-097）。
  Map<String, Object?>? historyJson({
    String workspace = '',
    bool markResumable = false,
  }) {
    final id = sessionId;
    if (id == null || messages.isEmpty) {
      return null;
    }
    final firstUser = messages.firstWhere(
      (message) => message.role == 'user',
      orElse: () => messages.first,
    );
    var title = _sessionTitleBase(firstUser.content);
    if (title.isEmpty) {
      title = '未命名对话';
    }
    final steps = stepsJson();
    // 顶层压缩快照（CMD-045）：活跃会话恢复时用它把卡片与摘要一次拿回来。
    // 与 `steps` 里那张卡片同源 —— 前者是「最后一次压缩」，后者是「它落在时间线的哪一刻」。
    final compaction = latestCompaction;
    final resumable = markResumable || busy;
    return {
      'id': id,
      'title': title,
      'createdAt':
          createdAt?.millisecondsSinceEpoch ??
          DateTime.now().millisecondsSinceEpoch,
      'updatedAt': DateTime.now().millisecondsSinceEpoch,
      'messages': [
        for (final message in messages)
          {'role': message.role, 'content': message.content},
      ],
      if (steps.isNotEmpty) 'steps': steps,
      if (compaction != null && !compaction.isEmpty)
        'compaction': compaction.toJson(),
      if (turnDurationsMs.isNotEmpty) 'turnDurations': turnDurationsMs,
      // CMD-097：工作区 / 状态 / 改动文件 / 中断提问（全部可选，老记录安全降级）。
      'workspace': workspace,
      'status': resumable
          ? 'resumable'
          : (pendingApprovals.isNotEmpty ? 'waiting_approval' : 'completed'),
      'modifiedFiles': modifiedFiles,
      'interruptedPrompt': resumable ? _lastUserPrompt : '',
      // §待办 3-28.12 ①：逐轮时间线 + 最新一次的 SYSTEM / CONTEXT 两个兼容字段
      // （老宿主只认这两个键）。两者同源：都取时间线的最后一条。
      if (promptTimeline.isNotEmpty) ...{
        'promptTimeline': [
          for (final snapshot in promptTimeline) snapshot.toJson(),
        ],
        if (promptTimeline.last.systemSha.isNotEmpty)
          'system': {
            'chars': promptTimeline.last.systemChars,
            'sha256': promptTimeline.last.systemSha,
          },
        if (promptTimeline.last.contextPresent)
          'context': {
            'present': true,
            'chars': promptTimeline.last.contextChars,
            'sha256': promptTimeline.last.contextSha,
          },
      },
    };
  }

  /// 过程快照：对话流里除审批卡 / 文件卡外的**全部条目，按原顺序**落盘。
  ///
  /// 为什么不能只存正文：思考块、工具卡、工具输出、「已修改 …」都在条目里
  /// （v1 靠 `SessionStep[]` 落盘，这里同理）。审批卡只对当前进程有效，文件卡是
  /// 一次性呈递，两者都不还原。总量上限见 `_maxStepsChars`（超出丢掉更早的回合）。
  List<Map<String, Object?>> stepsJson() {
    final chips = <Map<String, Object?>>[];
    var total = 0;
    var budgetExhausted = false;
    for (final entry in entries.reversed) {
      if (entry.kind == ChatEntryKind.approval ||
          entry.kind == ChatEntryKind.file) {
        continue;
      }
      final chip = <String, Object?>{'kind': entry.kind.name};
      if (entry.toolName != null) {
        chip['name'] = entry.toolName;
      }
      if (entry.toolUseId != null) {
        chip['id'] = entry.toolUseId;
      }
      if (entry.detail != null) {
        chip['detail'] = _clipStep(entry.detail!);
      }
      if (entry.text.isNotEmpty) {
        final keepHead =
            entry.kind == ChatEntryKind.user ||
            entry.kind == ChatEntryKind.assistant ||
            entry.kind == ChatEntryKind.thinking ||
            entry.kind == ChatEntryKind.taskPhaseStart ||
            entry.kind == ChatEntryKind.taskPhaseDone;
        chip['text'] = keepHead
            ? _clipTextStep(entry.text)
            : _clipStep(entry.text);
      }
      // 微工单派发（CMD-127A）：清单与原始输入随条目落盘 —— 否则重开会话后
      // 气泡退回成整段提示词，正是这条要消掉的那个样子。
      if (entry.microOrder.isNotEmpty) {
        chip['microOrder'] = entry.microOrder;
      }
      if (entry.microOriginal.isNotEmpty) {
        chip['microOriginal'] = _clipTextStep(entry.microOriginal);
      }
      // 压缩卡片（CMD-045）：摘要 / 五段 / 结论**必须逐字段落盘**，不能只存 `text`
      // 那一行标题 —— 否则恢复会话后卡片还在、展开是空的，比没有卡片更误导。
      final compaction = entry.compaction;
      // 专职子代理卡片（CMD-051）：`subagent` 整块落盘，重开会话才能还原名字 / 提示词 /
      // 工具 / 步骤 / 报告。它的字数由各自的字段上限管（见 chat_history.rs 的 `trim_subagent`）。
      if (entry.subagent != null) {
        chip['subagent'] = entry.subagent!.toJson();
      }
      // CMD-080：最终回答的动作条指标也随会话落盘 —— 否则切回历史后
      // 「输出 tokens / tok/s / 耗时」全部消失，只剩两颗没有上下文的图标。
      if (entry.outputTokens > 0 ||
          entry.durationMs > 0 ||
          entry.inputTokens > 0 ||
          entry.cacheReadTokens > 0 ||
          entry.cacheCreateTokens > 0) {
        chip['outputTokens'] = entry.outputTokens;
        chip['durationMs'] = entry.durationMs;
        chip['inputTokens'] = entry.inputTokens;
        chip['cacheReadTokens'] = entry.cacheReadTokens;
        chip['cacheCreateTokens'] = entry.cacheCreateTokens;
      }
      if (entry.kind == ChatEntryKind.compaction && compaction != null) {
        chip.addAll(compaction.toJson());
        // `seq` 由 chip 自己写（上面按 `entry.kind.name` 已放进 kind），
        // 这里补的是「这一张卡片在会话里的位置」，恢复时按它插回时间线。
        chip['seq'] = entry.seq;
        chips.add(chip);
        continue;
      }
      final size =
          '${chip['text'] ?? ''}'.length + '${chip['detail'] ?? ''}'.length;
      // 2026-11-20：用户提问永不因体积上限被丢。历史回写后「用户的问题消失」的根因
      // 之一就是这里按总量截断时把最早那条提问切掉了；过程块可以丢，任务锚点不行。
      //
      // 所以预算耗尽后只能 `continue`，**不能** `break`：这里是反向遍历，`break`
      // 会连同更早的 `user` 条目一起退出循环，那些提问就再也不会被收集到。
      //
      // CMD-045：压缩卡片同样**永不按预算丢** —— 它是那一段历史的替代物，
      // 按体积把它切掉就等于把「这里被压缩过」的证据抹了（摘要本身也已单独限长）。
      final isProtected =
          entry.kind == ChatEntryKind.user ||
          entry.kind == ChatEntryKind.compaction;
      if (!isProtected) {
        if (budgetExhausted || total + size > _maxStepsChars) {
          budgetExhausted = true;
          continue;
        }
      }
      if (!budgetExhausted) {
        total += size;
      }
      chips.add(chip);
    }
    var ordered = chips.reversed.toList();
    // 从完整回合开始（半截回合的工具结果会配不上工具卡）。
    final firstUser = ordered.indexWhere(
      (chip) => chip['kind'] == ChatEntryKind.user.name,
    );
    if (firstUser > 0) {
      ordered = ordered.sublist(firstUser);
    }
    // 正文被宿主裁剪过（超过 200 条）时，`messages` 里的提问比条目少：丢掉前面
    // 多出来的**整段**回合（到它的下一条提问为止），否则恢复出的提问在 `messages`
    // 里找不到（回退 / 重发会错位）。
    final userIndexes = <int>[
      for (var index = 0; index < ordered.length; index++)
        if (ordered[index]['kind'] == ChatEntryKind.user.name) index,
    ];
    final extra =
        userIndexes.length -
        messages.where((message) => message.role == 'user').length;
    final start = extra > 0 ? userIndexes[extra] : 0;
    return start == 0 ? ordered : ordered.sublist(start);
  }

  /// 会话标题的公共口径：压掉换行 / 多余空格，超过 60 个 **code point** 才截断。
  ///
  /// 不能用 `substring`（UTF-16 code unit）：第 60 个单元正好落在 emoji 的代理对
  /// 中间时会留下孤立代理项，过 FFI 落盘后变成 U+FFFD。
  static String _sessionTitleBase(String text) {
    final flat = text.replaceAll(RegExp(r'\s+'), ' ').trim();
    final runes = flat.runes;
    if (runes.length <= 60) {
      return flat;
    }
    return '${String.fromCharCodes(runes.take(60))}…';
  }

  /// 取开头 [maxUnits] 个 UTF-16 单元，但绝不在代理对中间下刀。
  ///
  /// `substring(0, n)` 的 `n` 正好落在 emoji / CJK Ext B 的**高位代理**后面时，
  /// 结果以孤立高位代理结尾，过 FFI 落盘后变成 U+FFFD。少一个字比留一个坏字好。
  static String _safeTakeHead(String text, int maxUnits) {
    if (text.length <= maxUnits) {
      return text;
    }
    var end = maxUnits;
    if (end > 0 && end < text.length) {
      final unit = text.codeUnitAt(end - 1);
      if (unit >= 0xD800 && unit <= 0xDBFF) {
        end -= 1;
      }
    }
    return text.substring(0, end);
  }

  /// 取结尾 [maxUnits] 个 UTF-16 单元，同样不切在代理对中间。
  static String _safeTakeTail(String text, int maxUnits) {
    if (text.length <= maxUnits) {
      return text;
    }
    var start = text.length - maxUnits;
    if (start > 0 && start < text.length) {
      final unit = text.codeUnitAt(start);
      if (unit >= 0xDC00 && unit <= 0xDFFF) {
        start += 1;
      }
    }
    return text.substring(start);
  }

  /// 落盘时的工具输出截断（保留尾部：工具输出真正有用的是结尾）。
  static String _clipStep(String text) {
    if (text.length <= _maxEntryChars) {
      return text;
    }
    return '…${_safeTakeTail(text, _maxEntryChars)}';
  }

  /// 落盘时的思考 / 正文 / 提问截断：保留开头（对话过程从头读才有意义），
  /// 只有超过 200k 的极端文本才截断。
  static String _clipTextStep(String text) {
    if (text.length <= _maxTextStepChars) {
      return text;
    }
    return '${_safeTakeHead(text, _maxTextStepChars)}…';
  }

  /// 只给单元测试：验证落盘截断不会切在 UTF-16 代理对中间。
  @visibleForTesting
  static String clipStepForTest(String text) => _clipStep(text);

  /// 只给单元测试：同上，正文 / 思考的头部截断。
  @visibleForTesting
  static String clipTextStepForTest(String text) => _clipTextStep(text);

  /// 只给单元测试：头部安全截断（任意上限）。
  @visibleForTesting
  static String safeTakeHeadForTest(String text, int maxUnits) =>
      _safeTakeHead(text, maxUnits);

  /// 只给单元测试：尾部安全截断（任意上限）。
  @visibleForTesting
  static String safeTakeTailForTest(String text, int maxUnits) =>
      _safeTakeTail(text, maxUnits);

  /// 恢复一份历史会话：界面条目与纯文本消息一起替换。
  ///
  /// [steps] 是落盘的过程快照（见 [stepsJson]）：按原顺序重建条目，
  /// 这样切回历史会话时思考块 / 工具卡 / 「已修改 …」都还在（v1 `historyStepHtml` 同口径）。
  /// 旧记录没有快照 ⇒ 只按正文（`messages`）重建，如实降级。
  void restore({
    required String id,
    required List<ChatMessage> messages,
    DateTime? createdAt,
    List<dynamic> steps = const [],
    List<int> turnDurations = const [],
    List<PromptSnapshot> promptTimeline = const [],
  }) {
    clear();
    sessionId = id;
    this.createdAt = createdAt;
    this.messages.addAll(messages);
    turnDurationsMs.addAll(turnDurations);
    this.promptTimeline.addAll(promptTimeline);
    if (promptTimeline.isNotEmpty) {
      final last = promptTimeline.last;
      systemChars = last.systemChars;
      systemSha = last.systemSha;
      contextPresent = last.contextPresent;
      contextChars = last.contextChars;
      contextSha = last.contextSha;
    }
    for (final step in steps) {
      final entry = stepEntryOf(step);
      if (entry != null) {
        _addEntry(entry);
      }
    }
    if (entries.isEmpty) {
      for (final message in messages) {
        _addEntry(
          ChatEntry(
            kind: message.role == 'user'
                ? ChatEntryKind.user
                : ChatEntryKind.assistant,
            text: message.content,
          ),
        );
      }
    } else {
      // 旧会话的 `steps` 可能因体积上限缺了最早的提问。正文 `messages` 是权威：
      // 进程块照旧保留，但每条用户提问都必须回到界面（否则回写后「问题消失」）。
      _restoreMissingQuestions(messages);
    }
    _assistantSinceUser = messages.any((m) => m.role == 'assistant') ? 1 : 0;
    // 恢复的会话同样记住最后一句提问：再次落盘时 interruptedPrompt 才有内容。
    _lastUserPrompt = '';
    for (final message in messages) {
      if (message.role == 'user' && message.content.trim().isNotEmpty) {
        _lastUserPrompt = message.content;
      }
    }
    restored = true;
  }

  /// 把 `messages` 里有、`entries` 里没有的用户提问按顺序插回去。
  ///
  /// 只插入**真正缺失**的提问：同一句话可能是被 `stepsJson` 截断（4000 字）过的，
  /// 用前缀比较避免把同一条又问一遍。插入位置跟着下一条用户条目的位置走，
  /// 因此顺序仍与历史一致。
  void _restoreMissingQuestions(List<ChatMessage> messages) {
    final expected = [
      for (final message in messages)
        if (message.role == 'user' && message.content.trim().isNotEmpty)
          message.content,
    ];
    if (expected.isEmpty) {
      return;
    }
    bool same(String left, String right) {
      final a = left.trim();
      final b = right.trim();
      return a == b ||
          (a.length >= 8 && a.startsWith(b)) ||
          (b.length >= 8 && b.startsWith(a));
    }

    var expectedIndex = 0;
    final merged = <ChatEntry>[];
    for (final entry in entries) {
      if (entry.kind == ChatEntryKind.user) {
        while (expectedIndex < expected.length &&
            !same(entry.text, expected[expectedIndex])) {
          merged.add(
            ChatEntry(kind: ChatEntryKind.user, text: expected[expectedIndex]),
          );
          expectedIndex++;
        }
        if (expectedIndex < expected.length) {
          expectedIndex++;
        }
      }
      merged.add(entry);
    }
    while (expectedIndex < expected.length) {
      merged.add(
        ChatEntry(kind: ChatEntryKind.user, text: expected[expectedIndex]),
      );
      expectedIndex++;
    }
    entries
      ..clear()
      ..addAll(merged);
  }

  void addNotice(String text) {
    _addEntry(ChatEntry(kind: ChatEntryKind.notice, text: text));
  }

  /// 中途掐掉当前回合的界面状态（CMD-053）。
  ///
  /// **为什么不能只靠 `result` 事件收口**：`_restartAgent()` 会 `stopAgent()` 杀掉
  /// 那个进程，于是这一轮永远不会有 `result` 回来。`busy` 留在 `true` 的后果是整块
  /// 界面死掉：输入栏换成「正在停止…」、发送变排队、任务抽屉永远转圈。
  ///
  /// 清的东西与 `_applyResult` 的正常收口**逐项对齐**（开着的助手 / 思考条目、准备好
  /// 还没落座的工具卡、进行中的子代理），只少两件：不结账用量、不记回合耗时 ——
  /// 那一轮没有回头路，凭空补一笔时长只会污染信息条。
  ///
  /// [notice] 非空时往对话流补一句旁注，让用户看见「这一轮是被谁掐的」，而不是
  /// 一条半截回答突然失去下文。
  void abortInFlight({String? notice}) {
    busy = false;
    _openAssistant = null;
    _openThinking = null;
    // 准备中的工具卡（§待办 3-28.17）：没有整包兜底时这些表不会自然清空，
    // 留着会让下一轮的 delta 写进上一轮那张卡。
    _draftToolCards.clear();
    _toolJsonBuffers.clear();
    _draftByIndex.clear();
    // 进行中的子代理：进程都没了，它的 `task_done` 也不会再来。
    // `SubagentRun.running` 是 final，只能换一份（同 `stepEntryOf` 的既有做法）。
    for (var i = 0; i < entries.length; i++) {
      final sub = entries[i].subagent;
      if (sub == null || !sub.running) {
        continue;
      }
      entries[i].subagent = sub.copyWith(running: false, error: '回合已中止');
    }
    // 回合已经结束 ⇒ 不可能还有能被认领的审批请求（同 `_applyResult`）。
    invalidateApprovals('本轮已中止');
    if (notice != null && notice.isNotEmpty) {
      addNotice(notice);
    }
  }

  /// CMD-079：`steer_dropped` / 其它「回合已结束」终态通知到达时强制收口。
  ///
  /// 后端明确说「回合已结束」，界面却还停在忙态，说明 `result` 在重启 / 审批回包
  /// 的竞态里被吞掉了。这里把忙碌转圈与执行分节清干净（与 `_applyResult` 的条目
  /// 收口逐项对齐，只不结账用量），让输入栏回到可发送状态。
  ///
  /// **有待处理审批时不动**：用户手上还有需要裁决的审批卡，此时清忙态会把
  /// 审批入口一起藏掉（审批卡只在忙态 / dock 里出现），反而更糟。
  void _finishStuckTurnAfterDrop() {
    if (!busy || pendingApprovals.isNotEmpty) {
      return;
    }
    busy = false;
    _openAssistant = null;
    _openThinking = null;
    _draftToolCards.clear();
    _toolJsonBuffers.clear();
    _draftByIndex.clear();
    _turnStartedAt = null;
  }

  /// 收到 agent 的回合终态相位（`Executing → Done`）时收口。
  ///
  /// 与 `_finishStuckTurnAfterDrop` 的区别只有一条：**相位是 agent 自己说的终态事实**，
  /// 比「steer 被丢弃」更硬，所以它连「有待处理审批」也照收 —— 那些审批是后台复盘
  /// fork 的残留，不该把已经结束的回合重新算成进行中（2026-12-05 口径）。
  /// 用量按逐请求累计结账（`result` 没来，那一笔就靠这里补）。
  void _finishByPhase(String notice) {
    if (!busy) {
      return;
    }
    // `result` 没来 ⇒ 没有权威 usage，退回本轮 `usage_delta` 的累计值结账。
    _settleUsage(null);
    busy = false;
    _openAssistant = null;
    _openThinking = null;
    _draftToolCards.clear();
    _toolJsonBuffers.clear();
    _draftByIndex.clear();
    _turnStartedAt = null;
    // 回合结束 ⇒ 残留审批一律作废（同 `_applyResult`，理由见那里）。
    invalidateApprovals(notice);
  }

  /// 已收到 `tool_result` 的 `tool_use_id`（活动面板判「还在跑」的唯一依据）。
  Set<String> get finishedToolIds {
    final ids = <String>{};
    for (final entry in entries) {
      if (entry.kind == ChatEntryKind.toolResult && entry.toolUseId != null) {
        ids.add(entry.toolUseId!);
      }
    }
    return ids;
  }

  /// 活动面板「正在跑」：有 `tool_use`、还没收到对应 `tool_result` 的工具。
  ///
  /// §待办 3-28.2：面板**只读同一份事件流**（`entries`），不新建状态源 ——
  /// 对话流里的工具卡与本面板永远是同一批对象，不会出现「面板说在跑、卡片说完了」。
  List<ChatEntry> get runningTools {
    final finished = finishedToolIds;
    return [
      for (final entry in entries)
        if (entry.kind == ChatEntryKind.toolUse &&
            entry.toolUseId != null &&
            !finished.contains(entry.toolUseId))
          entry,
    ];
  }

  /// 活动面板「待审批」：还没处理掉的审批卡。
  List<ChatEntry> get pendingApprovals => [
    for (final entry in entries)
      if (entry.kind == ChatEntryKind.approval && !entry.handled) entry,
  ];

  /// 活动面板「子代理」：`Agent` 工具的调用（结果有没有回来决定「在跑 / 已回」）。
  List<ChatEntry> get agentCalls => [
    for (final entry in entries)
      if (entry.kind == ChatEntryKind.toolUse && entry.toolName == 'Agent')
        entry,
  ];

  /// 取走上一条被 agent 丢弃的插入正文（只取一次；没有则 null）。
  ///
  /// 面板拿它填回输入框：撤回的气泡如果连正文都不还，用户就得重打一遍。
  String? takeDroppedSteer() {
    final text = _droppedSteer;
    _droppedSteer = null;
    return text;
  }

  /// `/compact` 的占位旁注：立刻给一条反馈，压缩完成后原地换成压缩卡片。
  ///
  /// [focus] 是 `/compact <关注点>` 那段文字，只回显在占位里（「已请求压缩上下文（重点：xxx）」）——
  /// agent 回事件时摘要本身已经反映了这个倾向，卡片不必再猜。
  void markCompactRequested({String focus = ''}) {
    final trimmed = focus.trim();
    _compactNote = ChatEntry(
      kind: ChatEntryKind.notice,
      text: trimmed.isEmpty ? '已请求压缩上下文，稍候…' : '已请求压缩上下文（重点：$trimmed），稍候…',
    );
    _addEntry(_compactNote!);
  }

  /// 把一张压缩卡片**原地**追加到对话流末尾（压缩发生的那一刻）。
  ///
  /// `seq` 在 `_addEntry` 里分配，因此卡片在条目序里占一个真实位置：恢复会话时
  /// `stepEntryOf` 按 `seq` 把它插回同一条时间线，不会漂到末尾。
  ChatEntry _appendCompaction(CompactionRecord record) {
    final entry = ChatEntry(
      kind: ChatEntryKind.compaction,
      text: record.headline,
      compaction: record.copyWith(seq: 0),
    );
    _addEntry(entry);
    entry.compaction = record.copyWith(seq: entry.seq);
    return entry;
  }

  /// 最近一次压缩的摘要正文（空 = 这次会话没压缩过）。
  ///
  /// 面板恢复会话时把它传给 `setHistoryPayload(compactionSummary:)` —— `chat.db` 里存的是
  /// 压缩**后**的可见对话，摘要本身不在其中，不钉回去模型就会把确定过的事重做一遍。
  String get latestCompactionSummary {
    final record = latestCompaction;
    return record?.summary.trim() ?? '';
  }

  /// 最近一次压缩的完整记录（没有就 null）。
  CompactionRecord? get latestCompaction {
    for (final entry in entries.reversed) {
      if (entry.kind == ChatEntryKind.compaction && entry.compaction != null) {
        return entry.compaction;
      }
    }
    return null;
  }

  /// `/rewind`：删掉最近一轮用户提问及其后的条目，返回被删的提问文本（给输入框回填）。
  ///
  /// 没有用户消息 / 正在跑回合时返回 null（面板先判 `busy`）。
  String? rewindLastUser() {
    final entryIndex = entries.lastIndexWhere(
      (entry) => entry.kind == ChatEntryKind.user,
    );
    if (entryIndex < 0) {
      return null;
    }
    return rewindTo(entries[entryIndex]);
  }

  /// 回退到**某一条用户消息**（v1 消息动作条的「回退到此处」/「重试」）：
  /// 删掉它及其后的条目与纯文本消息，返回该提问文本（「重试」用它直接重发）。
  ///
  /// 只回退对话，不碰磁盘文件 —— 与 v1 的「连同文件快照一起还原」不同，
  /// 面板上如实写「仅回退对话」。
  String? rewindTo(ChatEntry entry) {
    if (busy || entry.kind != ChatEntryKind.user) {
      return null;
    }
    final entryIndex = entries.indexOf(entry);
    if (entryIndex < 0) {
      return null;
    }
    // 该条目是第几条 user 条目 ⇒ 对应 `messages` 里第几条 user 消息
    // （思考 / 工具 / 旁注不进 messages，不会让两边错位）。
    final ordinal = entries
        .take(entryIndex)
        .where((item) => item.kind == ChatEntryKind.user)
        .length;
    var messageIndex = -1;
    var seen = 0;
    for (var i = 0; i < messages.length; i++) {
      if (messages[i].role != 'user') {
        continue;
      }
      if (seen == ordinal) {
        messageIndex = i;
        break;
      }
      seen++;
    }
    if (messageIndex < 0) {
      return null;
    }
    final removed = messages[messageIndex].content;
    messages.removeRange(messageIndex, messages.length);
    entries.removeRange(entryIndex, entries.length);
    // 被回退掉的条目里可能有还没确认的插入 ⇒ 队列只留还在界面上的那些。
    _pendingSteers.removeWhere((pending) => !entries.contains(pending));
    // 回退到第 `ordinal` 轮之前 ⇒ 耗时表也砍到同一位置（信息条不能留着已删回合的数字）。
    if (turnDurationsMs.length > ordinal) {
      turnDurationsMs.removeRange(ordinal, turnDurationsMs.length);
    }
    _toolResults.clear();
    _compactNote = null;
    _openAssistant = null;
    _openThinking = null;
    _assistantSinceUser = 0;
    return removed;
  }

  void addError(String text) {
    _addEntry(ChatEntry(kind: ChatEntryKind.error, text: text));
    busy = false;
  }

  /// 折叠一条 stdout 事件。
  void apply(Map<String, dynamic> event) {
    switch (event['type']) {
      case 'system':
        _applySystem(event);
      case 'stream_event':
        _applyStreamEvent(event['event']);
      case 'assistant':
        _applyAssistant(event['message']);
      case 'user':
        _applyUserMessage(event['message']);
      case 'tool_output':
        _applyToolOutput(event);
      case 'usage_delta':
        final usage = event['usage'];
        if (usage is Map) {
          // 一次请求的上下文体积 = in + read + create（与 agent 的水位口径同源；
          // 输出不属于「已占用上下文」，不算进来）。
          final context =
              _asInt(usage['in']) +
              _asInt(usage['read']) +
              _asInt(usage['create']);
          if (context > 0) {
            lastContextTokens = context;
          }
          inputTokens += _asInt(usage['in']);
          outputTokens += _asInt(usage['out']);
          // 逐请求累计：`result.usage` 缺失（回合被取消 / 被强杀）时用它结账。
          _turnInput += _asInt(usage['in']);
          _turnRead += _asInt(usage['read']);
          _turnCreate += _asInt(usage['create']);
          _turnOutput += _asInt(usage['out']);
          _turnRequests += 1;
        }
      case 'control_request':
        _applyControlRequest(event);
      case 'control_cancel_request':
        _cancelApproval(event['request_id']);
      case 'error':
        // CMD-064：桥接 / 进程层上报的致命错误（不是 `result` 收口）。不清忙态的话
        // 输入栏会永远停在「正在停止…」——这里统一走 `addError`（它顺手 `busy = false`）。
        final message = _strOf(event['message']).isNotEmpty
            ? _strOf(event['message'])
            : _strOf(event['error']).isNotEmpty
            ? _strOf(event['error'])
            : _strOf(event['text']);
        addError(message.isEmpty ? 'agent 报告了一个错误（详见日志）' : message);
      case 'result':
        _applyResult(event);
    }
  }

  void _applySystem(Map<String, dynamic> event) {
    switch (event['subtype']) {
      // 回合相位（agent 的 `set_turn_phase` 每次变化都发）：`terminal` 为 true
      // 表示这一轮真的结束了。**这是 `busy` 的第二条解除路径** —— `result` 走
      // stdout，写丢掉的时候（管道满 / 句柄被换 / 宿主刚重启）界面上却完全看不出来，
      // 于是一个已经做完的回合会永远显示「进行中」，用户只能重复发消息去撞它
      // （用户 2026-12-05：已经到第 3 次）。相位事件与 `result` 同源但不同时机，
      // 收口条件只看事实，不依赖那一条是否送达。
      case 'turn_phase':
        if (event['terminal'] == true && busy) {
          _finishByPhase('回合已结束');
        }
      case 'init':
        final model = event['model'];
        if (model is String && model.isNotEmpty) {
          modelName = model;
        }
        // §待办 3-28.8：预算与两档阈值都来自 agent 的同名常量（不复制数字）。
        final limit = _asInt(event['max_context_tokens']);
        if (limit > 0) {
          contextLimit = limit;
        }
        final elide = event['elide_ratio'];
        if (elide is num && elide > 0 && elide < 1) {
          elideRatio = elide.toDouble();
        }
        final drop = event['drop_ratio'];
        if (drop is num && drop > 0 && drop <= 1) {
          dropRatio = drop.toDouble();
        }
        // §待办 3-28.11：清单超预算的技能不会进系统提示词 —— 只给一次旁注
        // （init 每轮都发，重复提示就是噪音）。
        final listing = event['skills_listing'];
        if (listing is Map) {
          skillTotal = _asInt(listing['total']);
          skillListed = _asInt(listing['listed']);
          if (skillOmitted > 0 && !_skillBudgetNoticed) {
            _skillBudgetNoticed = true;
            addNotice(
              '技能清单超出预算：共 $skillTotal 个，只有 $skillListed 个进了系统提示词'
              '（其余 $skillOmitted 个模型看不到）。缩短技能描述即可全部列出。',
            );
          }
        }
        // §待办 3-28.12 ①：SYSTEM / CONTEXT 两栏（只有哈希与字符数，正文不发）。
        final prompt = event['system_prompt'];
        if (prompt is Map) {
          systemChars = _asInt(prompt['chars']);
          final sha = prompt['sha256'];
          if (sha is String) {
            systemSha = sha;
          }
        }
        final context = event['context_block'];
        if (context is Map) {
          contextPresent = context['present'] == true;
          contextChars = _asInt(context['chars']);
          final sha = context['sha256'];
          if (sha is String) {
            contextSha = sha;
          }
        }
        // 逐轮时间线：每次 init 一条（agent 每轮都发）。老 agent 两项都没有 ⇒ 不追加，
        // 免得在轨迹里造出一串「全是 0」的假轮次。
        if (prompt is Map || context is Map) {
          final turn = promptTimeline.isEmpty
              ? 1
              : promptTimeline.last.turn + 1;
          promptTimeline.add(
            PromptSnapshot(
              turn: turn,
              systemChars: systemChars,
              systemSha: systemSha,
              contextPresent: contextPresent,
              contextChars: contextChars,
              contextSha: contextSha,
            ),
          );
          if (promptTimeline.length > maxPromptSnapshots) {
            promptTimeline.removeRange(
              0,
              promptTimeline.length - maxPromptSnapshots,
            );
          }
        }
      case 'api_retry':
        addNotice('接口重试中（第 ${_asInt(event['attempt'])} 次）…');
      case 'steer_inserted':
        // §待办 3-28.1「立即插入」的落地回执：agent 只在**轮首安全点**注入
        // （工具批中途不插，否则拆坏 `tool_use` / `tool_result` 配对）。
        // 这句话是「真正生效」的时刻 —— 不做这一条，用户会以为消息丢了。
        if (_pendingSteers.isNotEmpty) {
          _pendingSteers.removeAt(0);
        }
        final chars = _asInt(event['chars']);
        addNotice('已插入本回合（轮首生效${chars > 0 ? '，$chars 字' : ''}）');
      case 'steer_dropped':
        // 回合已被预算 / 轮次硬收口收尾，这条插入赶不上安全点 ⇒ agent 直接丢弃。
        // 界面必须跟着撤回：那条气泡从没进过 agent 的 history，留着就是假的。
        String? retracted;
        if (_pendingSteers.isNotEmpty) {
          final entry = _pendingSteers.removeAt(0);
          retracted = entry.text;
          entries.remove(entry);
          // 同文提问可能有多条 ⇒ 从尾部摘第一条 user（就是刚撤的这条）。
          for (var i = messages.length - 1; i >= 0; i--) {
            if (messages[i].role == 'user' &&
                messages[i].content == retracted) {
              messages.removeAt(i);
              break;
            }
          }
          _droppedSteer = retracted;
        }
        addNotice(
          '这条插入没赶上本轮（回合已结束），已撤回'
          '${retracted == null ? '' : '并放回输入框'} —— 请重新发送。',
        );
        // CMD-079：`steer_dropped` 本身就证明**后端回合已经结束**。如果界面还停在
        // 忙态（转圈 + 停止键）且没有待用户处理的审批，就立刻按回合收口落下忙态，
        // 否则这一轮永远等不到后续事件，输入栏会一直卡在「生成中」。
        _finishStuckTurnAfterDrop();
      case 'context_compacted':
        // 压缩卡片（CMD-045）：占位旁注**原地**变成一张卡片，其余情况在当前位置补一张。
        //
        // 为什么原地：用户点 `/compact` 的位置就是压缩在时间线上的位置。改成「补在末尾」
        // 会让卡片落到压缩**之后**的对话下面，读起来像「刚才又压了一次」。
        final elided = _asInt(event['elided']);
        final dropped = _asInt(event['dropped']);
        elidedItems += elided;
        droppedItems += dropped;
        usageRevision++;
        final record = CompactionRecord.fromEvent(event);
        if (record.isEmpty) {
          // 压不动（空历史 / 无可压缩内容）：只把占位改成一句结果，不插空卡片。
          const text = '上下文已压缩：省略 0 个工具结果，丢弃 0 条早期消息';
          final emptyNote = _compactNote;
          if (emptyNote != null) {
            emptyNote.text = text;
            _compactNote = null;
          } else {
            addNotice(text);
          }
          break;
        }
        final placeholder = _compactNote;
        _compactNote = null;
        if (placeholder != null) {
          // 占位**换类型**：`ChatEntry.kind` 是 final，不能把 notice 改成 compaction，
          // 只能在同一位置换一条新条目。位置（下标）必须守住 —— 那就是压缩发生的那一刻。
          final at = entries.indexOf(placeholder);
          final card = ChatEntry(
            kind: ChatEntryKind.compaction,
            text: record.headline,
            compaction: record,
          );
          card.seq = placeholder.seq;
          card.compaction = record.copyWith(seq: card.seq);
          if (at >= 0) {
            entries[at] = card;
            break;
          }
        }
        _appendCompaction(record);
      case 'budget_extended':
        addNotice('上下文已压缩，继续执行');
      case 'budget_exhausted':
        addNotice('本轮花费已达上限，AI 正在收尾作答');
      case 'rounds_exhausted':
        addNotice('本轮工具调用已达上限，AI 正在收尾作答');
      // CMD-064：core-agent 的硬收口事件。它们代表「这一轮已经被强制收尾」，
      // 各给一条能读懂原因的旁注；真正把忙态落下的是紧随其后的 `result`。
      // 不认这些 subtype 时界面只看到对话突然停住，像卡死。
      case 'no_progress_hard_stop':
        addNotice('本轮已停止：连续 ${_asInt(event['rounds'])} 轮没有新证据（已完成的改动都保留）。');
      case 'tool_fail_hard_stop':
        final failedTool = _strOf(event['tool']);
        addNotice(
          '本轮已停止：${failedTool.isEmpty ? '同一个工具' : failedTool} 连续失败 '
          '${_asInt(event['rounds'])} 轮（已完成的改动都保留）。',
        );
      case 'budget_hard_stop':
        addNotice(
          event['scope'] == 'task'
              ? '本轮已停止：任务级成本预算用尽（已完成的改动都保留）。'
              : '本轮已停止：本问花费达到上限（已完成的改动都保留）。',
        );
      case 'rounds_hard_stop':
        addNotice('本轮已停止：工具调用达到 ${_asInt(event['rounds'])} 轮上限（已完成的改动都保留）。');
      case 'hook_blocked':
        // 正常路径是 `result.subtype=hook_blocked`（`_applyResult` 会按错误行收口）；
        // 这里兜住把它发成 system 事件的实现，保证用户看得见「为什么没反应」。
        final hookReason = _strOf(event['reason']);
        addNotice(
          '本轮被 hook 拦下：${hookReason.isEmpty ? '用户脚本拒绝了这次提问' : hookReason}',
        );
      case 'plan_mode':
        _applyPlanMode(event['state'], event['reason']);
      case 'background_started':
        _applyBackgroundStarted(event);
      case 'background_done':
        final id = event['id'] is String ? event['id'] as String : '';
        backgroundCommands.removeWhere((command) => command.id == id);
      case 'task_started':
        // CMD-051：先把专职卡片接到这次 `Agent` 调用上（前台 / 后台都接）。
        _applyTaskStarted(event);
        // §待办 3-28.7：只有 `background: true` 这一支进面板 —— 前台子代理已经有
        // 自己的 `Agent` 工具卡（结果回没回来决定「在跑 / 已回」），再列一遍就是两份状态。
        if (event['background'] != true) {
          break;
        }
        final startId = event['task_id'] is String
            ? event['task_id'] as String
            : '';
        if (startId.isEmpty) {
          break;
        }
        backgroundTasks.removeWhere((task) => task.id == startId);
        final started = BackgroundTask(
          id: startId,
          label: event['description'] is String
              ? event['description'] as String
              : '',
          role: event['role'] is String ? event['role'] as String : 'general',
          startedMs: _asInt(event['started_ms']),
        );
        started.agentName = _strOf(event['agent_name']);
        started.reused = event['reused'] == true;
        started.customPrompt = _strOf(event['custom_prompt']);
        backgroundTasks.add(started);
      case 'task_progress':
        // CMD-051：卡片上的「第 N 步」与工具名都跟着这两个事件走。
        _applyTaskProgress(event);
        final progressId = event['task_id'] is String
            ? event['task_id'] as String
            : '';
        for (final task in backgroundTasks) {
          if (task.id != progressId) {
            continue;
          }
          task.round = _asInt(event['round']);
          final tool = event['tool'];
          if (tool is String && tool.isNotEmpty) {
            task.tool = tool;
          }
        }
      case 'task_done':
        _applyTaskDone(event);
        final doneId = event['task_id'] is String
            ? event['task_id'] as String
            : '';
        if (event['background'] != true || doneId.isEmpty) {
          break;
        }
        final index = backgroundTasks.indexWhere((task) => task.id == doneId);
        if (index < 0) {
          break;
        }
        final task = backgroundTasks[index];
        task.running = false;
        task.elapsedMs = _asInt(event['ms']);
        task.spent = _asInt(event['spent']);
        if (task.agentName.isEmpty) {
          task.agentName = _strOf(event['agent_name']);
        }
        final cancelled = event['cancelled'] == true;
        final ok = event['ok'] == true;
        final partial = event['partial'] == true;
        task.status = cancelled
            ? 'cancelled'
            : !ok
            ? 'failed'
            : partial
            ? 'partial'
            : 'done';
        // 用户必须知道「它跑完了、报告在哪」—— 报告本体进下一轮的 tool_result，
        // 不在对话流里复制一遍（复制就是第二份真相）。
        final seconds = (task.elapsedMs / 1000).toStringAsFixed(1);
        addNotice(
          cancelled
              ? '后台子代理「${task.title}」已终止'
              : !ok
              ? '后台子代理「${task.title}」失败'
              : partial
              ? '后台子代理「${task.title}」部分完成（${seconds}s，撞了轮数或预算上限），'
                    '报告将在下一轮并入'
              : '后台子代理「${task.title}」已完成（${seconds}s），报告将在下一轮并入',
        );
      case 'hook_note':
        _applyHookNote(event);
      case 'user_file':
        _applyUserFile(event['file']);
      case 'preview_open':
        // 预览窗标签：不在对话流里落卡片，交给面板转给预览窗（见 ChatPanel）。
        final tab = event['tab'];
        if (tab is Map) {
          previewRequests.add(Map<String, dynamic>.from(tab));
        }
      case 'workspace_changed':
        // `SetWorkspace` 已获用户批准并生效：面板把路径写进 chat_settings，
        // 预览窗下一拍轮询就会显示新项目（只读）。
        final path = event['path'];
        if (path is String && path.trim().isNotEmpty) {
          workspaceChanges.add(path.trim());
        }
      case 'push_notification':
        _applyPushNotification(event['notification']);
      case 'mcp_config_changed':
        // v2 还没有 MCP 配置界面 / 热重启；如实提示，不假装已生效。
        addNotice('MCP 配置已变更：重启 agent 后生效');
      case 'attachment_note':
        // 用户 2026-12-05 口径：这类「附件被跳过」不再往对话流里落提示。
        // 常见的那条（剪贴板 BMP）已经由 agent 侧就地转成 PNG 发出去
        // （core-agent `bmp_to_png`），所以真正走到这里的只剩端点不收的格式
        // （TIFF / HEIC 之类）。它们的原因仍然逐条记在 agent 日志里
        // （`push_steering_message` 的 `log::warn`），只是不打断对话流。
        break;
    }
  }

  /// ── 专职子代理（CMD-051）────────────────────────────────────────
  ///
  /// 数据流只有一条：`tool_use` 播种 → `task_started` 认领 → `task_progress` 长步 →
  /// `task_done` 收口 → `tool_result` 附报告。卡片与本模型的其它状态一样，
  /// **只由事件驱动**，不自己推断谁在跑。

  static String _strOf(dynamic value) => value is String ? value : '';

  /// 入参 → [SubagentRun]（`name` / `role` / `description` / `system_prompt` /
  /// `allowed_tools` / `background`）。`tool_use` 一到达就要能画出卡片。
  SubagentRun _seedSubagent(
    dynamic input, {
    String? toolUseId,
    SubagentRun? previous,
  }) {
    final map = input is Map ? input : const {};
    return SubagentRun(
      taskId: previous?.taskId ?? '',
      toolUseId: toolUseId ?? previous?.toolUseId ?? '',
      name: _strOf(map['name']),
      role: _strOf(map['role']).isEmpty ? 'general' : _strOf(map['role']),
      description: _strOf(map['description']),
      customPrompt: _strOf(map['system_prompt']),
      allowedTools: [
        for (final t
            in (map['allowed_tools'] is List
                ? map['allowed_tools'] as List
                : const []))
          if (t is String && t.trim().isNotEmpty) t,
      ],
      reused: previous?.reused ?? false,
      steps: previous?.steps ?? const [],
      running: true,
      elapsedMs: previous?.elapsedMs ?? 0,
      partial: false,
      error: '',
      report: previous?.report ?? '',
      background: map['background'] == true,
    );
  }

  /// 找到这次 `task_*` 事件对应的专职卡片条目。
  ///
  /// 三级回落：`tool_use_id` → `task_id` → 最近一条**还没有 taskId** 的 `Agent` 卡片。
  /// 最后一级是为了兼容不带 `tool_use_id` 的老 agent：同一回合内的派发按到达顺序落座。
  ChatEntry? _subagentEntryFor(Map<String, dynamic> event) {
    final toolUseId = _strOf(event['tool_use_id']);
    final taskId = _strOf(event['task_id']);
    ChatEntry? fallback;
    for (final entry in entries) {
      if (entry.subagent == null) {
        continue;
      }
      if (toolUseId.isNotEmpty && entry.toolUseId == toolUseId) {
        return entry;
      }
      if (taskId.isNotEmpty && entry.subagent!.taskId == taskId) {
        return entry;
      }
      if (entry.subagent!.taskId.isEmpty) {
        fallback ??= entry;
      }
    }
    return fallback;
  }

  void _applyTaskStarted(Map<String, dynamic> event) {
    final entry = _subagentEntryFor(event);
    final run = entry?.subagent;
    if (entry == null || run == null) {
      return;
    }
    // 事件里的字段更权威（agent 已做过名字规范化 / 提示词清洗）；空值不覆盖播种值。
    final name = _strOf(event['agent_name']);
    final role = _strOf(event['role']);
    final prompt = _strOf(event['custom_prompt']);
    entry.subagent = run.copyWith(
      taskId: _strOf(event['task_id']).isEmpty
          ? run.taskId
          : _strOf(event['task_id']),
      name: name.isEmpty ? run.name : name,
      role: role.isEmpty ? run.role : role,
      reused: event['reused'] == true,
      customPrompt: prompt.isEmpty ? run.customPrompt : prompt,
      allowedTools: event['allowed_tools'] is List
          ? [
              for (final t in event['allowed_tools'] as List)
                if (t is String && t.trim().isNotEmpty) t,
            ]
          : run.allowedTools,
      running: true,
    );
  }

  void _applyTaskProgress(Map<String, dynamic> event) {
    final entry = _subagentEntryFor(event);
    final run = entry?.subagent;
    if (entry == null || run == null) {
      return;
    }
    final step = _asInt(event['step']);
    final round = _asInt(event['round']);
    final tool = _strOf(event['tool']);
    // 一条「第 N 步：Read」；轮首那条（`tool` 为空）记成「第 R 轮思考」而不是塞个空工具名。
    final label = tool.isEmpty
        ? '第 $round 轮：思考中'
        : '第 ${step > 0 ? step : round} 步：$tool';
    if (run.steps.isNotEmpty && run.steps.last == label) {
      return;
    }
    final capped = [...run.steps, label];
    if (capped.length > SubagentRun._maxSteps) {
      capped.removeRange(0, capped.length - SubagentRun._maxSteps);
    }
    entry.subagent = run.copyWith(steps: capped, running: true);
  }

  void _applyTaskDone(Map<String, dynamic> event) {
    final entry = _subagentEntryFor(event);
    final run = entry?.subagent;
    if (entry == null || run == null) {
      return;
    }
    // 用户从活动面板停掉的那次（CMD-051R）：`ok` 可能仍是 false 且 `error` 为空，
    // 光靠下面那条回落会显示成「子代理失败」—— 那不是失败，是用户自己收的手。
    if (event['cancelled'] == true) {
      entry.subagent = run.copyWith(
        running: false,
        elapsedMs: _asInt(event['ms']),
        error: '已终止',
        background: event['background'] == true || run.background,
      );
      return;
    }
    final ok = event['ok'] == true;
    entry.subagent = run.copyWith(
      running: false,
      elapsedMs: _asInt(event['ms']),
      partial: event['partial'] == true,
      error: ok
          ? ''
          : (_strOf(event['error']).isEmpty ? '子代理失败' : _strOf(event['error'])),
      background: event['background'] == true || run.background,
    );
  }

  /// `tool_result` 落到某张专职卡片上：报告进 `subagent.report`，卡片收口。
  void _attachSubagentReport(String toolUseId, String text, bool isError) {
    for (final entry in entries) {
      final run = entry.subagent;
      if (run == null || entry.toolUseId != toolUseId) {
        continue;
      }
      // 后台派发（CMD-051R）：`tool_result` 里只有一句「已派出」的 ack，不是报告。
      // 把它当成结果是这张卡最显眼的错 —— 任务还在跑，卡片却收口了，报告位也被
      // 一句 ack 占住（真正的好处要等 `task_done(background: true)` 或下一轮的回灌）。
      if (run.background && !isError) {
        return;
      }
      entry.subagent = run.copyWith(
        running: false,
        report: isError ? run.report : text,
        error: isError ? text : run.error,
      );
      return;
    }
  }

  /// 计划模式横幅：只跟着 agent 的 `system/plan_mode` 广播走（不自行推断），单例复用。
  void _applyPlanMode(dynamic state, dynamic reason) {
    final on = state == 'on';
    final label = on ? '计划模式：只读，模型会先给出计划再动手' : '计划已批准，写权限恢复';
    final suffix = reason is String && reason.trim().isNotEmpty
        ? ' · ${reason.trim()}'
        : '';
    final text = '$label$suffix';
    final note = _planNote;
    if (note != null) {
      note.text = text;
      return;
    }
    _planNote = ChatEntry(kind: ChatEntryKind.notice, text: text);
    _addEntry(_planNote!);
  }

  /// 后台命令登记（v1 `backgroundCmds.set`）：同一个后台 id 只留一条。
  void _applyBackgroundStarted(Map<String, dynamic> event) {
    final id = event['id'] is String ? event['id'] as String : '';
    if (id.isEmpty) {
      return;
    }
    final toolUseId = event['tool_use_id'] is String
        ? event['tool_use_id'] as String
        : '';
    final label = event['label'] is String ? event['label'] as String : '';
    final pid = event['pid'] is int ? event['pid'] as int : 0;
    backgroundCommands.removeWhere((command) => command.id == id);
    backgroundCommands.add(
      BackgroundCommand(id: id, toolUseId: toolUseId, label: label, pid: pid),
    );
  }

  /// 权限 hook 的裁决 / 输出 / 失败（v1 `renderHookNote` 的等价物）。
  void _applyHookNote(Map<String, dynamic> event) {
    final items = event['items'];
    if (items is! List || items.isEmpty) {
      return;
    }
    final lines = <String>[];
    for (final item in items) {
      if (item is! Map) {
        continue;
      }
      final command = item['command'];
      lines.add(
        '[${item['kind'] ?? '?'}] ${item['text'] ?? ''}'
        '${command is String && command.isNotEmpty ? ' — $command' : ''}',
      );
    }
    if (lines.isEmpty) {
      return;
    }
    final hookEvent = event['hook_event'] is String
        ? event['hook_event'] as String
        : 'hook';
    final tool = event['tool_name'] is String
        ? event['tool_name'] as String
        : '';
    addNotice(
      'hook $hookEvent${tool.isEmpty ? '' : ' · $tool'} · ${lines.length} 条\n'
      '${lines.join('\n')}',
    );
  }

  void _applyUserFile(dynamic file) {
    if (file is! Map) {
      return;
    }
    final path = file['path'] is String ? file['path'] as String : '';
    if (path.isEmpty) {
      return;
    }
    final name = file['name'];
    _addEntry(
      ChatEntry(
        kind: ChatEntryKind.file,
        filePath: path,
        fileName: name is String && name.trim().isNotEmpty ? name : path,
        fileKind: file['kind'] is String ? file['kind'] as String : 'other',
        fileSize: _asInt(file['size']),
        filePreview: file['preview'] is String ? file['preview'] as String : '',
      ),
    );
    // AI 产出的文件也自动进入预览区（绝对路径原样引用，不复制）。
    previewRequests.add({
      'title': name is String && name.trim().isNotEmpty ? name : path,
      'kind': 'file',
      'target': path,
      'auto': true,
    });
  }

  /// `TodoWrite` 的完整清单：整体替换（同一轮内多次写入只留最后一次）。
  void _applyTodoWrite(dynamic input) {
    if (input is! Map) {
      return;
    }
    final list = input['todos'];
    if (list is! List) {
      return;
    }
    final parsed = <TodoItem>[
      for (final item in list)
        if (item is Map)
          TodoItem(
            content: item['content'] is String ? item['content'] as String : '',
            status: item['status'] is String
                ? item['status'] as String
                : 'pending',
          ),
    ];
    todos
      ..clear()
      ..addAll(parsed);
    // 当前用户提问序号（0 起）；一条 TodoWrite 只更新它所属的那一轮。
    final turn =
        entries.where((entry) => entry.kind == ChatEntryKind.user).length - 1;
    if (turn >= 0) {
      turnTodos[turn] = List<TodoItem>.of(todos);
    }
    if (parsed.isEmpty) {
      _currentPhase = null;
      return;
    }

    // 当前待办：进行中 > 待办 > 保持当前项（全部完成）> 最后一条。
    var activeIndex = parsed.indexWhere((item) => item.status == 'in_progress');
    if (activeIndex < 0) {
      activeIndex = parsed.indexWhere((item) => item.status == 'pending');
    }
    final current = _currentPhase;
    if (activeIndex < 0 && current != null) {
      activeIndex = parsed.indexWhere(
        (item) => item.content == current.content,
      );
    }
    if (activeIndex < 0) {
      activeIndex = parsed.length - 1;
    }
    final content = parsed[activeIndex].content.trim();
    if (content.isEmpty) {
      _currentPhase = null;
      return;
    }
    final title = summarizeTaskTitle(content);
    // 同一个待办被改名：**不原地改旧阶段的标题**（用户 2026-11-21 报障：会改上一次
    // 小待办任务的名字）。名字变了就开一个新阶段，旧抽屉保持创建时的名字。
    if (current != null &&
        current.slot == activeIndex &&
        current.content == content) {
      return;
    }
    // 本轮第一个阶段认领本轮早先的过程条目；后续阶段从 TodoWrite 之后开始。
    final startSeq = current == null && turn >= 0
        ? _turnStartSeq
        : _nextEntrySeq;
    final phase = TodoPhase(
      id: _nextPhaseId++,
      startSeq: startSeq,
      slot: activeIndex,
      content: content,
      title: title,
    );
    todoPhases.add(phase);
    _currentPhase = phase;
  }

  /// `TaskPhase` 的入参 → 两个锚点条目（start / done）。
  ///
  /// 只接受 `state` + `title` / `summary`；两端文字都 trim，空值直接忽略，
  /// 不让模型发一条空的任务条或空白小总结。
  void _applyTaskPhase(dynamic input) {
    if (input is! Map) {
      return;
    }
    final state = input['state'];
    final title = input['title'];
    final summary = input['summary'];
    if (state == 'start' && title is String && title.trim().isNotEmpty) {
      _addEntry(
        ChatEntry(kind: ChatEntryKind.taskPhaseStart, text: title.trim()),
      );
      return;
    }
    if (state == 'done' && summary is String && summary.trim().isNotEmpty) {
      _addEntry(
        ChatEntry(kind: ChatEntryKind.taskPhaseDone, text: summary.trim()),
      );
    }
  }

  /// 某一轮任务抽屉的标题：优先取该轮待办（进行中 > 待办 > 最后一条完成）。
  ///
  /// 没有 TodoWrite 的回合返回 null，由调用方回落到用户提问概括。
  String? todoTitleForTurn(int turn) {
    final list = turnTodos[turn];
    if (list == null || list.isEmpty) {
      return null;
    }
    final active = list.where((item) => item.status == 'in_progress').toList();
    final pending = list.where((item) => item.status == 'pending').toList();
    final chosen = active.isNotEmpty
        ? active.first
        : (pending.isNotEmpty ? pending.first : list.last);
    final title = summarizeTaskTitle(chosen.content);
    return title.trim().isEmpty ? null : title;
  }

  void _applyPushNotification(dynamic notification) {
    if (notification is! Map) {
      return;
    }
    final title = notification['title'] is String
        ? notification['title'] as String
        : '';
    final body = notification['body'] is String
        ? notification['body'] as String
        : '';
    final text = [
      title,
      body,
    ].where((part) => part.trim().isNotEmpty).join(' — ');
    if (text.isNotEmpty) {
      addNotice('通知：$text');
    }
  }

  void _applyStreamEvent(dynamic payload) {
    if (payload is! Map) {
      return;
    }
    switch (payload['type']) {
      case 'content_block_start':
        // §待办 3-28.17：工具调用还没发完就先摆一张卡（工具名立刻可见），
        // 参数在 `input_json_delta` 里逐段解析（解析不出就只报进度，不猜）。
        final block = payload['content_block'];
        if (block is! Map || block['type'] != 'tool_use') {
          return;
        }
        final id = block['id'];
        if (id is! String || id.isEmpty) {
          return;
        }
        if (block['name'] == 'TodoWrite' || block['name'] == 'TaskPhase') {
          // TodoWrite 只画待办清单、TaskPhase 只产出任务条/小总结，都不占命令卡
          // （这里也不建草稿卡，免得闪一下又消失）。
          return;
        }
        final entry = ChatEntry(
          kind: ChatEntryKind.toolUse,
          toolName: block['name'] is String ? block['name'] as String : '工具调用',
          toolUseId: id,
          detail: '准备参数…',
        );
        _addEntry(entry);
        _draftToolCards[id] = entry;
        final index = _asInt(payload['index']);
        _toolJsonBuffers[index] = StringBuffer();
        _draftByIndex[index] = entry;
      case 'content_block_delta':
        final delta = payload['delta'];
        if (delta is! Map) {
          return;
        }
        switch (delta['type']) {
          case 'text_delta':
            final text = delta['text'];
            if (text is String && text.isNotEmpty) {
              _appendStreaming(ChatEntryKind.assistant, text);
            }
          case 'thinking_delta':
            final thinking = delta['thinking'];
            if (thinking is String && thinking.isNotEmpty) {
              _appendStreaming(ChatEntryKind.thinking, thinking);
            }
          case 'input_json_delta':
            final chunk = delta['partial_json'];
            final buffer = _toolJsonBuffers[_asInt(payload['index'])];
            if (chunk is String && buffer != null) {
              buffer.write(chunk);
              final card = _draftByIndex[_asInt(payload['index'])];
              if (card != null) {
                card.detail = partialToolDetail(buffer.toString());
              }
            }
        }
      case 'message_stop':
        // 这里**不能**清 `_openAssistant` / `_openThinking`：core-agent 的
        // `message_stop` 之后紧跟着整包 `assistant` 消息，清掉就会让整包再建一条，
        // 于是同一段小输出在界面上出现两次（用户 2026-11-15 报障）。
        // 合并在 `_applyAssistant` 里做，合完再收口。
        break;
    }
  }

  void _appendStreaming(ChatEntryKind kind, String chunk) {
    final entry = kind == ChatEntryKind.assistant
        ? (_openAssistant ??= _newEntry(kind))
        : (_openThinking ??= _newEntry(kind));
    _append(entry, chunk);
    if (kind == ChatEntryKind.assistant) {
      _assistantSinceUser = 1;
    }
  }

  ChatEntry _newEntry(ChatEntryKind kind) {
    final entry = ChatEntry(kind: kind);
    return _addEntry(entry);
  }

  /// 统一入口：分配单调序号并加入 `entries`。
  T _addEntry<T extends ChatEntry>(T entry) {
    entry.seq = _nextEntrySeq++;
    entries.add(entry);
    return entry;
  }

  void _applyAssistant(dynamic message) {
    if (message is! Map) {
      return;
    }
    final content = message['content'];
    if (content is! List) {
      return;
    }
    final texts = <String>[];
    final thinkings = <String>[];
    for (final block in content) {
      if (block is! Map) {
        continue;
      }
      switch (block['type']) {
        case 'text':
          final text = block['text'];
          if (text is String && text.isNotEmpty) {
            texts.add(text);
          }
        case 'thinking':
          final thinking = block['thinking'];
          if (thinking is String && thinking.isNotEmpty) {
            thinkings.add(thinking);
          }
        case 'tool_use':
          final id = block['id'];
          final name = block['name'] is String
              ? block['name'] as String
              : '工具调用';
          // §待办 3-28.17：流式阶段已经摆过一张「准备中」的卡 ⇒ 原地补全参数，
          // 不再新增第二条（否则同一个工具会出现两张卡）。
          final draft = id is String ? _draftToolCards.remove(id) : null;
          // TodoWrite 只更新待办清单，不占命令卡（清单画在输入框上方的抽屉里）。
          if (name == 'TodoWrite') {
            if (draft != null) {
              entries.remove(draft);
            }
            _applyTodoWrite(block['input']);
            if (id is String) {
              _todoToolIds.add(id);
            }
            break;
          }
          // TaskPhase（2026-11-21）：把「小待办任务 / 小总结输出」做成真正的条目，
          // 不再靠助手正文位置猜边界 —— 前端按 start → 命令 → done 的顺序渲染。
          if (name == 'TaskPhase') {
            if (draft != null) {
              entries.remove(draft);
            }
            _applyTaskPhase(block['input']);
            if (id is String) {
              _taskPhaseToolIds.add(id);
            }
            break;
          }
          if (draft != null) {
            draft.detail = compactJson(block['input']);
            // CMD-051：流式阶段那张草稿卡也要立刻变成专职卡片（否则要等整包到达）。
            if (name == 'Agent') {
              draft.subagent = _seedSubagent(
                block['input'],
                toolUseId: id is String ? id : null,
                previous: draft.subagent,
              );
            }
            break;
          }
          final entry = ChatEntry(
            kind: ChatEntryKind.toolUse,
            toolName: name,
            toolUseId: id is String ? id : null,
            detail: compactJson(block['input']),
          );
          if (name == 'Agent') {
            entry.subagent = _seedSubagent(
              block['input'],
              toolUseId: id is String ? id : null,
            );
          }
          _addEntry(entry);
      }
    }
    if (texts.isNotEmpty) {
      final joined = texts.join('\n');
      final open = _openAssistant;
      if (open != null) {
        open.text = joined; // 整包覆盖增量，避免重复
      } else {
        _addEntry(ChatEntry(kind: ChatEntryKind.assistant, text: joined));
      }
      messages.add(ChatMessage('assistant', joined));
      _assistantSinceUser = 1;
    }
    if (thinkings.isNotEmpty) {
      final joined = thinkings.join('\n');
      final open = _openThinking;
      if (open != null) {
        open.text = joined;
      } else {
        _addEntry(ChatEntry(kind: ChatEntryKind.thinking, text: joined));
      }
    }
    _openAssistant = null;
    _openThinking = null;
  }

  void _applyUserMessage(dynamic message) {
    if (message is! Map) {
      return;
    }
    final content = message['content'];
    if (content is! List) {
      return;
    }
    for (final block in content) {
      if (block is! Map || block['type'] != 'tool_result') {
        continue;
      }
      final id = block['tool_use_id'] is String
          ? block['tool_use_id'] as String
          : null;
      if (id != null &&
          (_todoToolIds.contains(id) || _taskPhaseToolIds.contains(id))) {
        continue; // 待办清单 / 任务阶段的结果不进对话流（与 v1 同口径）。
      }
      final text = _contentText(block['content']);
      final isError = block['is_error'] == true;
      // CMD-051：`Agent` 的结果同时落进那张专职卡片（报告正文 + 收口）。
      if (id != null) {
        _attachSubagentReport(id, text, isError);
      }
      final entry = _resultEntry(id);
      if (text.isNotEmpty) {
        if (entry.text.isNotEmpty) {
          _append(entry, '\n');
        }
        _append(entry, isError ? '⚠ $text' : text);
      }
    }
  }

  void _applyToolOutput(Map<String, dynamic> event) {
    final chunk = event['chunk'];
    if (chunk is! String || chunk.isEmpty) {
      return;
    }
    final id = event['tool_use_id'] is String
        ? event['tool_use_id'] as String
        : null;
    if (id != null &&
        (_todoToolIds.contains(id) || _taskPhaseToolIds.contains(id))) {
      return;
    }
    _append(_resultEntry(id), chunk);
  }

  ChatEntry _resultEntry(String? toolUseId) {
    final existing = toolUseId == null ? null : _toolResults[toolUseId];
    if (existing != null) {
      return existing;
    }
    final entry = ChatEntry(
      kind: ChatEntryKind.toolResult,
      toolUseId: toolUseId,
    );
    _addEntry(entry);
    if (toolUseId != null) {
      _toolResults[toolUseId] = entry;
    }
    return entry;
  }

  void _applyControlRequest(Map<String, dynamic> event) {
    final request = event['request'];
    if (request is! Map) {
      return;
    }
    final subtype = request['subtype'] is String
        ? request['subtype'] as String
        : '';
    final requestId = event['request_id'] is String
        ? event['request_id'] as String
        : null;
    // 四类审批共用一条通道，载荷形状不同（见 core-agent 的 open_* 函数）。
    //
    // 不再无条件 `busy = true`（用户 2026-12-05 口径）：回合收口后后台复盘 fork
    // 迟到的 `Remember` 审批也会走这里，把刚结束的回合重新算成「正在跑」——
    // 于是大总结已经渲染完、暂停键却停不下来（实测 05:10:17 result → 05:10:31
    // 迟到审批 → 05:11:48 按暂停无效）。真正的审批都发生在回合进行中，那时
    // `busy` 早已是 true，这里不置位不会有任何损失。
    switch (subtype) {
      case 'can_use_tool':
        _addEntry(
          ChatEntry(
            kind: ChatEntryKind.approval,
            subtype: subtype,
            toolName: request['tool_name'] is String
                ? request['tool_name'] as String
                : '工具调用',
            toolUseId: request['tool_use_id'] is String
                ? request['tool_use_id'] as String
                : null,
            requestId: requestId,
            detail: compactJson(request['input']),
            input: request['input'] is Map
                ? Map<String, dynamic>.from(request['input'] as Map)
                : null,
            analysis: request['analysis'] is Map
                ? Map<String, dynamic>.from(request['analysis'] as Map)
                : null,
            // CMD-042：审批前本地预筛的危险度（没有就是没开预筛 / 没判出来）。
            riskHint: request['risk_hint'] is String
                ? request['risk_hint'] as String
                : null,
          ),
        );
      case 'elicitation':
        _addEntry(
          ChatEntry(
            kind: ChatEntryKind.approval,
            subtype: subtype,
            toolName: 'elicitation',
            requestId: requestId,
            elicitMessage: request['message'] is String
                ? request['message'] as String
                : '',
            elicitFields: _parseElicitFields(request['requestedSchema']),
          ),
        );
      case 'mcp_trust':
        _addEntry(
          ChatEntry(
            kind: ChatEntryKind.approval,
            subtype: subtype,
            toolName: 'mcp_trust',
            requestId: requestId,
            trustProject: request['project'] is String
                ? request['project'] as String
                : '',
            trustServers: _parseTrustServers(request['servers']),
          ),
        );
      case 'mcp_sampling':
        _addEntry(
          ChatEntry(
            kind: ChatEntryKind.approval,
            subtype: subtype,
            toolName: 'mcp_sampling',
            requestId: requestId,
            samplingServer: request['server'] is String
                ? request['server'] as String
                : 'MCP',
            samplingMessages: _asInt(request['messageCount']),
            samplingMaxTokens: _asInt(request['maxTokens']),
            samplingViaHttp: request['viaHttp'] == true,
          ),
        );
      default:
        // 未知子类型：如实提示，不假装支持（也不推状态机）。
        addNotice('agent 请求确认：$subtype（该类型审批尚未接入）');
    }
  }

  /// `requestedSchema` → 表单字段（JSON Schema 子集，与 v1 `showElicitationCard` 同口径）。
  List<ElicitField> _parseElicitFields(dynamic schema) {
    if (schema is! Map) {
      return const [];
    }
    final properties = schema['properties'];
    if (properties is! Map) {
      return const [];
    }
    final required = schema['required'] is List
        ? (schema['required'] as List).map((item) => '$item').toList()
        : const <String>[];
    final fields = <ElicitField>[];
    for (final entry in properties.entries) {
      final def = entry.value;
      if (def is! Map) {
        continue;
      }
      final key = '${entry.key}';
      final type = def['type'] is String ? def['type'] as String : 'string';
      final options = def['enum'] is List
          ? (def['enum'] as List).map((item) => '$item').toList()
          : const <String>[];
      final rawDefault = def['default'];
      fields.add(
        ElicitField(
          key: key,
          label: def['title'] is String ? def['title'] as String : key,
          type: type,
          options: options,
          description: def['description'] is String
              ? def['description'] as String
              : null,
          defaultValue: rawDefault is String
              ? rawDefault
              : (rawDefault is num || rawDefault is bool)
              ? '$rawDefault'
              : null,
          required: required.contains(key),
        ),
      );
    }
    return fields;
  }

  List<McpTrustServer> _parseTrustServers(dynamic servers) {
    if (servers is! List) {
      return const [];
    }
    return [
      for (final item in servers)
        if (item is Map)
          McpTrustServer(
            name: item['name'] is String ? item['name'] as String : '',
            transport: item['transport'] is String
                ? item['transport'] as String
                : '',
            target: item['target'] is String ? item['target'] as String : '',
          ),
    ];
  }

  void _cancelApproval(dynamic requestId) {
    if (requestId is! String) {
      return;
    }
    for (final entry in entries) {
      if (entry.kind == ChatEntryKind.approval &&
          entry.requestId == requestId &&
          !entry.handled) {
        entry.handled = true;
        entry.detail = '${entry.detail ?? ''}\n（已取消 / 超时）'.trim();
      }
    }
  }

  /// 把还没答过的审批卡全部作废（agent 重启 / 回合结束）。
  ///
  /// 这些卡的 `request_id` 已经不可能再被接收方认领：留着按钮只会让用户
  /// 「点了没反应」，比直接消失更糟。返回被作废的张数。
  int invalidateApprovals(String note) {
    var count = 0;
    for (final entry in entries) {
      if (entry.kind == ChatEntryKind.approval && !entry.handled) {
        entry.handled = true;
        entry.detail = '${entry.detail ?? ''}\n（$note）'.trim();
        count++;
      }
    }
    return count;
  }

  void _applyResult(Map<String, dynamic> event) {
    busy = false;
    // 回合耗时（信息条显示用）：收口时结算一次，`clear` / 恢复历史各自维护这份表。
    final started = _turnStartedAt;
    var durationMs = 0;
    if (started != null) {
      durationMs = DateTime.now()
          .difference(started)
          .inMilliseconds
          .clamp(0, 86400000)
          .toInt();
      turnDurationsMs.add(durationMs);
      _turnStartedAt = null;
    }
    // 先用「本轮权威值」结账，再收口条目：即使收尾异常（没有整包文本），金额也要记上。
    final turnUsage = _settleUsage(event['usage']);
    // 回合收口：正常时 `_applyAssistant` 已经清过；异常收尾（没有整包）也要清，
    // 否则下一轮的增量会并进上一轮那条半截条目。
    _openAssistant = null;
    _openThinking = null;
    // 准备中的工具卡（§待办 3-28.17）：没有整包时这些表不会自然清空，
    // 留着会让下一轮的 delta 写进上一轮的卡。
    _draftToolCards.clear();
    _toolJsonBuffers.clear();
    _draftByIndex.clear();
    // 回合已经结束 ⇒ 不可能还有能被认领的审批请求。
    invalidateApprovals('本轮已结束');
    final isError =
        event['is_error'] == true ||
        event['subtype'] == 'error_during_execution';
    final text = event['result'];
    if (isError) {
      addError(
        text is String && text.trim().isNotEmpty ? text.trim() : '本轮执行失败',
      );
      return;
    }
    // §待办 3-28.1 的「暂停」：agent 在轮首安全点停下并发 `subtype=paused`。
    // 必须让用户看见「停在哪、怎么继续」，否则和正常收尾一模一样（也会误当成成功）。
    if (event['subtype'] == 'paused') {
      addNotice('已暂停本回合（轮首安全点）。已完成的工具不会重跑，直接发下一条消息即可继续。');
    }
    // 非流式（或模型只给了最终文本）时补一条助手消息。
    if (_assistantSinceUser == 0 && text is String && text.trim().isNotEmpty) {
      final finalText = text.trim();
      final entry = ChatEntry(kind: ChatEntryKind.assistant, text: finalText);
      _addEntry(entry);
      messages.add(ChatMessage('assistant', finalText));
      _assistantSinceUser = 1;
      _attachTurnMetrics(entry, turnUsage, durationMs);
      return;
    }
    // CMD-080：把本轮输出 tokens / 耗时挂到最后一条最终回答上（动作条读它）。
    // 中间的小输出不算「最终回答」—— 只认本回合最后一条 assistant。
    if (turnUsage.output > 0 || durationMs > 0) {
      for (final entry in entries.reversed) {
        if (entry.kind == ChatEntryKind.assistant &&
            entry.seq >= _turnStartSeq) {
          _attachTurnMetrics(entry, turnUsage, durationMs);
          break;
        }
      }
    }
  }

  /// 把一轮的用量 / 耗时写到最终回答条目上（CMD-080）。
  void _attachTurnMetrics(
    ChatEntry entry,
    ({int input, int cacheRead, int cacheCreate, int output, int requests})
    usage,
    int durationMs,
  ) {
    entry.outputTokens = usage.output;
    entry.durationMs = durationMs;
    entry.inputTokens = usage.input;
    entry.cacheReadTokens = usage.cacheRead;
    entry.cacheCreateTokens = usage.cacheCreate;
  }

  /// 一轮结束结账（v1 `addUsageToTotals`）：优先用 `result.usage`（权威值，含子代理 /
  /// 复盘），拿不到才退回本轮 `usage_delta` 的累计值 —— 回合被取消 / 被强杀时平台照计费，
  /// 账不能一条都不落。
  ({int input, int cacheRead, int cacheCreate, int output, int requests})
  _settleUsage(Object? usage) {
    var input = _turnInput;
    var read = _turnRead;
    var create = _turnCreate;
    var output = _turnOutput;
    var requests = _turnRequests;
    if (usage is Map) {
      input = _asInt(usage['input_tokens']);
      read = _asInt(usage['cache_read_input_tokens']);
      create = _asInt(usage['cache_creation_input_tokens']);
      output = _asInt(usage['output_tokens']);
      final perRequest = usage['requests'];
      if (perRequest is List) {
        requests = perRequest.length;
      }
      // 子代理归因：**其中**的一部分（已含在上面四个数里），只累计展示值。
      final subagent = usage['subagent'];
      if (subagent is Map) {
        subagentTokens +=
            _asInt(subagent['input_tokens']) +
            _asInt(subagent['output_tokens']) +
            _asInt(subagent['cache_read_input_tokens']) +
            _asInt(subagent['cache_creation_input_tokens']);
        subagentRequests += _asInt(subagent['requests']);
      }
    }
    hitTokens += read;
    missTokens += input + create;
    cacheCreateTokens += create;
    totalOutputTokens += output;
    requestCount += requests;
    usageRevision++;
    _turnInput = 0;
    _turnRead = 0;
    _turnCreate = 0;
    _turnOutput = 0;
    _turnRequests = 0;
    return (
      input: input,
      cacheRead: read,
      cacheCreate: create,
      output: output,
      requests: requests,
    );
  }

  /// 流式增量直接追加，**不做 4000 字截断**。
  ///
  /// `_maxEntryChars` 只用于落盘（`_clipStep`）与工具输出：思考 / 正文在流式过程中
  /// 若从头部裁掉，会表现成「4000 字后前面的字被吞掉、思考结束才恢复」（用户
  /// 2026-11-21 报障）。内存里保留全文，界面才能边想边看到完整过程。
  static void _append(ChatEntry entry, String chunk) {
    entry.text += chunk;
  }

  static String _contentText(dynamic content) {
    if (content is String) {
      return content;
    }
    if (content is List) {
      final parts = <String>[];
      for (final block in content) {
        if (block is Map &&
            block['type'] == 'text' &&
            block['text'] is String) {
          parts.add(block['text'] as String);
        }
      }
      return parts.join('\n');
    }
    return '';
  }

  static int _asInt(dynamic value) => value is num ? value.toInt() : 0;
}

/// 工具入参 / 审批详情的单行展示：紧凑 JSON，超长截断。
String compactJson(dynamic value) {
  if (value == null) {
    return '';
  }
  String text;
  try {
    text = value is String ? value : jsonEncode(value);
  } catch (_) {
    text = value.toString();
  }
  final single = text.replaceAll(RegExp(r'\s+'), ' ').trim();
  if (single.length <= 400) {
    return single;
  }
  return '${single.substring(0, 400)}…';
}

/// 「工具卡准备中」时给用户看的一行（§待办 3-28.17）。
///
/// `input_json_delta` 流过来的是**还没闭合的 JSON**，直接 `jsonDecode` 会失败。
/// 这里按优先级做两件事，**解析不出就不猜**：
///   ① 已经闭合 ⇒ 走 `compactJson`，与收完参数后的显示逐字一致；
///   ② 只在半截里找**第一个已闭合的字符串值**（先认命令 / 路径 / 描述这类字段名），
///      用 `jsonDecode` 反转义后截到 120 字 —— 比「准备参数…」有信息量，且绝不编造。
/// 两者都不成立时返回「准备参数…（已收到 N 字）」。
String partialToolDetail(String buffer) {
  final raw = buffer.trim();
  if (raw.isEmpty) {
    return '准备参数…';
  }
  try {
    return compactJson(jsonDecode(raw));
  } catch (_) {
    // 还没闭合，继续往下走。
  }
  const preferred = [
    'command',
    'file_path',
    'path',
    'notebook_path',
    'pattern',
    'query',
    'url',
    'description',
    'prompt',
  ];
  for (final field in preferred) {
    final value = _closedStringValue(raw, field);
    if (value == null) {
      continue;
    }
    final single = value.replaceAll(RegExp(r'\s+'), ' ').trim();
    if (single.isEmpty) {
      continue;
    }
    return single.length <= 120 ? single : '${single.substring(0, 120)}…';
  }
  return '准备参数…（已收到 ${raw.length} 字）';
}

/// 从**半截 JSON** 里取 `"<field>": "<已闭合的字符串>"`；没有就返回 null。
///
/// 只认完整的转义序列：遇到反斜杠时连同下一个字符一起跳过，找第一个未转义的 `"`。
/// 反转义交给 `jsonDecode`（不手写 unescape），解析失败按「没找到」处理。
String? _closedStringValue(String raw, String field) {
  final needle = '"$field"';
  var from = 0;
  while (true) {
    final start = raw.indexOf(needle, from);
    if (start < 0) {
      return null;
    }
    var cursor = start + needle.length;
    // 跳过空白与冒号。
    while (cursor < raw.length &&
        (raw[cursor] == ' ' ||
            raw[cursor] == '\n' ||
            raw[cursor] == '\r' ||
            raw[cursor] == '\t')) {
      cursor++;
    }
    if (cursor >= raw.length || raw[cursor] != ':') {
      from = start + needle.length;
      continue;
    }
    cursor++;
    while (cursor < raw.length &&
        (raw[cursor] == ' ' ||
            raw[cursor] == '\n' ||
            raw[cursor] == '\r' ||
            raw[cursor] == '\t')) {
      cursor++;
    }
    if (cursor >= raw.length || raw[cursor] != '"') {
      from = start + needle.length;
      continue;
    }
    final valueStart = ++cursor;
    var escaped = false;
    while (cursor < raw.length) {
      final ch = raw[cursor];
      if (escaped) {
        escaped = false;
      } else if (ch == r'\') {
        escaped = true;
      } else if (ch == '"') {
        final literal = raw.substring(valueStart, cursor);
        try {
          final decoded = jsonDecode('"$literal"');
          return decoded is String ? decoded : null;
        } catch (_) {
          return null;
        }
      }
      cursor++;
    }
    // 字符串还没闭合（正在流式接收）⇒ 没有可显示的值。
    return null;
  }
}

/// 写类工具 → 入参里的路径字段（与 v1 `WRITE_TOOLS` 同口径）。
///
/// **只有这三类能精确知道改了哪个文件**：`Cmd` / `PowerShell` 一律不推断 ——
/// `cargo fmt` / 脚本 / `git` 都可能改文件，从命令文本猜出来的「已修改」就是撒谎。
const Map<String, String> writeToolPathField = {
  'Write': 'file_path',
  'Edit': 'file_path',
  'NotebookEdit': 'notebook_path',
};

/// `ApplyPatch` 补丁头里的文件路径（`Add` / `Update` / `Delete` / `Move to`）。
///
/// 只有补丁正文里明确写出的路径才算数；不给的路径不猜（猜错比不显示更糟）。
List<String> applyPatchPaths(String? detail) {
  if (detail == null || detail.trim().isEmpty) {
    return const [];
  }
  String? patch;
  try {
    final value = jsonDecode(detail);
    if (value is Map && value['patch'] is String) {
      patch = value['patch'] as String;
    }
  } catch (_) {
    return const [];
  }
  if (patch == null) {
    return const [];
  }
  final out = <String>[];
  for (final raw in patch.split('\n')) {
    final line = raw.trimRight();
    final file = RegExp(r'^\*\*\* (?:Add|Update|Delete) File: (.+)$')
        .firstMatch(line);
    final move = RegExp(r'^\*\*\* Move to: (.+)$').firstMatch(line);
    final path = (file ?? move)?.group(1)?.trim();
    if (path != null && path.isNotEmpty && !out.contains(path)) {
      out.add(path);
    }
  }
  return out;
}

/// 一个写类工具改到的文件路径（`Write` / `Edit` / `NotebookEdit` / `ApplyPatch`）。
///
/// 这是路径提取的**唯一入口**：调用侧一律用它，避免四处各写一份（口径漂移会让
/// 「哪个文件被改了」在不同界面上不一致）。命令类工具不推断（见
/// `writeToolPathField` 的说明）。
List<String> writeToolPaths(ChatEntry tool) {
  if (tool.toolName == 'ApplyPatch') {
    return applyPatchPaths(tool.detail);
  }
  final field = writeToolPathField[tool.toolName];
  if (field == null) {
    return const [];
  }
  final path = toolArgPath(tool.detail, field);
  return path == null ? const [] : [path];
}

/// 成功落盘的写类工具涉及的路径；失败 / 尚未执行（无结果）返回空。
///
/// 「是否真的写成功」只认 `tool_result`：`tool_use` 在工具执行前就到，
/// 拿它当依据会把没批准的写入也标成已修改。
List<String> successfulWritePaths(ChatEntry tool, ChatEntry? result) {
  if (result == null || result.text.startsWith('⚠')) {
    return const [];
  }
  return writeToolPaths(tool);
}

/// 从工具入参 JSON 里取那个路径字段（分片 / 非法 JSON 时返回 null）。
String? toolArgPath(String? detail, String field) {
  if (detail == null || detail.isEmpty) {
    return null;
  }
  try {
    final value = jsonDecode(detail);
    if (value is Map) {
      final raw = value[field];
      if (raw is String && raw.trim().isNotEmpty) {
        return raw.trim();
      }
    }
  } catch (_) {
    // 分片 / 非法 JSON：这一拍先跳过。
  }
  return null;
}

/// 从落盘的过程快照重建一个条目（缺字段 / 未知 kind 一律跳过，不猜）。
ChatEntry? stepEntryOf(dynamic item) {
  if (item is! Map) {
    return null;
  }
  final kind = item['kind'];
  final kindName = kind is String ? kind : '';
  final text = item['text'] is String ? item['text'] as String : '';
  final detail = item['detail'] is String ? item['detail'] as String : null;
  final name = item['name'] is String ? item['name'] as String : null;
  final id = item['id'] is String ? item['id'] as String : null;
  for (final value in ChatEntryKind.values) {
    if (value.name != kindName) {
      continue;
    }
    switch (value) {
      case ChatEntryKind.assistant:
        // CMD-080：动作条指标随快照读回（老记录没有这几个键 ⇒ 全 0，动作条只显示图标）。
        int metric(String key) {
          final value = item[key];
          return value is num ? value.toInt() : 0;
        }

        return ChatEntry(
          kind: value,
          text: text,
          outputTokens: metric('outputTokens'),
          durationMs: metric('durationMs'),
          inputTokens: metric('inputTokens'),
          cacheReadTokens: metric('cacheReadTokens'),
          cacheCreateTokens: metric('cacheCreateTokens'),
        );
      case ChatEntryKind.user:
        // 微工单派发的气泡：清单 + 原始输入一起读回（缺键 = 老记录 / 普通提问）。
        return ChatEntry(
          kind: value,
          text: text,
          microOrder: item['microOrder'] is List
              ? List<String>.unmodifiable(
                  (item['microOrder'] as List)
                      .whereType<String>()
                      .map((String s) => s.trim())
                      .where((String s) => s.isNotEmpty),
                )
              : const <String>[],
          microOriginal: item['microOriginal'] is String
              ? item['microOriginal'] as String
              : '',
        );
      case ChatEntryKind.thinking:
      case ChatEntryKind.notice:
      case ChatEntryKind.error:
      case ChatEntryKind.taskPhaseStart:
      case ChatEntryKind.taskPhaseDone:
        return ChatEntry(kind: value, text: text);
      case ChatEntryKind.toolUse:
        return ChatEntry(
          kind: value,
          toolName: name,
          toolUseId: id,
          detail: detail,
          // CMD-051：专职卡片整块读回（缺失 = 老记录，卡片回落成普通工具卡）。
          // CMD-051R：`running` **一律复位成 false** —— 快照可能是任务跑到一半时落的，
          // 还原后没有任何事件会再来收口它，`running: true` 就会在界面上永远转下去。
          subagent: item['subagent'] == null
              ? null
              : SubagentRun.fromJson(item['subagent']).copyWith(running: false),
        );
      case ChatEntryKind.toolResult:
        return ChatEntry(kind: value, toolUseId: id, text: text);
      case ChatEntryKind.compaction:
        // 压缩卡片（CMD-045）：正文 / 五段 / 结论全在同一个 chip 里
        // （`stepsJson` 用 `CompactionRecord.toJson()` 平铺写入，所以这里原样读回）。
        final record = CompactionRecord.fromJson(item);
        if (record.isEmpty) {
          return null;
        }
        return ChatEntry(
          kind: value,
          text: text.isEmpty ? record.headline : text,
          compaction: record,
        );
      default:
        return null;
    }
  }
  return null;
}

/// 历史会话恢复时的「更改文件」列表：从过程快照里的写类工具还原（v1 `SessionStep.path` 同口径）。
///
/// **只还原列表**，不承诺可还原内容 —— 有没有快照由运行时现查（面板查不到就标「已无快照」）。
List<String> changedFilesFromSteps(
  List<dynamic> steps, {
  String Function(String path)? resolve,
}) {
  final tools = <ChatEntry>[];
  for (final step in steps) {
    final entry = stepEntryOf(step);
    if (entry != null && entry.kind == ChatEntryKind.toolUse) {
      tools.add(entry);
    }
  }
  return changedFilesOf(tools, resolve: resolve);
}

/// 一组成员里**文件类工具**改过的文件（完整路径，按出现顺序去重）。
///
/// 用户要的是「这一轮到底动了哪些文件」，所以只认精确路径，猜错比不显示更糟。
/// [resolve] 用来把工具参数里的相对路径换成绝对路径（历史会话恢复时按当时的 cwd 口径）。
List<String> changedFilesOf(
  Iterable<ChatEntry> tools, {
  String Function(String path)? resolve,
}) {
  final seen = <String>{};
  final files = <String>[];
  for (final tool in tools) {
    final field = writeToolPathField[tool.toolName];
    if (field == null) {
      continue;
    }
    final path = toolArgPath(tool.detail, field);
    if (path == null) {
      continue;
    }
    final full = resolve == null ? path : resolve(path);
    if (seen.add(full.toLowerCase())) {
      files.add(full);
    }
  }
  return files;
}

/// 过程块组头末尾的文件文案：一个文件写**文件名**，多个写「已修改 N 个文件」。
///
/// 没有文件类工具时返回空串（组头只显示命令数）。完整路径不进组头 —— 太长，
/// 由 UI 放进 tooltip。
String changedFilesLabel(List<String> files) {
  if (files.isEmpty) {
    return '';
  }
  if (files.length == 1) {
    return '已修改 ${fileBaseName(files.first)}';
  }
  return '已修改 ${files.length} 个文件';
}

/// 路径的最后一段（`\` 与 `/` 都认）。
String fileBaseName(String path) {
  final parts = path.split(RegExp(r'[\\/]'));
  return parts.isEmpty ? path : parts.last;
}

/// 回合信息条的六类工具（v1 `turnMetaText` 同顺序：创建 / 编辑 / 读取 / 搜索 / 网页 / 命令）。
const List<String> toolCategoryOrder = [
  'create',
  'edit',
  'read',
  'search',
  'web',
  'command',
];

/// 工具名 → 信息条类别；未列入的工具（TodoWrite / MCP 自定义工具等）不计入。
///
/// 只按**工具语义**归类，不看参数内容 —— 归类错了会让「创建 / 编辑几个文件」撒谎。
String? toolCategoryOf(String? toolName) {
  switch (toolName) {
    case 'Write':
      return 'create';
    case 'Edit':
    case 'NotebookEdit':
    case 'ApplyPatch':
      return 'edit';
    case 'Read':
      return 'read';
    case 'Grep':
    case 'Glob':
      return 'search';
    case 'WebSearch':
    case 'WebFetch':
      return 'web';
    case 'Cmd':
    case 'PowerShell':
      return 'command';
  }
  return null;
}

/// 计划里的一步（§待办 3-28.3：批准前可逐条开关）。
class PlanStep {
  PlanStep({required this.title, this.enabled = true});

  /// 步骤正文（原计划里去掉项目符号 / 编号之后的那一句）。
  final String title;

  /// 是否保留（关掉的步骤不会交给 agent，也不会出现在留档的计划正文里）。
  bool enabled;

  @override
  String toString() => 'PlanStep($title, enabled: $enabled)';
}

/// 项目符号 / 编号行：`- xxx`、`* xxx`、`1. xxx`、`2) xxx`。
final RegExp _planStepPattern = RegExp(r'^\s*(?:[-*+]|\d{1,2}[.)])\s+(.+)$');

/// 把 `ExitPlanMode` 的计划文本拆成可编辑的步骤。
///
/// 优先认项目符号 / 编号行（计划的常见写法，标题与说明段落不算步骤）；
/// 一条都认不出来时退化成「每个非空、非标题行是一步」—— 卡片上永远有东西可编辑，
/// 不会出现「计划有正文但一个开关都没有」。
List<PlanStep> planStepsOf(String plan) {
  final numbered = <PlanStep>[];
  for (final line in plan.split(RegExp(r'\r?\n'))) {
    final match = _planStepPattern.firstMatch(line);
    if (match == null) {
      continue;
    }
    final title = match.group(1)!.trim();
    if (title.isNotEmpty) {
      numbered.add(PlanStep(title: title));
    }
  }
  if (numbered.isNotEmpty) {
    return numbered;
  }
  return [
    for (final line in plan.split(RegExp(r'\r?\n')))
      if (line.trim().isNotEmpty && !line.trim().startsWith('#'))
        PlanStep(title: line.trim()),
  ];
}

/// 编辑后的计划正文：只保留开着的步骤，按 1..N 重新编号，末尾附一行备注。
String editedPlanText(List<PlanStep> steps, {String note = ''}) {
  final kept = steps.where((step) => step.enabled).toList();
  final buffer = StringBuffer();
  for (var i = 0; i < kept.length; i++) {
    buffer.writeln('${i + 1}. ${kept[i].title}');
  }
  if (note.trim().isNotEmpty) {
    if (buffer.isNotEmpty) {
      buffer.writeln();
    }
    buffer.writeln('补充说明：${note.trim()}');
  }
  return buffer.toString().trimRight();
}

/// 把一轮里的工具调用按六类归组（保持出现顺序；不认识的一律丢掉）。
Map<String, List<ChatEntry>> groupToolsByCategory(Iterable<ChatEntry> tools) {
  final groups = <String, List<ChatEntry>>{};
  for (final tool in tools) {
    final category = toolCategoryOf(tool.toolName);
    if (category == null) {
      continue;
    }
    (groups[category] ??= <ChatEntry>[]).add(tool);
  }
  return groups;
}
