// 平台薄层：M2 对话主链路 —— agent 进程与 stream-json 通道。
//
// 边界（docs/flutter-migration.md §一 / M2）：
//   · 进程、参数与凭据注入都在 Rust（`rust/src/agent.rs`），协议与 v1 完全一致；
//   · 本文件只做四件事：启动 / 停止、写一行 JSON、轮询事件、拼协议报文；
//   · 事件语义（文本增量 / 工具卡 / 审批卡）由 `search/chat_model.dart` 解释。
//
// 轮询：每 40ms 调一次 `lunac_agent_poll`（Rust 侧只是一次队列读取，队列空时无 IO）；
// 没有监听者时定时器停掉，后台不空转。
import 'dart:async';
import 'dart:convert';
import 'dart:ffi';

import 'package:ffi/ffi.dart';
import 'package:flutter/services.dart' show LogicalKeyboardKey;

import 'host_log.dart';
import 'native_bridge.dart';
import 'paths.dart';

typedef _StartC = Pointer<Utf8> Function();
typedef _StartDart = Pointer<Utf8> Function();
typedef _StopC = Void Function();
typedef _StopDart = void Function();
typedef _RunningC = Int32 Function();
typedef _RunningDart = int Function();
typedef _SendC = Int32 Function(Pointer<Utf8>);
typedef _SendDart = int Function(Pointer<Utf8>);
typedef _PollC = Pointer<Utf8> Function();
typedef _PollDart = Pointer<Utf8> Function();
typedef _AiConfigC = Pointer<Utf8> Function();
typedef _AiConfigDart = Pointer<Utf8> Function();
typedef _SetAiConfigC = Int32 Function(Pointer<Utf8>);
typedef _SetAiConfigDart = int Function(Pointer<Utf8>);
typedef _FreeC = Void Function(Pointer<Utf8>);
typedef _FreeDart = void Function(Pointer<Utf8>);
typedef _SlotStartC = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _SlotStartDart = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _SlotOneArgC = Void Function(Pointer<Utf8>);
typedef _SlotOneArgDart = void Function(Pointer<Utf8>);
typedef _SlotRunningC = Int32 Function(Pointer<Utf8>);
typedef _SlotRunningDart = int Function(Pointer<Utf8>);
typedef _SlotSendC = Int32 Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _SlotSendDart = int Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _SlotPollC = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _SlotPollDart = Pointer<Utf8> Function(Pointer<Utf8>);

/// 轮询间隔：40ms ≈ 25fps 的流式观感，队列空时开销可忽略。
const Duration _pollInterval = Duration(milliseconds: 40);

final StreamController<Map<String, dynamic>> _events =
    StreamController<Map<String, dynamic>>.broadcast(
  onListen: _startPolling,
  onCancel: _stopPolling,
);

Timer? _pollTimer;
DynamicLibrary? _library;
PollFn? _poll;
FreeFn? _free;

typedef PollFn = Pointer<Utf8> Function();
typedef FreeFn = void Function(Pointer<Utf8>);

/// 当前绑定的会话槽位名（`main` = 主会话；`chat<N>` = 并行会话）。
///
/// 面板切到哪条会话，这个值就换成那条会话的槽位 —— 于是所有老调用点（
/// `startAgent` / `sendAgentLine` / `agentEvents` …）自动跟着换进程，不用逐处改。
String _activeChatSlot = 'main';

/// 当前会话槽位名（诊断用）。
String get activeChatSlot => _activeChatSlot;

/// 并行会话通道表（`chat<N>` → 通道）。`main` 不在表里，走老路径。
final Map<String, AgentChannel> _chatChannels = <String, AgentChannel>{};

/// 取（必要时创建）某个槽位的通道。
AgentChannel chatChannelFor(String slot) =>
    _chatChannels.putIfAbsent(slot, () => AgentChannel(slot));

/// 把全局通道切到某个槽位。
///
/// 为什么是「切」而不是「加」：面板只有一个可见对话，同一时刻只会消费一条会话的
/// 事件流；切走的那条会话**进程仍在跑**，事件由它自己的 [AgentChannel] 收进缓冲，
/// 切回来再灌进流里 —— 既不丢输出，也不会串到当前会话（上下文不污染）。
void bindChatSlot(String slot) {
  final next = slot.trim().isEmpty ? 'main' : slot.trim();
  if (next == _activeChatSlot) {
    final current = _chatChannels[next];
    if (current == null || current.active) {
      return;
    }
  }
  _chatChannels[_activeChatSlot]?.deactivate();
  _activeChatSlot = next;
  if (next != 'main') {
    chatChannelFor(next).activate();
  }
}

/// 释放某个并行槽位（会话删除 / 会话结束且不再需要隔离时）。
void releaseChatSlot(String slot) {
  final channel = _chatChannels.remove(slot);
  if (channel == null) {
    return;
  }
  channel.stop();
  channel.dispose();
  if (_activeChatSlot == slot) {
    _activeChatSlot = 'main';
  }
}

/// 一条 stream-json 事件（stdout 的一行 JSON）。
Stream<Map<String, dynamic>> get agentEvents =>
    _activeChatSlot == 'main'
        ? _events.stream
        : chatChannelFor(_activeChatSlot).events;

/// 启动常驻 agent（幂等）。返回 null = 已启动；否则是可读的失败原因。
String? startAgent() {
  if (_activeChatSlot != 'main') {
    return chatChannelFor(_activeChatSlot).start();
  }
  final opened = openLunacNative();
  final library = opened.library;
  if (library == null) {
    return opened.reason ?? 'rust bridge not loaded';
  }
  Pointer<Utf8>? raw;
  try {
    raw = library.lookupFunction<_StartC, _StartDart>('lunac_agent_start')();
    if (raw == nullptr) {
      return 'agent 启动失败（空返回）';
    }
    final reason = raw.toDartString();
    return reason.isEmpty ? null : reason;
  } catch (e) {
    // `forbidden.md` §59：异常原文只进日志，返回值给人话。
    hostLogError('[agent] lunac_agent_start threw: $e');
    return 'agent 启动失败（本机桥接调用出错，详见日志）';
  } finally {
    final pointer = raw;
    if (pointer != null && pointer != nullptr) {
      _freeQuietly(library, pointer);
    }
  }
}

