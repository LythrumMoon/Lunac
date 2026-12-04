// 桌宠气泡的 AI 流解析（纯函数，单测不碰 agent / FFI）。
//
// agent 的 `--include-partial-messages` 会先发 `stream_event` 增量、最后再发整包
// `assistant`；气泡只追加正文增量，整包只在「没有任何增量」时兜底，避免同一段话
// 被拼接两遍。

/// 取一条 agent 事件里的正文增量；不是 `text_delta` 时返回 null。
String? petChatDelta(Map<String, dynamic> event) {
  if (event['type'] != 'stream_event') {
    return null;
  }
  final payload = event['event'];
  if (payload is! Map || payload['type'] != 'content_block_delta') {
    return null;
  }
  final delta = payload['delta'];
  if (delta is! Map || delta['type'] != 'text_delta') {
    return null;
  }
  final text = delta['text'];
  return text is String && text.isNotEmpty ? text : null;
}

/// 从整包 assistant 消息里取正文（只认 text 块，忽略 thinking / tool_use）。
String petAssistantText(dynamic message) {
  if (message is! Map) {
    return '';
  }
  final content = message['content'];
  if (content is String) {
    return content;
  }
  if (content is! List) {
    return '';
  }
  final buffer = StringBuffer();
  for (final block in content) {
    if (block is Map && block['type'] == 'text' && block['text'] is String) {
      buffer.write(block['text']);
    }
  }
  return buffer.toString();
}

/// 回合是否失败（`result` 事件的两种错误口径）。
bool petChatResultIsError(Map<String, dynamic> event) {
  return event['type'] == 'result' &&
      (event['is_error'] == true ||
          event['subtype'] == 'error_during_execution');
}

/// `result` 事件里的整包正文（错误时为错误文案）。
String petChatResultText(Map<String, dynamic> event) {
  final result = event['result'];
  return result is String ? result.trim() : '';
}
