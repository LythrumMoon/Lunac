// CMD-131 第 2 项：「新建对话 / 展开预览」都不许在点击栈里做同步 FFI。
//
// 两处卡顿同源：整份历史序列化 + 写盘 + 历史索引重读，以及预览面板的目录扫描，
// 都曾经直接跑在按钮的 onTap 里。会话越长、工作区越大，点击就越像死机。
// 这里用源码断言钉住「这些调用只能在 postFrame 里发生」这一约定 —— 面板依赖整块
// State 与真实 FFI，做 widget 测试会把结论变成对 mock 的验证。
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

String read(String relative) => File(relative).readAsStringSync();

/// 截出某个方法体（从 `签名` 起，到下一个顶格 `}` 为止）。
String methodBody(String source, String signature) {
  final start = source.indexOf(signature);
  expect(start, isNonNegative, reason: '找不到 $signature');
  final end = source.indexOf('\n  }', start);
  return source.substring(start, end);
}

void main() {
  test('新建对话把写盘与元数据重读推到首帧之后', () {
    final panel = read('lib/search/chat_panel.dart');
    final body = methodBody(panel, 'void _newSession() {');

    // 点击栈里不许有同步落盘 / 同步读历史索引。
    // 只认裸调用 `_persist(`（`_queuePersistSnapshot(` 之类不算）。
    expect(
      RegExp(r'(?<![A-Za-z])_persist\(').hasMatch(body),
      isFalse,
      reason: '同步 _persist 会把整份历史写盘压进点击栈',
    );
    // 只认方法体顶格（4 空格）的直接调用；postFrame 回调里那行是 8 空格。
    expect(
      RegExp(r'^    _reloadSessionMeta\(\);', multiLine: true).hasMatch(body),
      isFalse,
      reason: '元数据重读必须挂到 postFrame',
    );
    // 也不许让 _restart 顺手再落一次盘。
    expect(body.contains('_restart(persist: false)'), isTrue);

    // 推迟的那条路径必须在：快照进队列 + postFrame 刷元数据。
    expect(body.contains('_queuePersistSnapshot('), isTrue);
    expect(body.contains('addPostFrameCallback'), isTrue);
  });

  test('队列里的快照在 dispose 时补写，不丢数据', () {
    final panel = read('lib/search/chat_panel.dart');
    final body = methodBody(panel, 'void dispose() {');
    expect(
      body.contains('_flushPendingPersists()'),
      isTrue,
      reason: '推迟写盘必须有一次同步兜底，否则关窗会丢最后一段内容',
    );
  });

  test('预览面板首帧不同步扫盘', () {
    final panel = read('lib/search/sandbox_panel.dart');
    final body = methodBody(panel, 'void initState() {');

    // 只认**顶格方法体缩进**（4 空格）的直接调用：postFrame 回调里那行是 8 空格。
    expect(
      RegExp(r'^    _refresh\(\);', multiLine: true).hasMatch(body),
      isFalse,
      reason: 'initState 里的同步 _refresh() 就是「展开预览卡顿」的主因',
    );
    expect(
      body.contains('addPostFrameCallback'),
      isTrue,
      reason: '扫描要推到首帧之后，面板先画出来',
    );
  });
}