/// 停掉 agent（退出应用时调用；只关对话面板不调，保持常驻与 v1 一致）。
void stopAgent() {
  if (_activeChatSlot != 'main') {
    chatChannelFor(_activeChatSlot).stop();
    return;
  }
  final library = openLunacNative().library;
  if (library == null) {
    return;
  }
  try {
    library.lookupFunction<_StopC, _StopDart>('lunac_agent_stop')();
  } catch (_) {
    // 旧版库没有该符号：忽略。
  }
}

/// agent 是否在运行。
bool get agentRunning {
  if (_activeChatSlot != 'main') {
    return chatChannelFor(_activeChatSlot).running;
  }
  final library = openLunacNative().library;
  if (library == null) {
    return false;
  }
  try {
    return library.lookupFunction<_RunningC, _RunningDart>(
          'lunac_agent_running',
        )() ==
        1;
  } catch (_) {
    return false;
  }
}

/// 往 agent 的 stdin 写一行 JSON（Rust 补换行）。
bool sendAgentLine(String line) {
  if (_activeChatSlot != 'main') {
    return chatChannelFor(_activeChatSlot).sendLine(line);
  }
  final library = openLunacNative().library;
  if (library == null) {
    return false;
  }
  Pointer<Utf8>? pointer;
  try {
    final send = library.lookupFunction<_SendC, _SendDart>('lunac_agent_send');
    pointer = line.toNativeUtf8();
    return send(pointer) == 0;
  } catch (_) {
    return false;
  } finally {
    if (pointer != null) {
      malloc.free(pointer);
    }
  }
}

/// 发送一条用户消息（协议与 v1 `startAIChat` 一致）。
///
/// 非图片附件拼进提示词（`[Attached files]` + `[User query]`）；图片附件在 [vision]
/// 为真时**额外**追加 `image` 块（只带路径，agent 自己读字节并转 base64）——
/// 与 v1 一致，图片路径同时保留在提示词文本里。
Map<String, Object?> userMessagePayload(
  String text, {
  List<String> attachments = const [],
  bool vision = true,
  bool steerInsert = false,
}) {
  final body = attachments.isEmpty
      ? text
      : '[Attached files]\n'
          '${attachments.map((path) => '- $path').join('\n')}\n\n'
          '[User query]\n$text';
  final images = vision ? attachments.where(isImagePath) : const <String>[];
  return {
    'type': 'user',
    'session_id': '',
    // §待办 3-28.1 的「立即插入」：只有显式带 `steer:"insert"` 的消息才会被
    // agent 在**轮首安全点**注入 history（工具批中途不插，否则拆坏配对）；
    // 不带这个键 = 排队（回合结束后照原语义执行）。
    if (steerInsert) 'steer': 'insert',
    'message': {
      'role': 'user',
      'content': [
        {'type': 'text', 'text': body},
        for (final path in images)
          {
            'type': 'image',
            'source': {'type': 'file', 'path': path},
          },
      ],
    },
    'parent_tool_use_id': null,
  };
}

/// 审批回包（`control_response`）；`allow=false` 时带默认拒因。
///
/// `updatedInput` 非空 = 覆盖工具入参。四类审批共用这条通道：
/// `can_use_tool` 传空（按原参数执行）、`elicitation` 传表单值、
/// `mcp_trust` 传 `{'remember': true}`（始终信任）。
Map<String, Object?> approvalResponse(
  String requestId,
  String toolUseId, {
  required bool allow,
  String? message,
  Map<String, Object?>? updatedInput,
  bool interrupt = false,
}) {
  return {
    'type': 'control_response',
    'response': {
      'subtype': 'success',
      'request_id': requestId,
      'response': allow
          ? {
              'behavior': 'allow',
              'updatedInput': updatedInput ?? <String, Object?>{},
              'toolUseID': toolUseId,
            }
          : {
              'behavior': 'deny',
              'message': message ?? 'User denied this action in Lunac',
              'interrupt': interrupt,
              'toolUseID': toolUseId,
            },
    },
  };
}

/// 暂停当前回合（v1 的「停止」）。
Map<String, Object?> pausePayload() => {'type': 'pause'};

/// 对**正在执行**的命令下一条实时指令（v1 `sendToolControl`）。
///
/// `action`：`background` = 转后台；`stop` = 杀掉；`stdin` = 往子进程 stdin 灌字符
/// （v2 暂未接终端，只发前两种）。agent 侧按 `tool_use_id` 找回那条命令，
/// 这两种动作都会让模型的 tool_result 变成「已转后台 / 已被用户停止」。
Map<String, Object?> toolControlPayload(
  String toolUseId,
  String action, {
  String? data,
}) => {
  'type': 'tool_control',
  'action': action,
  'tool_use_id': toolUseId,
  'data': ?data,
};

/// 终止一个**后台子代理**（§待办 3-28.7）。
///
/// 与 `toolControlPayload` 分开：后台子代理按 `task_id` 寻址（`task-3`），不是
/// `tool_use_id` —— 它已经活过了发起它的那次工具调用。agent 收到后在下一个检查点
/// （下一轮开头 / 下一件工具之前）收工，**不会**硬中断正在飞的 API 请求。
Map<String, Object?> stopBackgroundTaskPayload(String taskId) => {
  'type': 'tool_control',
  'action': 'stop_task',
  'task_id': taskId,
};

