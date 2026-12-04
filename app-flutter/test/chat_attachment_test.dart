// 附件胶囊（用户 2026-11-22 报障）：
//   · 加进来的附件要锁定成胶囊，文件名不能被当正文改掉；
//   · 光标不能落在附件文件名里（胶囊不在 TextField 内）；
//   · 移除只能走胶囊上的 ×（清得掉，正文不受牵连）。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/chat_model.dart';
import 'package:lunac/search/chat_panel.dart';

void noop() {}

Future<void> pumpPanel(WidgetTester tester, {List<String> attachments = const []}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 720,
          height: 900,
          child: ChatPanel(
            onClose: noop,
            autoStart: false,
            initialAttachments: attachments,
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

void main() {
  testWidgets('attachments are locked capsules, not editable text', (tester) async {
    chatSession.restore(
      id: 'test-attachment-capsules',
      messages: const [],
      steps: const [],
    );
    await pumpPanel(tester, attachments: const [r'C:\docs\报告.pdf']);

    // 胶囊显示文件名；输入框本身是空的（没有 `[[file:…]]` 占位符）。
    expect(find.text('报告.pdf'), findsOneWidget);
    final field = tester.widget<TextField>(find.byType(TextField).first);
    final controller = field.controller!;
    expect(controller.text, isEmpty, reason: '附件不该写进正文');
    expect(controller.text.contains('[[file:'), isFalse);

    // 打字后附件仍然在，光标位置只在用户输入的内容里。
    await tester.enterText(find.byType(TextField).first, '看看这个');
    await tester.pump();
    expect(find.text('报告.pdf'), findsOneWidget);
    expect(controller.text, '看看这个');
    expect(controller.selection.baseOffset, '看看这个'.length);
  });

  testWidgets('removing a capsule drops the attachment', (tester) async {
    chatSession.restore(
      id: 'test-attachment-remove',
      messages: const [],
      steps: const [],
    );
    await pumpPanel(tester, attachments: const [r'C:\docs\报告.pdf']);

    await tester.tap(find.byTooltip('移除附件'));
    await tester.pump();
    expect(find.text('报告.pdf'), findsNothing);
  });
}
