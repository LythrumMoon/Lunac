// 提醒中心回归（`lib/search/advisory_center.dart` + `lib/search/advisory_overlay.dart`，CMD-123）。
//
// 这一组只盯五件事：
//   * 空态：顶栏左上一行普通 `AI 助手` 文字，不长徽标；
//   * 混杂严重程度：最高档取红、总条数如实；
//   * 同 `categoryKey` 合并：合成一条、次数 +1；
//   * 静音：不弹 toast，但条目与徽标计数**不许缩水**；
//   * 问卷浮层：`1 / 2` -> `2 / 2`，忽略当前后干净地落到下一条。
//
// 所有持久化都走注入的读写函数，不碰 `lunac_core` 原生桥（测试进程里没有那个 dll）。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/search/advisory_center.dart';
import 'package:lunac/search/advisory_overlay.dart';

void noop() {}

/// 测试用控制器：不读不写真盘，toast 调短（`pump` 一次就能收尾，不留挂起定时器）。
AdvisoryCenterController newController({
  Map<String, String>? store,
  Duration toast = const Duration(milliseconds: 40),
}) {
  final bag = store ?? <String, String>{};
  return AdvisoryCenterController(
    toastDuration: toast,
    loadValue: (String key) => bag[key],
    saveValue: (String key, Object? value) => bag[key] = '$value',
  );
}

AdvisoryItem makeItem({
  required String id,
  required AdvisorySeverity severity,
  String? categoryKey,
  DateTime? createdAt,
}) => AdvisoryItem(
  id: id,
  categoryKey: categoryKey ?? id,
  severity: severity,
  title: '标题-$id',
  detail: '详情-$id',
  createdAt: createdAt ?? DateTime(2024, 1, 1, 12),
);

/// 把顶栏胶囊挂上去（含 toast 区，便于验证「静音后不弹」）。
Future<void> pumpHeader(
  WidgetTester tester,
  AdvisoryCenterController controller,
) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            AiHeaderAdvisoryButton(
              controller: controller,
              onOpenPanel: noop,
            ),
            AdvisoryToastBanner(controller: controller),
          ],
        ),
      ),
    ),
  );
  await tester.pump();
}

/// 拆树 + 把挂着的动画 / 定时器跑干净，避免测试收尾时报「还有东西没停」。
Future<void> unpump(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump(const Duration(milliseconds: 400));
}

String badgeText(WidgetTester tester) => tester
    .widget<Text>(find.byKey(const ValueKey('ai-advisory-badge-count')))
    .data!;