/// v1 xterm 的逐键输入 → 子进程 stdin 数据（纯函数；没有映射时返回 null）。
///
/// 与 xterm.js 的默认键位一致：可打印字符原样、Enter `\r`、Backspace `\b`、
/// Tab `\t`、Esc `\u001b`、方向键 / Home / End / Delete 发 ANSI 序列。
String? terminalKeyData({
  required LogicalKeyboardKey key,
  String? character,
}) {
  if (key == LogicalKeyboardKey.enter || key == LogicalKeyboardKey.numpadEnter) {
    return '\r';
  }
  if (key == LogicalKeyboardKey.backspace) {
    return '\b';
  }
  if (key == LogicalKeyboardKey.tab) {
    return '\t';
  }
  if (key == LogicalKeyboardKey.escape) {
    return '\u001b';
  }
  if (key == LogicalKeyboardKey.arrowUp) {
    return '\u001b[A';
  }
  if (key == LogicalKeyboardKey.arrowDown) {
    return '\u001b[B';
  }
  if (key == LogicalKeyboardKey.arrowRight) {
    return '\u001b[C';
  }
  if (key == LogicalKeyboardKey.arrowLeft) {
    return '\u001b[D';
  }
  if (key == LogicalKeyboardKey.home) {
    return '\u001b[H';
  }
  if (key == LogicalKeyboardKey.end) {
    return '\u001b[F';
  }
  if (key == LogicalKeyboardKey.delete) {
    return '\u001b[3~';
  }
  if (character == null ||
      character.isEmpty ||
      character.contains(RegExp(r'[\x00-\x1f\x7f]'))) {
    return null;
  }
  return character;
}

/// 手动压缩一次上下文（`/compact`；不是一次提问，不产生回答）。
///
/// `focus` 是 `/compact <关注点>` 那段文字（CMD-045）：它只影响这一次摘要请求的**倾向**
/// （哪一段多写、哪些标识符必须留住），不改五段结构 —— 前端靠段结构渲染折叠卡片。
/// 空 / 纯空白等于没给：不发这个字段，而不是发一个空串让 agent 自己去猜。
Map<String, Object?> compactPayload({String focus = ''}) {
  final trimmed = focus.trim();
  return {
    'type': 'compact',
    if (trimmed.isNotEmpty) 'focus': trimmed,
  };
}

/// 回灌 / 替换会话历史（v1 `set_history` 同形，不触发模型调用）。
///
/// 恢复旧会话时先发这一条，agent 的上下文才和界面显示一致。
/// [compactionSummary] = 那次会话上一次压缩的摘要正文（CMD-045）：`chat.db` 里存的是
/// 压缩**后**的可见对话，摘要本来就不在里面，不带过去模型就会把已经确定过的事重做一遍。
Map<String, Object?> setHistoryPayload(
  List<Map<String, String>> messages, {
  String compactionSummary = '',
}) {
  final summary = compactionSummary.trim();
  return {
    'type': 'set_history',
    'messages': messages,
    if (summary.isNotEmpty) 'compaction_summary': summary,
  };
}

// ── AI 配置（设置面板用）────────────────────────────────────────

/// 读 AI 配置原始 JSON（没有配置文件 = 空 Map）。
///
/// 字段与 v1 `<exe 根>/config/ai.json` 同名：`provider` / `url` / `key` / `model` /
/// `agent_url` / `vision` / `search_provider` / `search_key` …
Map<String, dynamic> readAiConfig() {
  final library = openLunacNative().library;
  if (library == null) {
    return const {};
  }
  Pointer<Utf8>? raw;
  try {
    raw = library.lookupFunction<_AiConfigC, _AiConfigDart>('lunac_ai_config')();
    if (raw == nullptr) {
      return const {};
    }
    final value = jsonDecode(raw.toDartString());
    return value is Map<String, dynamic> ? value : const {};
  } catch (_) {
    return const {};
  } finally {
    final pointer = raw;
    if (pointer != null && pointer != nullptr) {
      _freeQuietly(library, pointer);
    }
  }
}

/// 一条保存的模型配置（`ai.json` 的 `savedModels[]`，CMD-078）。
///
/// 字段与 Rust `agent::AiModelProfile` 一一对应；`thinkingEffort` 为
/// `off` / `low` / `medium` / `high`（空 = 跟随旧全局开关）。
class AiModelProfile {
  const AiModelProfile({
    required this.id,
    this.name = '',
    this.provider = '',
    this.url = '',
    this.key = '',
    this.model = '',
    this.thinkingEffort = '',
    this.vision = false,
  });

  final String id;
  final String name;
  final String provider;
  final String url;
  final String key;
  final String model;
  final String thinkingEffort;
  final bool vision;

  factory AiModelProfile.fromJson(Map<String, dynamic> json) {
    String text(String key) =>
        json[key] is String ? (json[key] as String).trim() : '';
    return AiModelProfile(
      id: text('id'),
      name: text('name'),
      provider: text('provider'),
      url: text('url'),
      key: text('key'),
      model: text('model'),
      thinkingEffort: text('thinkingEffort'),
      vision: json['vision'] == true,
    );
  }

  Map<String, Object?> toJson() => {
    'id': id,
    'name': name,
    'provider': provider,
    'url': url,
    'key': key,
    'model': model,
    'thinkingEffort': thinkingEffort,
    'vision': vision,
  };
}

/// 解析多模型列表：`savedModels` 缺失时用顶层字段合成一条（与 Rust 同口径），
/// 保证老 `ai.json`（只有 provider / url / key / model）读出来也有一条可选模型。
List<AiModelProfile> aiModelProfiles(Map<String, dynamic> config) {
  final raw = config['savedModels'];
  final models = <AiModelProfile>[];
  if (raw is List) {
    for (final item in raw) {
      if (item is! Map) {
        continue;
      }
      final model = AiModelProfile.fromJson(Map<String, dynamic>.from(item));
      if (model.id.isEmpty || models.any((m) => m.id == model.id)) {
        continue;
      }
      models.add(model);
    }
  }
  if (models.isNotEmpty) {
    return models;
  }
  String text(String key) =>
      config[key] is String ? (config[key] as String).trim() : '';
  return [
    AiModelProfile(
      id: 'default',
      name: text('model'),
      provider: text('provider'),
      url: text('url'),
      key: text('key'),
      model: text('model'),
      thinkingEffort: text('thinkingEffort'),
    ),
  ];
}

/// 当前选中的模型（`activeModelId` 命中优先，否则第一条），
/// 与 Rust `AiConfig::active_model()` 同口径。
AiModelProfile activeAiModel(Map<String, dynamic> config) {
  final models = aiModelProfiles(config);
  final activeId = config['activeModelId'];
  if (activeId is String && activeId.isNotEmpty) {
    for (final model in models) {
      if (model.id == activeId) {
        return model;
      }
    }
  }
  return models.first;
}


