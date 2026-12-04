// 预览区「上次状态」（用户 2026-11-22：关闭再打开要保留上次的标签）。
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/preview_state.dart';

void main() {
  test('标签与当前标签能往返', () {
    const tabs = [
      SavedPreviewTab(id: 'workspace', title: '工作区', kind: 'workspace'),
      SavedPreviewTab(
        id: 'file:src/main.rs',
        title: 'main.rs',
        kind: 'file',
        target: 'src/main.rs',
      ),
      SavedPreviewTab(
        id: 'url:https://example.com',
        title: '预览: example.com',
        kind: 'url',
        target: 'https://example.com',
      ),
    ];
    final encoded = encodePreviewState(tabs, 'file:src/main.rs');
    final decoded = decodePreviewState(encoded);

    expect(decoded.tabs.length, 3);
    expect(decoded.active, 'file:src/main.rs');
    expect(decoded.tabs[1].target, 'src/main.rs');
    expect(decoded.tabs[2].kind, 'url');
  });

  test('当前标签不在列表里时回退到第一个，不产生悬空 id', () {
    const tabs = [
      SavedPreviewTab(id: 'workspace', title: '工作区', kind: 'workspace'),
      SavedPreviewTab(id: 'file:a', title: 'a', kind: 'file', target: 'a'),
    ];
    final encoded = encodePreviewState(tabs, 'change:deadbeef');
    expect(encoded['active'], 'workspace');
  });

  test('坏数据只会丢掉自己，不影响其余标签', () {
    final decoded = decodePreviewState({
      'tabs': [
        {'id': 'workspace', 'title': '工作区', 'kind': 'workspace'},
        {'id': 'file:x', 'title': 'x', 'kind': 'file', 'target': 'x'},
        {'id': 'file:y', 'title': 'y', 'kind': 'weird'}, // 未知 kind
        {'title': '缺 id', 'kind': 'file'},
        'not-a-map',
      ],
      'active': 'file:x',
    });
    expect(decoded.tabs.map((tab) => tab.id), ['workspace', 'file:x']);
    expect(decoded.active, 'file:x');
  });

  test('旧数据没有工作区标签时补回常驻工作区', () {
    final decoded = decodePreviewState({
      'tabs': [
        {'id': 'file:x', 'title': 'x', 'kind': 'file', 'target': 'x'},
      ],
      'active': 'file:x',
    });
    expect(decoded.tabs.first.id, 'workspace');
    expect(decoded.tabs.length, 2);
  });

  test('空 / 非 Map 输入 → 保持默认（不抛异常）', () {
    for (final input in [null, 'x', 42, <String, Object?>{}]) {
      final decoded = decodePreviewState(input);
      expect(decoded.tabs, isEmpty);
      expect(decoded.active, 'workspace');
    }
  });
}
