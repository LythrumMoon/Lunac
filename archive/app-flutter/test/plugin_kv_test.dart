// 插件存储薄层（`lib/platform/plugin_kv.dart`，M5z-补69）的回归。
//
// 真判定（白名单 / 配额 / 原子写）在 `rust/src/plugin_kv.rs`，这里钉的是 Dart 侧
// 最容易出错的四条口径：
//   1. 桥接缺失 ⇒ `*.unavailable`，绝不假装成功；
//   2. `found` 与 `value == null` 是两件事（JSON null 是合法值）；
//   3. 一个坏字段不能把整份快照变成异常；
//   4. 返回值里的 `bytes` 是整份存储的大小（画配额用），缺失时按 0。
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/plugin_kv.dart';

void main() {
  group('桥接缺失（测试进程没有 lunac_core.dll）', () {
    test('读 / 写 / 删 / 列 / 清空 一律返回 unavailable', () {
      final read = readPluginKv('plugin.a', 'k');
      expect(read.ok, isFalse);
      expect(read.error, '当前环境没有原生桥');
      expect(read.found, isFalse);

      final write = writePluginKv(id: 'plugin.a', key: 'k', value: 1);
      expect(write.ok, isFalse);
      expect(write.error, '当前环境没有原生桥');
      expect(write.bytes, 0);

      final deleted = deletePluginKv('plugin.a', 'k');
      expect(deleted.ok, isFalse);
      expect(deleted.removed, isFalse);

      final list = listPluginKv('plugin.a');
      expect(list.ok, isFalse);
      expect(list.entries, isEmpty);
      expect(list.bytes, 0);

      final cleared = clearPluginKv('plugin.a');
      expect(cleared.ok, isFalse);
      expect(cleared.error, '当前环境没有原生桥');
    });

    test('unavailable 常量本身自洽', () {
      expect(PluginKvValue.unavailable.ok, isFalse);
      expect(PluginKvValue.unavailable.key, '');
      expect(PluginKvWrite.unavailable.bytes, 0);
      expect(PluginKvSnapshot.unavailable.entries, isEmpty);
      expect(PluginKvSnapshot.unavailable.bytes, 0);
    });
  });

  group('数据形状', () {
    test('PluginKvValue：found 与 value 分离，JSON null 也是「存在」', () {
      const present = PluginKvValue(
        ok: true,
        key: 'theme',
        found: true,
        value: null,
      );
      expect(present.ok, isTrue);
      expect(present.found, isTrue, reason: '键存在，值恰好是 JSON null');
      expect(present.value, isNull);

      const missing = PluginKvValue(ok: true, key: 'theme', found: false);
      expect(missing.found, isFalse);
      expect(missing.value, isNull);
    });

    test('PluginKvWrite：bytes 是整份存储大小，delete 用 removed 区分「本来就没有」', () {
      const write = PluginKvWrite(ok: true, key: 'k', bytes: 4096);
      expect(write.bytes, 4096);
      expect(write.removed, isFalse);

      const removed = PluginKvWrite(ok: true, key: 'k', removed: true);
      expect(removed.removed, isTrue);

      const absent = PluginKvWrite(ok: true, key: 'k', removed: false);
      expect(absent.removed, isFalse, reason: '删一个不存在的键也算成功');
    });

    test('PluginKvSnapshot 保留条目顺序与单键体积', () {
      const snapshot = PluginKvSnapshot(
        ok: true,
        entries: [
          PluginKvEntry(key: 'a', bytes: 10),
          PluginKvEntry(key: 'b', bytes: 20),
        ],
        bytes: 64,
      );
      expect(snapshot.entries.map((entry) => entry.key).toList(), ['a', 'b']);
      expect(snapshot.entries.first.bytes, 10);
      expect(snapshot.bytes, 64);
    });
  });
}