/// 保存 AI 配置（与现有文件合并）。返回 null = 已保存，否则是可读原因。
String? saveAiConfig(Map<String, Object?> config) {
  final library = openLunacNative().library;
  if (library == null) {
    return 'rust bridge not loaded';
  }
  Pointer<Utf8>? pointer;
  try {
    final save =
        library.lookupFunction<_SetAiConfigC, _SetAiConfigDart>('lunac_set_ai_config');
    pointer = jsonEncode(config).toNativeUtf8();
    final code = save(pointer);
    return switch (code) {
      0 => null,
      1 => '配置格式非法',
      _ => '写入 config/ai.json 失败',
    };
  } catch (e) {
    hostLogError('[agent] lunac_set_ai_config threw: $e');
    return '保存失败（本机桥接调用出错，详见日志）';
  } finally {
    if (pointer != null) {
      malloc.free(pointer);
    }
  }
}

// ── 对话「更多设置」（v1 localStorage 的 v2 对应物）────────────────────
//
// 落点：`<exe 根>/config/chat.json`（thinking / runMode / profile / toolBlacklist）
// 与 `config/persona.md`（人格原文）。agent 在 spawn 时读取，所以保存后要重启才生效。

typedef _ChatSettingsC = Pointer<Utf8> Function();
typedef _ChatSettingsDart = Pointer<Utf8> Function();
typedef _SetChatSettingsC = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _SetChatSettingsDart = Pointer<Utf8> Function(Pointer<Utf8>);

/// 对话设置快照（字段与 `chat_settings::snapshot_json` 一一对应）。
class ChatSettings {
  const ChatSettings({
    this.thinking = true,
    this.runMode = 'allowlist',
    this.profile = 'project',
    this.foldTiming = 'reply',
    this.secondReview = false,
    this.skillMemory = false,
    this.ptcMode = false,
    this.toolBlacklist = const {},
    this.toolCandidates = const [],
    this.persona = '',
    this.personaMaxChars = 8000,
    this.workspace = '',
    this.workspaceConfigured = false,
    this.defaultWorkspace = '',
  });

  final bool thinking;

  /// `manual` / `allowlist` / `auto`（命令审批方式）。
  final String runMode;

  /// `safe` / `project` / `full`（权限 / 文件边界）。
  final String profile;

  /// `reply` / `nextMessage`（工作细节的折叠时机，§待办 3-28.17）。
  final String foldTiming;

  /// 第二模型预审（§待办 3-28.14）：对应 agent 的 `LUNAC_SECOND_REVIEW`。
  /// 打开后「本来就要弹卡」的调用会先过一遍预审模型 —— 只可能被拒或被升级到人工卡。
  final bool secondReview;

  /// 技能级记忆（§待办 3-28.10 ①）：对应 agent 的 `LUNAC_SKILL_MEMORY`。
  /// 打开后，某个技能 fork 出来的子代理会读到 `ModuleData/memory/skills/<key>/MEMORY.md`，
  /// 它写的 `Remember` 也落在这个技能自己的命名空间（不进主对话前缀）。
  final bool skillMemory;

  /// PTC / Code Mode（§待办 3-28.15）：对应 agent 的 `LUNAC_PTC`。
  /// 关着时 `RunScript` 根本不出现在工具表里。
  final bool ptcMode;

  final Set<String> toolBlacklist;
  final List<String> toolCandidates;
  final String persona;
  final int personaMaxChars;

  /// **生效中的**工作区（用户选过就是它，否则是应用数据目录）。
  final String workspace;

  /// 工作区是否为用户选定（只有 `true` 才启用 agent 侧的工作区锁）。
  final bool workspaceConfigured;

  /// 没选工作区时用的默认目录（面板上显示「默认」时用它做说明）。
  final String defaultWorkspace;

  /// 权限档的展示名（v1 `settings.security_profile_*`）。
  String get profileLabel => switch (profile) {
    'safe' => '只读',
    'full' => '系统',
    _ => '工作区',
  };

  String get runModeLabel => switch (runMode) {
    'manual' => '手动',
    'auto' => '自动',
    _ => '白名单',
  };

  /// 折叠时机的展示名（§待办 3-28.17）。
  String get foldTimingLabel =>
      foldTiming == 'nextMessage' ? '下一条消息' : '回复结束';

  /// 功能简述（v1 `agent.run_mode_*_hint`；自动档用警示文案）。
  String get runModeHint => switch (runMode) {
    'manual' => '每次工具调用都先询问（含白名单命中）',
    'auto' => '自动审批中：不再询问；「系统」权限会忽略工作区限制',
    _ => '只读操作自动放行，其余先询问',
  };

  factory ChatSettings.fromJson(Map<String, dynamic> json) {
    final candidates = json['toolCandidates'];
    final blacklist = json['toolBlacklist'];
    return ChatSettings(
      thinking: json['thinking'] is bool ? json['thinking'] as bool : true,
      runMode: json['runMode'] is String
          ? json['runMode'] as String
          : 'allowlist',
      profile: json['profile'] is String ? json['profile'] as String : 'project',
      foldTiming: json['foldTiming'] is String
          ? json['foldTiming'] as String
          : 'reply',
      secondReview: json['secondReview'] is bool
          ? json['secondReview'] as bool
          : false,
      skillMemory: json['skillMemory'] is bool
          ? json['skillMemory'] as bool
          : false,
      ptcMode: json['ptcMode'] is bool ? json['ptcMode'] as bool : false,
      toolBlacklist: {
        if (blacklist is List)
          for (final item in blacklist)
            if (item is String && item.isNotEmpty) item,
      },
      toolCandidates: [
        if (candidates is List)
          for (final item in candidates)
            if (item is String) item,
      ],
      persona: json['persona'] is String ? json['persona'] as String : '',
      personaMaxChars: json['personaMaxChars'] is int
          ? json['personaMaxChars'] as int
          : 8000,
      workspace: json['workspace'] is String ? json['workspace'] as String : '',
      workspaceConfigured: json['workspaceConfigured'] == true,
      defaultWorkspace: json['defaultWorkspace'] is String
          ? json['defaultWorkspace'] as String
          : '',
    );
  }
}

