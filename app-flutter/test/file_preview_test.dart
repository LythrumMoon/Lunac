// 详细搜索预览区要的文件元信息（纯 Dart + dart:io，不碰 FFI）。
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/file_preview.dart';

void main() {
  test('formatBytes keeps one decimal and switches units', () {
    expect(formatBytes(0), '0 B');
    expect(formatBytes(1023), '1023 B');
    expect(formatBytes(1024), '1.0 KB');
    expect(formatBytes(1536), '1.5 KB');
    expect(formatBytes(1024 * 1024 * 3 ~/ 2), '1.5 MB');
    expect(formatBytes(1024 * 1024 * 1024 * 200), '200 GB');
  });

  test('formatModified pads to yyyy-MM-dd HH:mm', () {
    expect(formatModified(DateTime(2026, 1, 2, 3, 4)), '2026-01-02 03:04');
    expect(formatModified(null), '—');
  });

  test('readFilePreview reads a real temp file', () {
    final dir = Directory.systemTemp.createTempSync('lunac-preview-');
    addTearDown(() {
      if (dir.existsSync()) {
        dir.deleteSync(recursive: true);
      }
    });
    final file = File('${dir.path}${Platform.pathSeparator}shot.PNG')
      ..writeAsBytesSync(List.filled(2048, 0));

    final info = readFilePreview(file.path);
    expect(info, isNotNull);
    expect(info!.name, 'shot.PNG');
    expect(info.isDirectory, isFalse);
    expect(info.sizeBytes, 2048);
    expect(info.isImage, isTrue);
    expect(info.kindLabel, 'PNG 图片');
    expect(info.modified, isNotNull);
  });

  test('directories report folder label and zero size', () {
    final dir = Directory.systemTemp.createTempSync('lunac-preview-dir-');
    addTearDown(() {
      if (dir.existsSync()) {
        dir.deleteSync(recursive: true);
      }
    });
    final info = readFilePreview(dir.path);
    expect(info, isNotNull);
    expect(info!.isDirectory, isTrue);
    expect(info.sizeBytes, 0);
    expect(info.kindLabel, '文件夹');
    expect(info.isImage, isFalse);
  });

  test('missing path returns null instead of throwing', () {
    expect(readFilePreview(''), isNull);
    expect(readFilePreview('Z:\\definitely\\missing\\file.txt'), isNull);
  });

  // ── CMD-027 P1-2 / #62 ──────────────────────────────────────────────

  test('readFilePreviewAsync returns the same info as the sync path', () async {
    final dir = Directory.systemTemp.createTempSync('lunac-preview-async-');
    addTearDown(() {
      if (dir.existsSync()) {
        dir.deleteSync(recursive: true);
      }
    });
    final file = File('${dir.path}${Platform.pathSeparator}notes.txt')
      ..writeAsBytesSync(List.filled(3072, 0));

    final sync = readFilePreview(file.path);
    final async = await readFilePreviewAsync(file.path);
    expect(async, isNotNull);
    expect(async!.name, sync!.name);
    expect(async.sizeBytes, sync.sizeBytes);
    expect(async.isDirectory, sync.isDirectory);
    expect(async.modified, sync.modified);
    // 不存在 / 空串一律 null，异步版也不抛。
    expect(await readFilePreviewAsync(''), isNull);
    expect(await readFilePreviewAsync('Z:\\definitely\\missing\\f.txt'), isNull);
  });

  test('formatByteSize is the single implementation (#62)', () {
    // plugin_market / folder_picker / sandbox_panel 都转调这一个函数。
    expect(formatByteSize(0), '0 B');
    expect(formatByteSize(1023), '1023 B');
    expect(formatByteSize(1024), '1.0 KB');
    expect(formatByteSize(1536), '1.5 KB');
    expect(formatByteSize(1024 * 1024), '1.0 MB');
    // 三位数以上不带小数。
    expect(formatByteSize(200 * 1024 * 1024), '200 MB');
    expect(formatByteSize(1024 * 1024 * 1024 * 2), '2.0 GB');
    // 负数按场景给兜底串：预览区给「—」，文件列表给空串。
    expect(formatByteSize(-1), byteSizePlaceholder);
    expect(formatByteSize(-1), '—');
    expect(formatByteSize(-1, placeholder: ''), isEmpty);
  });
}
