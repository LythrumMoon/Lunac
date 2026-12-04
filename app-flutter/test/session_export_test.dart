// 会话轨迹 / 导出（`lib/platform/session_export.dart`，§待办 3-28.12）的回归。
//
// 三条不可越界的口径全部落在 `fromJson` 上：
//   · 宿主说成功才算成功（`ok` 只认 `true`）；
//   · 截断是**如实标注**，不是静默丢内容（`truncated` 必须透传）；
//   · `lines` 里混进非字符串不能炸掉整次导出。
// 另外钉住「桥接缺失」的失败口径：给用户一句人话，不是空白。
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/session_export.dart';

void main() {
  group('SessionTrace.fromJson', () {
    test('完整回执原样读入（脱敏与截断已在宿主做完）', () {
      final trace = SessionTrace.fromJson({
        'ok': true,
        'id': 'sess-1',
        'lines': [
          '{"type":"session","id":"sess-1"}',
          '{"type":"message","role":"user","text":"hi"}',
        ],
        'count': 2,
        'bytes': 123,
        'truncated': true,
        'error': '',
      });
      expect(trace.ok, isTrue);
      expect(trace.id, 'sess-1');
      expect(trace.lines, hasLength(2));
      expect(trace.lines.first, contains('"type":"session"'));
      expect(trace.count, 2);
      expect(trace.bytes, 123);
      expect(trace.truncated, isTrue, reason: '截断必须在界面上看得见');
      expect(trace.error, '');
    });

    test('非 Map（宿主回了一句人话 / null）退化成 unavailable', () {
      expect(SessionTrace.fromJson(null).ok, isFalse);
      expect(SessionTrace.fromJson(null).error, '本地组件未就绪，读不了轨迹');
      expect(SessionTrace.fromJson('boom').lines, isEmpty);
    });

    test('缺字段按空处理，ok 只认布尔 true', () {
      final trace = SessionTrace.fromJson(const {'ok': 'yes'});
      expect(trace.ok, isFalse);
      expect(trace.id, '');
      expect(trace.lines, isEmpty);
      expect(trace.count, 0);
      expect(trace.bytes, 0);
      expect(trace.truncated, isFalse);
    });

    test('lines 里混进非字符串时只保留字符串行', () {
      final trace = SessionTrace.fromJson(const {
        'ok': true,
        'lines': ['a', 1, null, {'x': 1}, 'b'],
        'count': 5,
      });
      expect(trace.lines, ['a', 'b']);
      expect(trace.count, 5, reason: 'count 由宿主给，不按过滤后的行数改写');
    });

    test('数值字段接受 int / double，小数按截断取整', () {
      final trace = SessionTrace.fromJson(const {
        'ok': true,
        'count': 7.9,
        'bytes': 2048.2,
      });
      expect(trace.count, 7);
      expect(trace.bytes, 2048);
    });
  });

  group('SessionExport.fromJson', () {
    test('成功时带上 .jsonl 的绝对路径', () {
      final export = SessionExport.fromJson(const {
        'ok': true,
        'path': 'D:\\Lunac\\ModuleData\\exports\\session-sess-1-20261128.jsonl',
        'count': 42,
        'bytes': 8192,
        'truncated': false,
        'error': '',
      });
      expect(export.ok, isTrue);
      expect(export.path, endsWith('.jsonl'));
      expect(export.count, 42);
      expect(export.bytes, 8192);
      expect(export.truncated, isFalse);
    });

    test('失败回执保留宿主的错误原因，且没有路径', () {
      final export = SessionExport.fromJson(const {
        'ok': false,
        'path': '',
        'count': 0,
        'bytes': 0,
        'error': '会话不存在',
      });
      expect(export.ok, isFalse);
      expect(export.path, '');
      expect(export.error, '会话不存在');
    });

    test('非 Map 退化成 unavailable 文案', () {
      final export = SessionExport.fromJson(const [1, 2, 3]);
      expect(export.ok, isFalse);
      expect(export.error, '本地组件未就绪，导不出来');
      expect(export.path, '');
    });
  });

  group('桥接缺失（测试进程没有 lunac_core.dll）', () {
    test('readSessionTrace 返回 unavailable，不抛异常', () {
      final trace = readSessionTrace(const {'id': 'sess-1'});
      expect(trace.ok, isFalse);
      expect(trace.error, '本地组件未就绪，读不了轨迹');
      expect(trace.lines, isEmpty);
    });

    test('exportSessionJsonl 返回 unavailable，不写任何文件', () {
      final export = exportSessionJsonl(const {'id': 'sess-1'});
      expect(export.ok, isFalse);
      expect(export.error, '本地组件未就绪，导不出来');
      expect(export.path, '');
      expect(export.count, 0);
    });
  });
}