/// 弹系统的「选择文件夹」（AI 工作区）；取消 / 桥接缺失返回空串。
String pickWorkspaceDirectory() {
  final library = openLunacNative().library;
  if (library == null) {
    return '';
  }
  Pointer<Utf8>? raw;
  try {
    raw = library.lookupFunction<_ChatSettingsC, _ChatSettingsDart>(
      'lunac_pick_workspace',
    )();
    if (raw == nullptr) {
      return '';
    }
    return raw.toDartString().trim();
  } catch (_) {
    return '';
  } finally {
    final pointer = raw;
    if (pointer != null && pointer != nullptr) {
      _freeQuietly(library, pointer);
    }
  }
}

/// 读对话设置；没有桥接（单测 / 非 Windows）时给缺省值。
ChatSettings readChatSettings() {
  final library = openLunacNative().library;
  if (library == null) {
    return const ChatSettings();
  }
  Pointer<Utf8>? raw;
  try {
    raw =
        library.lookupFunction<_ChatSettingsC, _ChatSettingsDart>(
          'lunac_chat_settings',
        )();
    if (raw == nullptr) {
      return const ChatSettings();
    }
    final value = jsonDecode(raw.toDartString());
    return value is Map<String, dynamic>
        ? ChatSettings.fromJson(value)
        : const ChatSettings();
  } catch (_) {
    return const ChatSettings();
  } finally {
    final pointer = raw;
    if (pointer != null && pointer != nullptr) {
      _freeQuietly(library, pointer);
    }
  }
}

/// 合并保存对话设置；返回 null = 已保存，否则是一句人话。
String? saveChatSettings(Map<String, Object?> patch) {
  final library = openLunacNative().library;
  if (library == null) {
    return 'rust bridge not loaded';
  }
  Pointer<Utf8>? pointer;
  Pointer<Utf8>? raw;
  try {
    final save = library.lookupFunction<_SetChatSettingsC, _SetChatSettingsDart>(
      'lunac_chat_set_settings',
    );
    pointer = jsonEncode(patch).toNativeUtf8();
    raw = save(pointer);
    return _readOk(raw);
  } catch (e) {
    hostLogError('[agent] lunac_chat_set_settings threw: $e');
    return '保存失败（本机桥接调用出错，详见日志）';
  } finally {
    if (pointer != null) {
      malloc.free(pointer);
    }
    final result = raw;
    if (result != null && result != nullptr) {
      _freeQuietly(library, result);
    }
  }
}

/// 保存人格（空文本 = 恢复内置人格）；返回 null = 已保存。
String? savePersona(String text) {
  final library = openLunacNative().library;
  if (library == null) {
    return 'rust bridge not loaded';
  }
  Pointer<Utf8>? pointer;
  Pointer<Utf8>? raw;
  try {
    final save = library.lookupFunction<_SetChatSettingsC, _SetChatSettingsDart>(
      'lunac_set_persona',
    );
    pointer = text.toNativeUtf8();
    raw = save(pointer);
    return _readOk(raw);
  } catch (e) {
    return '保存失败（$e）';
  } finally {
    if (pointer != null) {
      malloc.free(pointer);
    }
    final result = raw;
    if (result != null && result != nullptr) {
      _freeQuietly(library, result);
    }
  }
}

// ── 多预设人格库（CMD-078，`config/personas.json`）──────────────────

/// 一个可保存的人格预设（与 Rust `chat_settings::Persona` 同字段）。
class PersonaPreset {
  const PersonaPreset({
    required this.id,
    this.name = '',
    this.scope = 'ai',
    this.role = '',
    this.prompt = '',
    this.thinkingEffort = '',
    this.builtin = false,
  });

  final String id;
  final String name;

  /// `ai` / `pet` / `both`
  final String scope;

  /// 角色设定（编译进 `persona.md` 时排在 prompt 前）。
  final String role;

  /// 提示词正文。
  final String prompt;

  /// `off` / `low` / `medium` / `high` / 空（跟随全局开关）。
  final String thinkingEffort;
  final bool builtin;

  factory PersonaPreset.fromJson(Map<String, dynamic> json) {
    String text(String key) =>
        json[key] is String ? json[key] as String : '';
    return PersonaPreset(
      id: text('id'),
      name: text('name'),
      scope: text('scope').isEmpty ? 'ai' : text('scope'),
      role: text('role'),
      prompt: text('prompt'),
      thinkingEffort: text('thinkingEffort'),
      builtin: json['builtin'] == true,
    );
  }

  Map<String, Object?> toJson() => {
    'id': id,
    'name': name,
    'scope': scope,
    'role': role,
    'prompt': prompt,
    'thinkingEffort': thinkingEffort,
    'builtin': builtin,
  };
}

/// 人格库快照（`{activeAiId,activePetId,personas:[...]}`）。
class PersonaStore {
  const PersonaStore({
    this.activeAiId = '',
    this.activePetId = '',
    this.personas = const [],
  });

  final String activeAiId;
  final String activePetId;
  final List<PersonaPreset> personas;

  PersonaPreset? get activeAi {
    for (final persona in personas) {
      if (persona.id == activeAiId && _appliesTo(persona, 'ai')) {
        return persona;
      }
    }
    return null;
  }

  PersonaPreset? get activePet {
    for (final persona in personas) {
      if (persona.id == activePetId && _appliesTo(persona, 'pet')) {
        return persona;
      }
    }
    return null;
  }

  /// 某个作用域可选的预设（`both` 同时出现在两边）。
  List<PersonaPreset> forScope(String scope) =>
      [for (final persona in personas) if (_appliesTo(persona, scope)) persona];

  bool _appliesTo(PersonaPreset persona, String scope) =>
      persona.scope == scope || persona.scope == 'both';

