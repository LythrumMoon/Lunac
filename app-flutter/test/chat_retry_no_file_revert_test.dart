// 「重试」不得改动工作区文件（用户 2026-12-05 口径）。
//
// 事故经过：`_retryFrom` 原先和「回退到此处」共用一条路径，会调
// `_revertFilesSince(kept)` → Rust `lunac_change_revert_since` → `restore_snap`，
// 把该回合之后改过的文件按快照**写回旧内容**。用户只按了消息上的「重试」，
// 工作区就被整体倒回上一个版本（连已提交进 git 的改动都被覆写）。
//
// 这一层用源码断言守住：重试函数体里不许出现文件还原调用，而「回退到此处」与
// `/undo` 必须保留它。为什么不用 widget 测试点真按钮：那条路径要拉真实 FFI 快照
// 仓，单测里没法既真回退文件又不污染开发者工作区 —— 断言调用点更直接也更稳。

import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

void main() {
  late String source;

  setUpAll(() {
    final file = File('lib/search/chat_panel.dart');
    expect(file.existsSync(), isTrue, reason: '要在仓库根（app-flutter）下跑');
    source = file.readAsStringSync();
  });

  /// 取出某个方法的函数体（按花括号配对，够用且不依赖格式化）。
  String bodyOf(String signature) {
    final start = source.indexOf(signature);
    expect(start, isNonNegative, reason: '$signature 必须存在');
    final open = source.indexOf('{', start);
    expect(open, isNonNegative, reason: '$signature 后面要有函数体');
    var depth = 0;
    for (var i = open; i < source.length; i++) {
      final ch = source[i];
      if (ch == '{') {
        depth++;
      } else if (ch == '}') {
        depth--;
        if (depth == 0) {
          return source.substring(open, i + 1);
        }
      }
    }
    fail('$signature 的花括号没有配对');
  }

  test('重试不回退工作区文件', () {
    final body = bodyOf('void _retryFrom(ChatEntry entry)');
    expect(
      body.contains('_revertFilesSince'),
      isFalse,
      reason: '按一下重试就把工作区倒回上一版，正是用户报的事故',
    );
    expect(
      body.contains('revertChangesSince'),
      isFalse,
      reason: '不许绕过 _revertFilesSince 直接调底层还原',
    );
    // 重试本身仍然要生效：砍历史 + 作废渲染缓存 + 重发。
    expect(body.contains('rewindTo'), isTrue);
    expect(body.contains('_bumpTurnCacheEpoch'), isTrue);
    expect(body.contains('_send()'), isTrue);
  });

  test('「回退到此处」保留文件还原（两者语义不同，不能一起被删）', () {
    final body = bodyOf('void _rewindTo(ChatEntry entry)');
    expect(
      body.contains('_revertFilesSince'),
      isTrue,
      reason: '回退的语义就是「连文件一起回到那一刻」，这条不能被顺手删掉',
    );
  });

  test('/undo 二次确认后同样还原文件', () {
    // `_confirmPending` 里 `case 'rewind'` 分支：与气泡回退同语义。
    final body = bodyOf('void _confirmPending()');
    expect(body.contains('_revertFilesSince'), isTrue);
  });
}
