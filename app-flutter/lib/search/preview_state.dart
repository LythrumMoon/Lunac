// 预览区「上次状态」的编解码（纯函数，可单测）。
//
// 用户 2026-11-22：AI 预览区关闭再打开要回到上次的标签与当前标签。状态存在
// `ModuleData/plugins/sandbox/kv.json`（键 `preview-state`），跨插件窗 / 主窗都读得到。
//
// 只持久化「可重建」的标签：`change`（diff 快照）是瞬时的，重启后没有意义；
// 反序列化时也把未知 kind / 残缺条目丢掉，绝不让坏数据把预览区打不开。

/// 一条可持久化的标签。
class SavedPreviewTab {
  const SavedPreviewTab({
    required this.id,
    required this.title,
    required this.kind,
    this.target = '',
  });

  final String id;
  final String title;

  /// `workspace` / `file` / `app` / `url`
  final String kind;
  final String target;

  Map<String, String> toJson() => {
    'id': id,
    'title': title,
    'kind': kind,
    'target': target,
  };

  static const Set<String> allowedKinds = {'workspace', 'file', 'app', 'url'};

  /// 坏条目 / 未知 kind → null。
  static SavedPreviewTab? fromJson(Object? value) {
    if (value is! Map) {
      return null;
    }
    final id = value['id'];
    final title = value['title'];
    final kind = value['kind'];
    if (id is! String || id.isEmpty || title is! String || kind is! String) {
      return null;
    }
    if (!allowedKinds.contains(kind)) {
      return null;
    }
    final target = value['target'];
    return SavedPreviewTab(
      id: id,
      title: title,
      kind: kind,
      target: target is String ? target : '',
    );
  }
}

/// 把当前标签列表编码成 KV 值；`active` 不在列表里时回退到第一个标签。
Map<String, Object?> encodePreviewState(
  List<SavedPreviewTab> tabs,
  String active,
) {
  final persistable = [
    for (final tab in tabs)
      if (SavedPreviewTab.allowedKinds.contains(tab.kind)) tab.toJson(),
  ];
  var resolved = active;
  if (!persistable.any((tab) => tab['id'] == active)) {
    resolved = persistable.isEmpty ? 'workspace' : persistable.first['id']!;
  }
  return {'tabs': persistable, 'active': resolved};
}

/// 解码 KV 值 → (标签, 当前标签)。空 / 坏数据 → 空列表（调用方保持默认工作区）。
({List<SavedPreviewTab> tabs, String active}) decodePreviewState(Object? value) {
  if (value is! Map) {
    return (tabs: const <SavedPreviewTab>[], active: 'workspace');
  }
  final raw = value['tabs'];
  if (raw is! List) {
    return (tabs: const <SavedPreviewTab>[], active: 'workspace');
  }
  final tabs = <SavedPreviewTab>[
    for (final item in raw) ?SavedPreviewTab.fromJson(item),
  ];
  if (tabs.isEmpty) {
    return (tabs: const <SavedPreviewTab>[], active: 'workspace');
  }
  // 工作区是常驻标签：旧数据丢了它也要补回来。
  if (!tabs.any((tab) => tab.id == 'workspace')) {
    tabs.insert(
      0,
      const SavedPreviewTab(id: 'workspace', title: '工作区', kind: 'workspace'),
    );
  }
  final active = value['active'];
  return (
    tabs: tabs,
    active: active is String && tabs.any((tab) => tab.id == active)
        ? active
        : tabs.first.id,
  );
}