  factory PersonaStore.fromJson(Map<String, dynamic> json) {
    final raw = json['personas'];
    return PersonaStore(
      activeAiId: json['activeAiId'] is String
          ? json['activeAiId'] as String
          : '',
      activePetId: json['activePetId'] is String
          ? json['activePetId'] as String
          : '',
      personas: [
        if (raw is List)
          for (final item in raw)
            if (item is Map)
              PersonaPreset.fromJson(Map<String, dynamic>.from(item)),
      ],
    );
  }

  Map<String, Object?> toJson() => {
    'activeAiId': activeAiId,
    'activePetId': activePetId,
    'personas': [for (final persona in personas) persona.toJson()],
  };
}

/// 读人格库；没有桥接（单测 / 非 Windows）时返回空库。
PersonaStore readPersonas() {
  final library = openLunacNative().library;
  if (library == null) {
    return const PersonaStore();
  }
  Pointer<Utf8>? raw;
  try {
    raw = library.lookupFunction<_AiConfigC, _AiConfigDart>(
      'lunac_personas_get',
    )();
    if (raw == nullptr) {
      return const PersonaStore();
    }
    final value = jsonDecode(raw.toDartString());
    return value is Map<String, dynamic>
        ? PersonaStore.fromJson(value)
        : const PersonaStore();
  } catch (_) {
    return const PersonaStore();
  } finally {
    final pointer = raw;
    if (pointer != null && pointer != nullptr) {
      _freeQuietly(library, pointer);
    }
  }
}

/// 保存人格库（整体替换 `personas` 或就地切换 active id）；null = 已保存。
String? savePersonas(PersonaStore store) =>
    _callPersonas('lunac_personas_save', store.toJson()).error;

/// 激活一条人格（作用域 AI / Pet 分开，`both` 两边都能激活）；null = 已激活。
String? activatePersona({required String scope, required String id}) =>
    _callPersonas('lunac_personas_activate', {
      'scope': scope,
      'id': id,
    }).error;

/// 调 `lunac_personas_save` / `lunac_personas_activate`，把
/// `{"ok":false,"error":"…"}` 转成人话，成功时返回保存后的库。
({PersonaStore? store, String? error}) _callPersonas(
  String symbol,
  Map<String, Object?> payload,
) {
  final library = openLunacNative().library;
  if (library == null) {
    return (store: null, error: 'rust bridge not loaded');
  }
  Pointer<Utf8>? pointer;
  Pointer<Utf8>? raw;
  try {
    final call = library.lookupFunction<_SetChatSettingsC, _SetChatSettingsDart>(
      symbol,
    );
    pointer = jsonEncode(payload).toNativeUtf8();
    raw = call(pointer);
    if (raw == nullptr) {
      return (store: null, error: '保存失败（空返回）');
    }
    final value = jsonDecode(raw.toDartString());
    if (value is! Map) {
      return (store: null, error: '保存失败（返回不可解析）');
    }
    if (value['ok'] == false) {
      final error = value['error'];
      return (
        store: null,
        error: error is String && error.isNotEmpty ? error : '保存失败',
      );
    }
    return (store: PersonaStore.fromJson(Map<String, dynamic>.from(value)), error: null);
  } catch (e) {
    hostLogError('[agent] $symbol threw: $e');
    return (store: null, error: '保存失败（本机桥接调用出错，详见日志）');
  } finally {
    if (pointer != null) {
      malloc.free(pointer);
    }
    final result = raw;
    if (result != null && result != nullptr) {
      _freeQuietly(library, result);
    }
  }
}

/// `{"ok":true}` / `{"ok":false,"error":"…"}` → null / 一句人话。
String? _readOk(Pointer<Utf8> raw) {  if (raw == nullptr) {
    return '保存失败（空返回）';
  }
  try {
    final value = jsonDecode(raw.toDartString());
    if (value is Map && value['ok'] == true) {
      return null;
    }
    final error = value is Map ? value['error'] : null;
    return error is String && error.isNotEmpty ? error : '保存失败';
  } catch (_) {
    return '保存失败（返回不可解析）';
  }
}

// ── 事件轮询 ────────────────────────────────────────────────────

void _startPolling() {
  _pollTimer ??= Timer.periodic(_pollInterval, (_) => _drain());
}

void _stopPolling() {
  _pollTimer?.cancel();
  _pollTimer = null;
}

bool _ensureApi() {
  if (_poll != null && _free != null) {
    return true;
  }
  final library = _library ?? openLunacNative().library;
  if (library == null) {
    return false;
  }
  _library = library;
  try {
    _poll = library.lookupFunction<_PollC, _PollDart>('lunac_agent_poll');
    _free = library.lookupFunction<_FreeC, _FreeDart>('lunac_free_string');
    return true;
  } catch (_) {
    _poll = null;
    _free = null;
    return false;
  }
}

void _drain() {
  for (var i = 0; i < 200; i++) {
    final event = _popEvent();
    if (event == null) {
      return;
    }
    _events.add(event);
  }
}

/// 同步取走积压事件并交给 [handler]。
///
/// 面板关闭期间 agent 仍可能在跑：再打开时先把这段事件补齐，界面才接得上。
void drainAgentEvents(void Function(Map<String, dynamic> event) handler) {
  for (var i = 0; i < 4000; i++) {
    final event = _popEvent();
    if (event == null) {
      return;
    }
    handler(event);
  }
}

Map<String, dynamic>? _popEvent() {
  if (!_ensureApi()) {
    return null;
  }
  final Pointer<Utf8> raw;
  try {
    raw = _poll!();
  } catch (_) {
    return null;
  }
  if (raw == nullptr) {
    return null;
  }
  final text = raw.toDartString();
  try {
    _free!(raw);
  } catch (_) {
    // 释放失败不影响解析；ABI 检查已保证符号存在。
  }
  if (text.isEmpty) {
    return null;
  }
  return _decode(text);
}

Map<String, dynamic>? _decode(String text) {
  try {
    final value = jsonDecode(text);
    return value is Map<String, dynamic> ? value : null;
  } catch (_) {
    return null;
  }
}

