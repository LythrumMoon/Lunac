// 无桥接时的匹配降级口径：英文包含 + 英文子序列（拼音必须有拼音表，不瞎猜）。
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/text_match.dart';

void main() {
  test('空查询命中全部', () {
    expect(textMatchesFallback('Setting', ''), isTrue);
    expect(textMatchesFallback('Setting', '   '), isTrue);
  });

  test('英文包含 / 子序列 / 大小写', () {
    expect(textMatchesFallback('Settings', 'set'), isTrue);
    expect(textMatchesFallback('Settings', 'STG'), isTrue, reason: '子序列');
    expect(textMatchesFallback('QQ Music', 'qqm'), isTrue);
    expect(textMatchesFallback('Settings', 'gt'), isFalse, reason: '顺序不对');
    expect(textMatchesFallback('Player', 's'), isFalse, reason: '单字母不做子序列');
    expect(textMatchesFallback('Settings', 'zzz'), isFalse);
  });

  test('中文不会被英文子序列误伤', () {
    expect(textMatchesFallback('晴天', 'qt'), isFalse);
    expect(textMatchesFallback('晴天', '晴'), isTrue);
  });
}
