// 桌宠气泡的 agent 流解析：纯函数，单测不碰 FFI / 网络。
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/pet_chat.dart';

void main() {
  test('text_delta is appended, thinking and tool deltas are ignored', () {
    expect(
      petChatDelta({
        'type': 'stream_event',
        'event': {
          'type': 'content_block_delta',
          'delta': {'type': 'text_delta', 'text': '你好'},
        },
      }),
      '你好',
    );
    expect(
      petChatDelta({
        'type': 'stream_event',
        'event': {
          'type': 'content_block_delta',
          'delta': {'type': 'thinking_delta', 'thinking': '想'},
        },
      }),
      isNull,
    );
    expect(
      petChatDelta({
        'type': 'stream_event',
        'event': {
          'type': 'content_block_delta',
          'delta': {'type': 'input_json_delta', 'partial_json': '{}'},
        },
      }),
      isNull,
    );
    expect(petChatDelta({'type': 'assistant'}), isNull);
    expect(
      petChatDelta({
        'type': 'stream_event',
        'event': {
          'type': 'content_block_delta',
          'delta': {'type': 'text_delta', 'text': ''},
        },
      }),
      isNull,
    );
  });

  test('assistant fallback only reads text blocks', () {
    expect(
      petAssistantText({
        'content': [
          {'type': 'thinking', 'thinking': '内部推理'},
          {'type': 'text', 'text': '第一段'},
          {'type': 'tool_use', 'name': 'Read'},
          {'type': 'text', 'text': '第二段'},
        ],
      }),
      '第一段第二段',
    );
    expect(petAssistantText({'content': '纯文本'}), '纯文本');
    expect(petAssistantText(null), '');
    expect(petAssistantText({'content': 42}), '');
  });

  test('result errors and final text use the same contract as ChatModel', () {
    expect(
      petChatResultIsError({'type': 'result', 'is_error': true}),
      isTrue,
    );
    expect(
      petChatResultIsError({
        'type': 'result',
        'subtype': 'error_during_execution',
      }),
      isTrue,
    );
    expect(petChatResultIsError({'type': 'result', 'subtype': 'success'}), isFalse);
    expect(petChatResultText({'type': 'result', 'result': ' 好了 '}), '好了');
    expect(petChatResultText({'type': 'result'}), '');
  });
}