// ── 多槽位通道（CMD-046）────────────────────────────────────────
//
// `main` / `pet` / `side` 是三条**独立**的 agent 进程：各有自己的事件队列与 stdin。
// 上面那些顶层函数（`startAgent` / `sendAgentLine` / `agentEvents` …）保持原样，
// 仍然只跟 `main` 槽说话（老调用点一行都不用改）；下面这个类可以绑到任意槽位。
//
// 为什么桌宠要独立进程：旧实现里桌宠聊天和 AI 对话抢**同一条** `lunac_agent_poll`
// 队列 —— 桌宠一轮回复的增量会被主对话读走（气泡空白），主对话的审批卡会被桌宠
// 读走（卡片永不出现）。分进程之后两边彻底并行，谁也不偷谁的事件。

/// 绑定了槽位名的 agent 客户端（`'pet'` / `'side'` / …）。
class AgentSlotClient {
  AgentSlotClient(this.slot);

  /// 槽位名（Rust 侧只认 `main` / `pet` / `side`，其余归一成 `main`）。
  final String slot;

  final StreamController<Map<String, dynamic>> _slotEvents =
      StreamController<Map<String, dynamic>>.broadcast();
  Timer? _timer;
  bool _draining = false;

  /// 本槽位的事件流（每 40ms 从 `lunac_agent_slot_poll` 拉一次）。
  Stream<Map<String, dynamic>> get events => _slotEvents.stream;

  /// 启动本槽位（幂等）。返回 null = 已启动，否则是可读的失败原因。
  String? start() {
    final library = openLunacNative().library;
    if (library == null) {
      return 'rust bridge not loaded';
    }
    Pointer<Utf8>? slotPtr;
    Pointer<Utf8>? raw;
    try {
      final call = library.lookupFunction<_SlotStartC, _SlotStartDart>(
        'lunac_agent_slot_start',
      );
      slotPtr = slot.toNativeUtf8();
      raw = call(slotPtr);
      if (raw == nullptr) {
        return 'agent 启动失败（空返回）';
      }
      final reason = raw.toDartString();
      return reason.isEmpty ? null : reason;
    } catch (e) {
      // `forbidden.md` §59：异常原文只进日志，返回值给人话。
      hostLogError('[agent:$slot] lunac_agent_slot_start threw: $e');
      return 'agent 启动失败（本机桥接调用出错，详见日志）';
    } finally {
      if (slotPtr != null) {
        malloc.free(slotPtr);
      }
      final result = raw;
      if (result != null && result != nullptr) {
        _freeQuietly(library, result);
      }
    }
  }

  /// 停掉本槽位（幂等）。
  void stop() {
    _timer?.cancel();
    _timer = null;
    final library = openLunacNative().library;
    if (library == null) {
      return;
    }
    Pointer<Utf8>? slotPtr;
    try {
      final call = library.lookupFunction<_SlotOneArgC, _SlotOneArgDart>(
        'lunac_agent_slot_stop',
      );
      slotPtr = slot.toNativeUtf8();
      call(slotPtr);
    } catch (_) {
      // 旧版库没有该符号：忽略。
    } finally {
      if (slotPtr != null) {
        malloc.free(slotPtr);
      }
    }
  }

  /// 本槽位是否在运行。
  bool get running {
    final library = openLunacNative().library;
    if (library == null) {
      return false;
    }
    Pointer<Utf8>? slotPtr;
    try {
      final call = library.lookupFunction<_SlotRunningC, _SlotRunningDart>(
        'lunac_agent_slot_running',
      );
      slotPtr = slot.toNativeUtf8();
      return call(slotPtr) == 1;
    } catch (_) {
      return false;
    } finally {
      if (slotPtr != null) {
        malloc.free(slotPtr);
      }
    }
  }

  /// 往本槽位的 stdin 写一行 JSON（Rust 补换行）。
  bool sendLine(String line) {
    final library = openLunacNative().library;
    if (library == null) {
      return false;
    }
    Pointer<Utf8>? slotPtr;
    Pointer<Utf8>? linePtr;
    try {
      final call = library.lookupFunction<_SlotSendC, _SlotSendDart>(
        'lunac_agent_slot_send',
      );
      slotPtr = slot.toNativeUtf8();
      linePtr = line.toNativeUtf8();
      return call(slotPtr, linePtr) == 0;
    } catch (_) {
      return false;
    } finally {
      if (slotPtr != null) {
        malloc.free(slotPtr);
      }
      if (linePtr != null) {
        malloc.free(linePtr);
      }
    }
  }

  /// 开始 40ms 轮询（有监听者 / 需要读事件时调用；重复调用无副作用）。
  void startPolling() {
    _timer ??= Timer.periodic(_pollInterval, (_) => _drainOnce());
  }

  /// 停止轮询（不杀进程）。
  void stopPolling() {
    _timer?.cancel();
    _timer = null;
  }

  /// 立刻取走积压事件（面板刚打开时补齐上一段时间）。
  void drain(void Function(Map<String, dynamic> event) handler) {
    for (var i = 0; i < 2000; i++) {
      final event = _popOnce();
      if (event == null) {
        return;
      }
      handler(event);
    }
  }

  /// 释放本客户端的定时器与事件流。
  void dispose() {
    _timer?.cancel();
    _timer = null;
    unawaited(_slotEvents.close());
  }

  void _drainOnce() {
    // 一轮的拉取不允许重入：回调里再触发一次会把事件顺序打乱。
    if (_draining) {
      return;
    }
    _draining = true;
    try {
      for (var i = 0; i < 200; i++) {
        final event = _popOnce();
        if (event == null) {
          return;
        }
        _slotEvents.add(event);
      }
    } finally {
      _draining = false;
    }
  }

  Map<String, dynamic>? _popOnce() {
    final library = openLunacNative().library;
    if (library == null) {
      return null;
    }
    Pointer<Utf8>? slotPtr;
    Pointer<Utf8>? raw;
    try {
      final poll = library.lookupFunction<_SlotPollC, _SlotPollDart>(
        'lunac_agent_slot_poll',
      );
      slotPtr = slot.toNativeUtf8();
      raw = poll(slotPtr);
      if (raw == nullptr) {
        return null;
      }
      final text = raw.toDartString();
      if (text.isEmpty) {
        return null;
      }
      return _decode(text);
    } catch (_) {
      return null;
    } finally {
      if (slotPtr != null) {
        malloc.free(slotPtr);
      }
      final result = raw;
      if (result != null && result != nullptr) {
        _freeQuietly(library, result);
      }
    }
  }
}