void main() {
  group('AdvisoryCenterController', () {
    test('空态：没有提醒时 highestSeverity 为 null', () {
      final controller = newController();
      addTearDown(controller.dispose);

      expect(controller.items, isEmpty);
      expect(controller.highestSeverity, isNull);
      expect(controller.activeToast, isNull);
    });

    test('混杂严重程度：红 > 黄 > 绿，总条数 3', () {
      final controller = newController();
      addTearDown(controller.dispose);

      controller.push(
        makeItem(id: 'g', severity: AdvisorySeverity.info, createdAt: DateTime(2024, 1, 1)),
      );
      expect(controller.highestSeverity, AdvisorySeverity.info);

      controller.push(
        makeItem(id: 'y', severity: AdvisorySeverity.warning, createdAt: DateTime(2024, 1, 2)),
      );
      expect(controller.highestSeverity, AdvisorySeverity.warning);

      controller.push(
        makeItem(id: 'r', severity: AdvisorySeverity.critical, createdAt: DateTime(2024, 1, 3)),
      );
      expect(controller.highestSeverity, AdvisorySeverity.critical);
      expect(controller.items.length, 3);

      // 排序：红的排最前，同档按时间倒序。
      expect(controller.items.first.id, 'r');
      expect(controller.countFor(AdvisorySeverity.critical), 1);
      expect(controller.countFor(AdvisorySeverity.warning), 1);
      expect(controller.countFor(AdvisorySeverity.info), 1);
    });

    test('同 categoryKey 合并：合成一条且 count == 2', () {
      final controller = newController();
      addTearDown(controller.dispose);

      controller.push(
        makeItem(
          id: 'a1',
          categoryKey: 'same',
          severity: AdvisorySeverity.warning,
          createdAt: DateTime(2024, 1, 1),
        ),
      );
      controller.push(
        makeItem(
          id: 'a2',
          categoryKey: 'same',
          severity: AdvisorySeverity.critical,
          createdAt: DateTime(2024, 1, 2),
        ),
      );

      expect(controller.items.length, 1);
      final merged = controller.items.single;
      expect(merged.count, 2);
      // 保留首条的 id / 时间，严重程度取最新那条。
      expect(merged.id, 'a1');
      expect(merged.createdAt, DateTime(2024, 1, 1));
      expect(merged.severity, AdvisorySeverity.critical);
    });
  });

  group('AiHeaderAdvisoryButton', () {
    testWidgets('空态只画一行 AI 助手，没有徽标', (WidgetTester tester) async {
      final controller = newController();
      addTearDown(controller.dispose);
      await pumpHeader(tester, controller);

      expect(find.byKey(const ValueKey('ai-advisory-plain-label')), findsOneWidget);
      expect(find.text('AI 助手'), findsOneWidget);
      expect(find.byKey(const ValueKey('ai-advisory-badge-count')), findsNothing);

      await unpump(tester);
    });

    testWidgets('静音后不弹 toast，但条目与徽标计数保留', (WidgetTester tester) async {
      final controller = newController(
        toast: const Duration(milliseconds: 400),
      );
      addTearDown(controller.dispose);
      await pumpHeader(tester, controller);

      controller.push(
        makeItem(id: 'm', categoryKey: 'mute-me', severity: AdvisorySeverity.warning),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));

      // 静音之前：toast 在，徽标显示 1。
      expect(controller.activeToast, isNotNull);
      expect(find.byKey(const ValueKey('ai-advisory-toast')), findsOneWidget);
      expect(badgeText(tester), '1');

      controller.muteCategory('mute-me');
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));

      // 静音之后：toast 走掉，但**条目还在**、徽标计数不变。
      expect(controller.activeToast, isNull);
      expect(find.byKey(const ValueKey('ai-advisory-toast')), findsNothing);
      expect(controller.items.length, 1);
      expect(controller.mutedCategories, contains('mute-me'));
      expect(badgeText(tester), '1');
      expect(find.byKey(const ValueKey('ai-advisory-plain-label')), findsNothing);

      await unpump(tester);
    });
  });

  group('AdvisoryQuestionnaireOverlay', () {
    testWidgets('1 / 2 -> 2 / 2，忽略当前后干净地落到下一条', (WidgetTester tester) async {
      final controller = newController();
      addTearDown(controller.dispose);
      var closed = 0;

      // 两条同档提醒：新的（b）排前，旧的（a）排后。
      controller.push(
        makeItem(id: 'a', severity: AdvisorySeverity.info, createdAt: DateTime(2024, 1, 1)),
      );
      controller.push(
        makeItem(id: 'b', severity: AdvisorySeverity.info, createdAt: DateTime(2024, 1, 2)),
      );

      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: AdvisoryQuestionnaireOverlay(
              controller: controller,
              onClose: () => closed++,
            ),
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 60));

      Text pager() => tester.widget<Text>(
        find.byKey(const ValueKey('ai-advisory-pager-label')),
      );

      expect(pager().data, '1 / 2');
      expect(find.text('标题-b'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('ai-advisory-pager-next')));
      await tester.pump();
      expect(pager().data, '2 / 2');
      expect(find.text('标题-a'), findsOneWidget);

      // 忽略当前（a）：条目减一，停在同一位（此时就是剩下的 b）。
      await tester.tap(find.byKey(const ValueKey('ai-advisory-questionnaire-ignore')));
      await tester.pump();
      expect(controller.items.length, 1);
      expect(controller.items.single.id, 'b');
      expect(pager().data, '1 / 1');
      expect(find.text('标题-b'), findsOneWidget);
      expect(closed, 0);

      // 再忽略一条：清空 ⇒ 浮层收起并回调 onClose。
      await tester.tap(find.byKey(const ValueKey('ai-advisory-questionnaire-ignore')));
      await tester.pump();
      expect(controller.items, isEmpty);
      expect(closed, 1);
      expect(find.byKey(const ValueKey('ai-advisory-questionnaire')), findsNothing);

      await unpump(tester);
    });
  });
}
