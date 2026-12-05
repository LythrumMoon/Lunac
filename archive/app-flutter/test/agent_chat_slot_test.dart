// 多会话物理隔离（用户 2026-12-05 口径）：
//
// 「新建对话的时候，纵使有的任务正在执行，也可以以轨道 agent 重新开一个 agent 作为
//  新会话的进行，但是要注意上下文污染以及更改文件不会交叉。」
//
// 这一层是 Dart 侧的调度契约，不碰 FFI：`bindChatSlot` 决定面板消费哪条会话的
// 事件流，`AgentChannel` 负责「切走的会话继续攒事件、切回来一条不少」。
//
// 为什么这些断言值得写：如果 `bindChatSlot` 不切换事件流，两条会话就会读到彼此的
// 增量 —— 界面上的症状正是「新会话里冒出旧会话的思考过程 / 改动文件」，也就是
// 用户要避免的污染。这里用纯 Dart 的通道行为把它钉住，不依赖 agent.exe。

import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/agent.dart';

void main() {
  tearDown(() {
    // 每个用例后回到主会话并释放并行槽位，避免用例互相污染。
    for (final slot in ['chat1', 'chat2', 'chat3']) {
      releaseChatSlot(slot);
    }
    bindChatSlot('main');
  });

  test('默认通道是主会话', () {
    expect(activeChatSlot, 'main');
  });

  test('绑定新槽位后，全局通道跟着换（老调用点不用改）', () {
    bindChatSlot('chat1');
    expect(activeChatSlot, 'chat1');
    // 再绑一次同一个槽位不报错、状态不变（幂等：切会话会重复调）。
    bindChatSlot('chat1');
    expect(activeChatSlot, 'chat1');
    bindChatSlot('chat2');
    expect(activeChatSlot, 'chat2');
    // 空串 / 空白一律回主会话，不会造出一条没人认领的槽位。
    bindChatSlot('   ');
    expect(activeChatSlot, 'main');
  });

  test('两条会话的通道是不同的对象（进程与事件缓冲都分开）', () {
    final first = chatChannelFor('chat1');
    final second = chatChannelFor('chat2');
    expect(identical(first, second), isFalse);
    expect(first.slot, 'chat1');
    expect(second.slot, 'chat2');
    // 同一个槽位名拿到的是同一个通道（不是每次新建一套缓冲）。
    expect(identical(chatChannelFor('chat1'), first), isTrue);
  });

  test('切走的会话把事件攒在缓冲里，切回来按序交出（不丢、不串）', () async {
    final first = chatChannelFor('chat1');
    final second = chatChannelFor('chat2');

    // 两条会话各自收到自己的事件；先让 chat1 处于激活（面板正看着它）。
    bindChatSlot('chat1');
    expect(first.active, isTrue);

    final seenByChat1 = <String>[];
    final sub1 = first.events.listen((event) {
      seenByChat1.add(event['tag'] as String);
    });
    final seenByChat2 = <String>[];
    final sub2 = second.events.listen((event) {
      seenByChat2.add(event['tag'] as String);
    });
    // 让监听注册完成。
    await Future<void>.delayed(Duration.zero);

    // 面板切到 chat2：chat1 停用，它此后的输出只进自己的缓冲。
    bindChatSlot('chat2');
    expect(first.active, isFalse);
    expect(second.active, isTrue);

    first.debugDeliver({'tag': 'chat1-secret'});
    second.debugDeliver({'tag': 'chat2-own'});
    await Future<void>.delayed(Duration.zero);

    // 关键断言：chat1 的输出**没有**串进 chat2 的监听者。
    expect(seenByChat2, ['chat2-own']);
    expect(seenByChat1, isEmpty);
    expect(first.pendingCount, 1, reason: '停用期间的事件要攒着，不能丢');

    // 切回 chat1：攒下的那条按原序交出来。
    bindChatSlot('chat1');
    await Future<void>.delayed(Duration.zero);
    expect(seenByChat1, ['chat1-secret']);
    expect(first.pendingCount, 0);
    expect(seenByChat2, ['chat2-own'], reason: 'chat2 不该收到 chat1 的事件');

    await sub1.cancel();
    await sub2.cancel();
  });

  test('缓冲有上限：切走很久也不会无限吃内存', () {
    final channel = chatChannelFor('chat3');
    bindChatSlot('main'); // 让它处于停用态
    expect(channel.active, isFalse);
    for (var i = 0; i < 4100; i++) {
      channel.debugDeliver({'tag': 'e$i'});
    }
    // 上限 4000：丢最旧的，留下最近的进展。
    expect(channel.pendingCount, 4000);
  });

  test('释放槽位后通道重建（不会把已关闭的事件流再交出去）', () {
    final first = chatChannelFor('chat2');
    releaseChatSlot('chat2');
    final again = chatChannelFor('chat2');
    expect(identical(first, again), isFalse, reason: '释放后必须是全新通道');
  });
}