/// 停掉**所有**槽位的 agent（应用退出时调用）。
///
/// 三槽各有一条子进程：漏掉任何一个都会在退出后留下孤儿 agent.exe。
void stopAllAgents() {
  // 并行会话通道先各自收掉（它们的进程同样属于本应用）。
  for (final channel in _chatChannels.values.toList()) {
    channel.stop();
    channel.dispose();
  }
  _chatChannels.clear();
  _activeChatSlot = 'main';
  final library = openLunacNative().library;
  if (library == null) {
    return;
  }
  try {
    library.lookupFunction<_StopC, _StopDart>('lunac_agent_stop_all')();
  } catch (_) {
    // 旧版库没有该符号：退化成只停 main。
    stopAgent();
  }
}

void _freeQuietly(DynamicLibrary library, Pointer<Utf8> pointer) {
  try {
    library.lookupFunction<_FreeC, _FreeDart>('lunac_free_string')(pointer);
  } catch (_) {
    // 符号缺失时忽略。
  }
}

/// 一条**并行会话**的独立 agent 通道（多会话物理隔离，2026-12-05）。
///
/// 与 [AgentSlotClient] 的分工：那个类只负责「绑一个槽位名 + 轮询事件」，从不关心
/// 用户此刻看的是哪条会话；本类多两件事 ——
///
/// 1. **后台缓冲**：用户切走这条会话时，它仍然每 40ms 把 Rust 队列里的行取走，
///    存进 [_pending]，而不是丢掉。切回来时一次性灌回事件流，输出一条不少。
/// 2. **激活 / 停用**：只有 _active 的通道会把事件推进流（当前可见的那条会话）；
///    其余通道只往 [_pending] 里攒。
///
/// 为什么必须分开攒：两个会话共用一个全局事件流时，A 的增量会被 B 读走 ——
/// 这正是用户说的「上下文污染」与「更改文件交叉」。物理隔离要求每条会话有自己的
/// 进程（Rust `chat<N>` 槽位）、自己的事件缓冲。
class AgentChannel {
  AgentChannel(this.slot) : _client = AgentSlotClient(slot);

  /// 槽位名（`chat1` / `chat2` / …）。
  final String slot;
  final AgentSlotClient _client;
  final StreamController<Map<String, dynamic>> _events =
      StreamController<Map<String, dynamic>>.broadcast();

  /// 未激活期间攒下的事件（切回来时按原序灌进流）。
  final List<Map<String, dynamic>> _pending = <Map<String, dynamic>>[];
  bool _active = false;
  bool _draining = false;
  Timer? _pumpTimer;

  /// 这条通道是否正被面板消费。
  bool get active => _active;

  /// 缓冲里还有多少条没交给界面（诊断用）。
  int get pendingCount => _pending.length;

  /// 测试钩子：把一条事件交给本通道（走与真实路径相同的投递逻辑）。
  ///
  /// 为什么需要它：真实路径要拉起 `agent.exe` 再等它吐 `stream-json`，单测里做不到；
  /// 而「缓冲 / 激活 / 不串台」这套契约只取决于 [_deliver]，不取决于事件来源。
  void debugDeliver(Map<String, dynamic> event) => _deliver(event);

  Stream<Map<String, dynamic>> get events => _events.stream;

  /// 启动本会话的 agent（幂等）。返回 null = 已启动。
  String? start() {
    final reason = _client.start();
    if (reason != null) {
      return reason;
    }
    _startPump();
    return null;
  }

  void stop() {
    _pumpTimer?.cancel();
    _pumpTimer = null;
    _client.stop();
  }

  bool get running => _client.running;

  bool sendLine(String line) => _client.sendLine(line);

  /// 开始被面板消费：把攒下的事件按序灌进流，之后实时转发。
  void activate() {
    if (_active) {
      return;
    }
    _active = true;
    _startPump();
    _flushPending();
  }

  /// 切走：停止推流，但**不停止轮询** —— 后台仍要把 Rust 队列里的行取走，
  /// 否则那条会话的输出会堆在队列里（队列有上限，堆满就丢）。
  void deactivate() {
    _active = false;
  }

  void dispose() {
    _pumpTimer?.cancel();
    _pumpTimer = null;
    _client.dispose();
    if (!_events.isClosed) {
      unawaited(_events.close());
    }
  }

  /// 挂上后台泵：每个 40ms 把本槽位队列里的行收进 [_pending]（激活时直接推流）。
  ///
  /// 为什么不用 `AgentSlotClient.events`：那是一条**广播**流，谁监听谁收到，
  /// 多条会话共用一个 client 时必然串台；而且没人监听时事件会被直接丢掉。
  /// 这里改成「自己起定时器 + 逐条交给本通道」，每条会话的事件只进自己的缓冲。
  void _startPump() {
    _pumpTimer ??= Timer.periodic(_pollInterval, (_) => _pumpOnce());
  }

  void _pumpOnce() {
    // 一轮拉取不允许重入：回调里再触发会把事件顺序打乱。
    if (_draining) {
      return;
    }
    _draining = true;
    try {
      _client.drain(_deliver);
    } finally {
      _draining = false;
    }
  }

  void _deliver(Map<String, dynamic> event) {
    if (_active) {
      if (!_events.isClosed) {
        _events.add(event);
      }
      return;
    }
    // 缓冲上限：切走的会话不该无限吃内存。超限丢**最旧**的（用户回来时看到的是
    // 最近的进展，而不是一小时前的一段增量）。
    if (_pending.length >= 4000) {
      _pending.removeAt(0);
    }
    _pending.add(event);
  }

  void _flushPending() {
    if (_pending.isEmpty || _events.isClosed) {
      return;
    }
    final drained = List<Map<String, dynamic>>.of(_pending);
    _pending.clear();
    for (final event in drained) {
      _events.add(event);
    }
  }
}
