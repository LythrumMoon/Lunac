import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/folder_picker.dart';

void main() {
  test('file filters match extensions case-insensitively', () {
    const images = PathFileFilter('图片', ['png', 'jpg']);
    expect(images.allows('a.PNG'), isTrue);
    expect(images.allows(r'C:\pics\b.JpG'), isTrue);
    expect(images.allows('a.txt'), isFalse);
    expect(images.allowsAll, isFalse);
    expect(allFilesFilter.allows('a.anything'), isTrue);
    expect(allFilesFilter.allowsAll, isTrue);
  });

  test('combined filters keep order, dedupe and mark all-files', () {
    const a = PathFileFilter('A', ['png', 'jpg']);
    const b = PathFileFilter('B', ['jpg', 'webp']);
    final combined = combineFileFilters([a, b]);
    expect(combined.label, '所有支持的文件');
    expect(combined.extensions, ['png', 'jpg', 'webp']);
    expect(combineFileFilters([a]).label, 'A');
    expect(combineFileFilters([]).allowsAll, isTrue);
    expect(
      combineFileFilters([a, allFilesFilter]).allowsAll,
      isTrue,
    );
  });

  test('file size labels stay readable', () {
    expect(formatPickerFileSize(0), '0 B');
    expect(formatPickerFileSize(1023), '1023 B');
    expect(formatPickerFileSize(1024), '1.0 KB');
    expect(formatPickerFileSize(1024 * 1024), '1.0 MB');
    expect(formatPickerFileSize(1024 * 1024 * 1024), '1.0 GB');
    expect(formatPickerFileSize(-1), '');
  });

  test('extension helpers classify image and text paths', () {
    expect(pickerExtension(r'C:\a\Shot.PNG'), 'png');
    expect(pickerExtension('D:/x/y/notes.MD'), 'md');
    expect(pickerExtension(r'C:\a\noext'), '');
    expect(pickerExtension(r'C:\a\.hidden'), '');

    for (final path in [
      'a.png',
      'b.JPG',
      'c.jpeg',
      'd.webp',
      'e.gif',
      'f.bmp',
    ]) {
      expect(isPickerImage(path), isTrue, reason: path);
    }
    expect(isPickerImage('a.svg'), isFalse);
    expect(isPickerImage(r'C:\dir\pic.png\file.txt'), isFalse);

    for (final path in [
      'a.txt',
      'b.md',
      'c.json',
      'd.yaml',
      'e.yml',
      'f.toml',
      'g.log',
      'h.csv',
      'i.xml',
      'j.html',
      'k.css',
      'l.js',
      'm.ts',
      'n.dart',
      'o.rs',
      'p.py',
      'q.ps1',
      'r.sh',
      's.ini',
      't.cfg',
      'u.m3u',
      'v.m3u8',
      'w.pls',
    ]) {
      expect(isPickerText(path), isTrue, reason: path);
    }
    expect(isPickerText('a.exe'), isFalse);
    expect(isPickerText('a.png'), isFalse);
  });

  test('text preview decodes utf8, strips BOM and is bounded', () {
    expect(decodePickerTextPreview(utf8.encode('hello\nworld')), 'hello\nworld');
    expect(
      decodePickerTextPreview([
        0xEF, 0xBB, 0xBF, ...utf8.encode('bom'),
      ]),
      'bom',
    );
    expect(decodePickerTextPreview(utf8.encode('a\r\nb')), 'a\nb');
    expect(decodePickerTextPreview(const []), '');

    // 非法 UTF-8 不抛异常（替换符兜底），二进制也能安全预览。
    final binary = decodePickerTextPreview([0xFF, 0xFE, 0x00, 0x01]);
    expect(binary, isA<String>());

    // 截断：只保留 limit 字节。
    final long = utf8.encode('x' * 5000);
    expect(
      decodePickerTextPreview(long, limit: 100).length,
      100,
    );
    expect(pickerTextPreviewBytes, 2048);
  });

  test('readPickerTextPreview reads only the head of a real file', () {
    final dir = Directory.systemTemp.createTempSync('lunac-picker-preview-');
    addTearDown(() {
      if (dir.existsSync()) {
        dir.deleteSync(recursive: true);
      }
    });
    final sep = Platform.pathSeparator;
    final file = File('${dir.path}${sep}notes.md')
      ..writeAsStringSync('${'头' * 4096}尾部');
    final head = readPickerTextPreview(file.path);
    // 2048 字节的 UTF-8 中文 = 682 个字符，尾部被截掉。
    expect(head.contains('尾部'), isFalse);
    expect(head.length, lessThanOrEqualTo(683));

    expect(readPickerTextPreview('${dir.path}${sep}missing.md'), '');
  });
}
