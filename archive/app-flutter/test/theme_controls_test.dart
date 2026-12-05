// 全局主题与共享 UI 基元的单测（不加载 DLL）：
// 1) `buildLunacTheme()` 的组件主题必须非空，并跟随 `LunacColors.apply()`；
// 2) `LunacButton` 四档色调 / 命中 / 禁用 / 图标不溢出；
// 3) `lunacInputDecoration()` 的石墨底 + 无描边 6px 硬角口径。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/theme.dart';
import 'package:lunac/widgets/lunac_controls.dart';

/// 取按钮最外层的 `BoxDecoration`（`AnimatedContainer` 是唯一来源）。
BoxDecoration _decorationOf(WidgetTester tester) {
  final container = tester.widget<AnimatedContainer>(
    find.byType(AnimatedContainer),
  );
  return container.decoration! as BoxDecoration;
}

Widget _host(Widget child) {
  return MaterialApp(
    theme: buildLunacTheme(),
    home: Scaffold(
      body: Center(
        child: SizedBox(width: 200, height: 60, child: Center(child: child)),
      ),
    ),
  );
}

void _noop() {}

void main() {
  // 色板是全局可变的静态字段：每个用例前后都复位，避免互相污染。
  setUp(LunacColors.reset);
  tearDown(LunacColors.reset);

  group('buildLunacTheme component themes', () {
    test('sets every component theme the panels rely on', () {
      final theme = buildLunacTheme();
      expect(theme.inputDecorationTheme, isNotNull);
      expect(theme.filledButtonTheme.style, isNotNull);
      expect(theme.elevatedButtonTheme.style, isNotNull);
      expect(theme.outlinedButtonTheme.style, isNotNull);
      expect(theme.textButtonTheme.style, isNotNull);
      expect(theme.iconButtonTheme.style, isNotNull);
      expect(theme.dialogTheme, isNotNull);
      expect(theme.popupMenuTheme, isNotNull);
      expect(theme.tooltipTheme, isNotNull);
      expect(theme.tooltipTheme.decoration, isNotNull);
      expect(theme.dividerTheme, isNotNull);
      expect(theme.scrollbarTheme, isNotNull);
      expect(theme.scrollbarTheme.thickness!.resolve(<WidgetState>{}), 4);
      expect(theme.switchTheme.trackOutlineColor, isNotNull);
      expect(theme.checkboxTheme.side, isNotNull);
      expect(theme.sliderTheme, isNotNull);
      expect(theme.chipTheme, isNotNull);
    });

    test('dark graphite geometry stays crisp, not pill shaped', () {
      final theme = buildLunacTheme();
      final dialogShape = theme.dialogTheme.shape! as RoundedRectangleBorder;
      expect(dialogShape.borderRadius, BorderRadius.circular(10));
      expect(dialogShape.side.color, LunacColors.border);
      expect(theme.dialogTheme.elevation, 0);
      expect(theme.dialogTheme.surfaceTintColor, Colors.transparent);

      final filledShape =
          theme.filledButtonTheme.style!.shape!.resolve(<WidgetState>{})!
              as RoundedRectangleBorder;
      expect(filledShape.borderRadius, BorderRadius.circular(6));

      final textShape =
          theme.textButtonTheme.style!.shape!.resolve(<WidgetState>{})!
              as RoundedRectangleBorder;
      expect(textShape.borderRadius, BorderRadius.circular(6));

      final divider = theme.dividerTheme;
      expect(divider.thickness, 1);
      expect(divider.color, LunacColors.border);

      final tooltipDecoration = theme.tooltipTheme.decoration! as BoxDecoration;
      expect(tooltipDecoration.color, LunacColors.surfaceHover);
      expect(tooltipDecoration.borderRadius, BorderRadius.circular(6));
      expect(tooltipDecoration.border, isNotNull);

      // 输入框：6px 硬角 + 无描边（只有校验出错才画语义红）。
      final input = theme.inputDecorationTheme;
      expect(input.filled, isTrue);
      for (final border in <InputBorder?>[
        input.border,
        input.enabledBorder,
        input.focusedBorder,
        input.disabledBorder,
      ]) {
        final outline = border! as OutlineInputBorder;
        expect(outline.borderRadius, BorderRadius.circular(6));
        expect(outline.borderSide, BorderSide.none);
      }
      expect(
        (input.errorBorder! as OutlineInputBorder).borderSide.color,
        LunacColors.danger,
      );
      expect(
        (input.focusedErrorBorder! as OutlineInputBorder).borderSide.color,
        LunacColors.danger,
      );
    });

    test('button tones resolve accent tint and hairline border', () {
      final theme = buildLunacTheme();
      final filled = theme.filledButtonTheme.style!;
      expect(
        filled.backgroundColor!.resolve(<WidgetState>{}),
        LunacColors.accent.withValues(alpha: 0.16),
      );
      expect(
        filled.backgroundColor!.resolve(<WidgetState>{WidgetState.hovered}),
        LunacColors.accent.withValues(alpha: 0.24),
      );
      expect(
        filled.backgroundColor!.resolve(<WidgetState>{WidgetState.disabled}),
        LunacColors.accent.withValues(alpha: 0.06),
      );
      expect(
        filled.side!.resolve(<WidgetState>{})!.color,
        LunacColors.accent.withValues(alpha: 0.45),
      );
      expect(
        filled.side!.resolve(<WidgetState>{WidgetState.disabled})!.color,
        LunacColors.border,
      );
      expect(
        filled.foregroundColor!.resolve(<WidgetState>{}),
        LunacColors.text,
      );
      expect(
        filled.foregroundColor!.resolve(<WidgetState>{WidgetState.disabled}),
        LunacColors.textMuted,
      );

      final outlined = theme.outlinedButtonTheme.style!;
      expect(
        outlined.backgroundColor!.resolve(<WidgetState>{}),
        LunacColors.surfaceHover.withValues(alpha: 0.55),
      );
      expect(
        outlined.side!.resolve(<WidgetState>{})!.color,
        LunacColors.border,
      );
      expect(
        outlined.foregroundColor!.resolve(<WidgetState>{}),
        LunacColors.textDim,
      );

      final ghostText = theme.textButtonTheme.style!;
      expect(
        ghostText.overlayColor!.resolve(<WidgetState>{WidgetState.hovered}),
        LunacColors.surfaceHover.withValues(alpha: 0.55),
      );
    });

    test('rebuilds with the palette applied at runtime', () {
      final before = buildLunacTheme();
      expect(before.inputDecorationTheme.fillColor, LunacColors.background);

      // 主题包改主色 / 底色后，重新取主题必须跟着走（现算，不缓存）。
      const themedAccent = Color(0xFF3A7BD5);
      const themedBackground = Color(0xFF101214);
      LunacColors.apply(accent: themedAccent, background: themedBackground);
      final after = buildLunacTheme();
      expect(after.inputDecorationTheme.fillColor, themedBackground);
      expect(
        after.filledButtonTheme.style!.side!.resolve(<WidgetState>{})!.color,
        themedAccent.withValues(alpha: 0.45),
      );
      expect(after.dialogTheme.backgroundColor, LunacColors.surface);
      expect(after.dividerTheme.color, LunacColors.border);

      // 复位后回到默认石墨底。
      LunacColors.reset();
      final restored = buildLunacTheme();
      expect(restored.inputDecorationTheme.fillColor, const Color(0xFF16181B));
    });
  });

  group('LunacButton', () {
    testWidgets('renders all four tones with their own tint and border', (
      tester,
    ) async {
      for (final tone in LunacButtonTone.values) {
        await tester.pumpWidget(
          _host(LunacButton(label: '动作', tone: tone, onPressed: _noop)),
        );
        await tester.pumpAndSettle();
        final decoration = _decorationOf(tester);
        expect(decoration.borderRadius, BorderRadius.circular(6));

        switch (tone) {
          case LunacButtonTone.primary:
            expect(
              decoration.color,
              LunacColors.accent.withValues(alpha: 0.16),
            );
            expect(
              decoration.border!.top.color,
              LunacColors.accent.withValues(alpha: 0.45),
            );
          case LunacButtonTone.secondary:
            expect(
              decoration.color,
              LunacColors.surfaceHover.withValues(alpha: 0.55),
            );
            expect(decoration.border!.top.color, LunacColors.border);
          case LunacButtonTone.danger:
            expect(
              decoration.color,
              LunacColors.danger.withValues(alpha: 0.14),
            );
            expect(
              decoration.border!.top.color,
              LunacColors.danger.withValues(alpha: 0.5),
            );
          case LunacButtonTone.ghost:
            expect(decoration.color, Colors.transparent);
            expect(decoration.border!.top.color, Colors.transparent);
        }
        expect(find.text('动作'), findsOneWidget);
      }
    });

    testWidgets('primary label stays grayscale, not accent coloured', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          const LunacButton(
            label: '保存',
            tone: LunacButtonTone.primary,
            onPressed: _noop,
          ),
        ),
      );
      final text = tester.widget<Text>(find.text('保存'));
      expect(text.style!.color, LunacColors.text);
    });

    testWidgets('fires onPressed when tapped', (tester) async {
      var taps = 0;
      await tester.pumpWidget(
        _host(LunacButton(label: '执行', onPressed: () => taps++)),
      );
      await tester.tap(find.byType(LunacButton));
      expect(taps, 1);
    });

    testWidgets('null onPressed renders a muted disabled state', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(const LunacButton(label: '不可用', onPressed: null)),
      );
      await tester.pumpAndSettle();
      final decoration = _decorationOf(tester);
      expect(decoration.color, Colors.transparent);
      expect(
        decoration.border!.top.color,
        LunacColors.border.withValues(alpha: 0.5),
      );
      final text = tester.widget<Text>(find.text('不可用'));
      expect(text.style!.color, LunacColors.textMuted);

      await tester.tap(find.byType(LunacButton), warnIfMissed: false);
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
    });

    testWidgets('icon + label fit without overflow in a narrow slot', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          LunacButton(
            label: '导入',
            icon: Icons.file_download_outlined,
            compact: true,
            onPressed: _noop,
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.byIcon(Icons.file_download_outlined), findsOneWidget);
      expect(find.text('导入'), findsOneWidget);
      final icon = tester.widget<Icon>(
        find.byIcon(Icons.file_download_outlined),
      );
      expect(icon.size, LunacButton.iconSize);
    });

    testWidgets('tooltip is attached only when provided', (tester) async {
      await tester.pumpWidget(
        _host(LunacButton(label: '无提示', onPressed: _noop)),
      );
      expect(find.byType(Tooltip), findsNothing);

      await tester.pumpWidget(
        _host(LunacButton(label: '有提示', tooltip: '说明', onPressed: _noop)),
      );
      expect(find.byType(Tooltip), findsOneWidget);
    });
  });

  group('lunacInputDecoration', () {
    test('recessed graphite fill with 6px borderless corners', () {
      final decoration = lunacInputDecoration(
        hintText: '搜索',
        labelText: '关键词',
      );
      expect(decoration.filled, isTrue);
      expect(decoration.isDense, isTrue);
      expect(decoration.fillColor, LunacColors.background);
      expect(decoration.hintStyle!.color, LunacColors.textMuted);
      expect(decoration.labelStyle!.color, LunacColors.textDim);
      expect(
        decoration.contentPadding,
        const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      );

      // 常态一律无描边：6px 硬角留住，边框宽度与颜色都归零。
      for (final border in <InputBorder?>[
        decoration.border,
        decoration.enabledBorder,
        decoration.focusedBorder,
        decoration.disabledBorder,
      ]) {
        final outline = border! as OutlineInputBorder;
        expect(outline.borderRadius, BorderRadius.circular(6));
        expect(outline.borderSide, BorderSide.none);
        expect(outline.borderSide.width, 0);
      }

      // 只有校验出错才出现语义红。
      final error = decoration.errorBorder! as OutlineInputBorder;
      expect(error.borderSide.color, LunacColors.danger);
      final focusedError = decoration.focusedErrorBorder! as OutlineInputBorder;
      expect(focusedError.borderSide.color, LunacColors.danger);
      expect(focusedError.borderRadius, BorderRadius.circular(6));
    });

    test('honours per-site fill and padding overrides', () {
      final decoration = lunacInputDecoration(
        fillColor: LunacColors.surface,
        contentPadding: const EdgeInsets.symmetric(horizontal: 6),
      );
      expect(decoration.fillColor, LunacColors.surface);
      expect(
        decoration.contentPadding,
        const EdgeInsets.symmetric(horizontal: 6),
      );
      // 未给 hint / label 时保持为空，不凭空造占位文案。
      expect(decoration.hintText, isNull);
      expect(decoration.labelText, isNull);
    });
  });

  group('LunacPanelHeader and LunacCard', () {
    testWidgets('header keeps the 40px class and paints the divider', (
      tester,
    ) async {
      var backs = 0;
      await tester.pumpWidget(
        MaterialApp(
          theme: buildLunacTheme(),
          home: Scaffold(
            body: Column(
              children: [
                LunacPanelHeader(
                  title: '设置',
                  subtitle: '外观',
                  onBack: () => backs++,
                  trailing: [LunacButton(label: '重置', onPressed: _noop)],
                ),
              ],
            ),
          ),
        ),
      );
      final box = tester.getSize(find.byType(LunacPanelHeader));
      expect(box.height, LunacPanelHeader.height);
      expect(find.text('设置'), findsOneWidget);
      expect(find.text('外观'), findsOneWidget);

      await tester.tap(find.text('返回'));
      expect(backs, 1);
      expect(tester.takeException(), isNull);
    });

    testWidgets('card uses surface fill and hairline border', (tester) async {
      await tester.pumpWidget(
        _host(
          const LunacCard(
            padding: EdgeInsets.all(8),
            child: Text('卡片'),
          ),
        ),
      );
      final container = tester.widget<Container>(find.byType(Container).last);
      final decoration = container.decoration! as BoxDecoration;
      expect(decoration.color, LunacColors.surface);
      expect(decoration.borderRadius, BorderRadius.circular(8));
      expect(decoration.border!.top.color, LunacColors.border);
      expect(find.text('卡片'), findsOneWidget);
    });
  });
}
