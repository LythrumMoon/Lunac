// 桌宠热键的「开关」字段（用户 2026-11-22：热键页只有删除键、缺开关）。
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/pet.dart';

void main() {
  test('老数据没有 enabled 时默认关闭', () {
    final hotkeys = PetHotkey.listFromJson([
      {'id': 'a', 'name': '微笑', 'keys': 'Ctrl+Numpad1', 'action': {}},
    ]);
    expect(hotkeys.single.enabled, isFalse);

    final explicitOn = PetHotkey.listFromJson([
      {
        'id': 'b',
        'name': '微笑',
        'keys': 'Ctrl+Numpad2',
        'action': {},
        'enabled': true,
      },
    ]).single;
    expect(explicitOn.enabled, isTrue);
  });

  test('enabled 能往返（关闭后写回再读仍是关闭）', () {
    const hotkey = PetHotkey(
      id: 'a',
      name: '微笑',
      keys: 'Ctrl+Numpad1',
      action: {'type': 'expression', 'target': 'smile'},
      enabled: false,
    );
    final decoded = PetHotkey.listFromJson([hotkey.toJson()]).single;
    expect(decoded.enabled, isFalse);
    expect(decoded.actionType, 'expression');
    expect(hotkey.copyWith(enabled: true).enabled, isTrue);
  });

  // CMD-035 Item 3：8 种动作类型。宿主写显式 `actionType`，老数据只有 `action.type`。
  test('显式 actionType 优先，老数据退回 action.type', () {
    final withFlat = PetHotkey.listFromJson([
      {
        'id': 'a',
        'name': '穿透',
        'keys': 'Ctrl+Numpad1',
        'actionType': 'toggleThrough',
        'action': {'type': 'motion'},
      },
    ]).single;
    expect(withFlat.actionType, 'toggleThrough');
    expect(withFlat.actionLabel, '切换鼠标穿透');

    final legacy = PetHotkey.listFromJson([
      {
        'id': 'b',
        'name': '老数据',
        'keys': 'Ctrl+Numpad2',
        'action': {'type': 'console'},
      },
    ]).single;
    expect(legacy.actionType, 'console');
    expect(legacy.actionLabel, '打开控制台');
  });

  test('新增的 4 种类型都能描述且能往返保存', () {
    const kinds = ['toggleThrough', 'console', 'chat', 'quit'];
    for (final kind in kinds) {
      final hotkey = PetHotkey(
        id: 'k-$kind',
        name: kind,
        keys: 'Ctrl+Numpad1',
        action: {'type': kind},
        flatActionType: kind,
      );
      expect(hotkey.actionType, kind);
      expect(hotkey.actionLabel, isNot('（无动作）'));
      final round = PetHotkey.listFromJson([hotkey.toJson()]).single;
      expect(round.flatActionType, kind);
      expect(round.actionType, kind);
    }
  });
}
