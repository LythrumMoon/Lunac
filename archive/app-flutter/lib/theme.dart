// v2 的主题与色板。
//
// 色值取自 docs/ui-style.md §界面 1 的默认主题（中性石墨 · 印象化）：
// surface 22,24,27 / accent #cfc8bb / text #f2f1ee / dim #c2c3c4 / muted #8b8e92。
//
// 2026-11-14 起色板是**运行时可变**的（v1 `window.__lunac_appearance` 的 Flutter 对应物）：
// 主题包的 tokens 经 [LunacColors.apply] 覆盖到这些静态字段上，[paletteRevision] 通知
// 各 FlutterEngine 重建（三处入口在 runApp 之前应用一次持久化的主题）。
//
// 注意：这些字段**不是 const** —— 任何把 `LunacColors.xxx` 当常量用的 `const`
// 表达式都会编译失败，需要去掉那一层的 `const`（颜色值本身不改）。
import 'dart:io';
import 'dart:ui' show ImageFilter;

import 'package:flutter/material.dart';

abstract final class LunacColors {
  static const Color _defaultBackground = Color(0xFF16181B);
  static const Color _defaultSurface = Color(0xFF1B1E22);
  static const Color _defaultSurfaceHover = Color(0xFF2A2D31);
  static const Color _defaultBorder = Color(0x1FFFFFFF);
  static const Color _defaultDivider = Color(0x3DCFC8BB);
  static const Color _defaultAccent = Color(0xFFCFC8BB);
  static const Color _defaultText = Color(0xFFF2F1EE);
  static const Color _defaultTextDim = Color(0xFFC2C3C4);
  static const Color _defaultTextMuted = Color(0xFF8B8E92);
  static const Color _defaultDanger = Color(0xFFE06C6C);
  static const Color _defaultWarning = Color(0xFFC6A86A);
  static const Color _defaultSuccess = Color(0xFF6FCF97);
  static const Color _defaultTerminal = Color(0xFF0B0B0C);

  /// 弹层 / 小窗的遮罩底（`forbidden.md` §17：不给业务代码留裸色值）。
  static const Color _defaultScrim = Color(0x78000000);

  /// 浮层投影的基色（只给 `BoxShadow`，不直接当底色用）。
  static const Color _defaultShadow = Color(0x6B000000);

  /// 调音页实测曲线的两条辅助色（只读图表用，不参与界面主色调）。
  static const Color _defaultChartNeutral = Color(0xFF9490B4);
  static const Color _defaultChartSuccess = Color(0xFF8FC99A);

  // ── 代码编辑器语法色（VS Code Dark+ 取色，贴合石墨底）────────────────────
  //
  // 只给 `search/code_editor.dart` 用：`forbidden.md` §17 要求 `lib/search/`
  // 内零硬编码颜色，所以词法 token 一律从这里取。
  static const Color _defaultCodeKeyword = Color(0xFFC586C0);
  static const Color _defaultCodeString = Color(0xFFCE9178);
  static const Color _defaultCodeComment = Color(0xFF6A9955);
  static const Color _defaultCodeNumber = Color(0xFFB5CEA8);
  static const Color _defaultCodeType = Color(0xFF4EC9B0);
  // VS Code Dark+ 里函数名是 #DCDCAA（灰黄），在石墨底上几乎是第二层灰 ——
  // 用户看不清「这是个可调用的东西」。改成醒目蓝 #4FC1FF（VS Code Dark+ 的变量蓝），
  // 与 `codeType` 的青绿拉开色相，和关键字紫、字符串橙也不撞。
  static const Color _defaultCodeFunction = Color(0xFF4FC1FF);
  static const Color _defaultCodePunctuation = Color(0xFFB8BCC2);
  static const Color _defaultCodeDiffAddBg = Color(0x332EA043);
  static const Color _defaultCodeDiffDelBg = Color(0x33F85149);

  /// 窗口底色（= ui-style 的 `--surface-rgb` 22,24,27）。
  static Color background = _defaultBackground;

  /// 结果区 / 卡片底（比窗口底色略亮一档）。
  static Color surface = _defaultSurface;

  /// hover / 图标底。
  static Color surfaceHover = _defaultSurfaceHover;

  /// 第三层（导航栏 / 会话树 / 侧栏）底色：比 [surface] 再深一档，
  /// 让「侧栏 -> 正文 -> 抬起的输入卡」形成 3 级高度差。
  static Color get surfaceNav =>
      _isLightPalette ? _lightSurfaceNav : _darkSurfaceNav;

  /// 抬起的交互面（输入卡 / 选中会话 / 弹层）：比 [surface] 亮一档。
  static Color get surfaceRaised =>
      _isLightPalette ? _lightSurfaceRaised : _darkSurfaceRaised;

  /// 3 级高度的固定色值（深色）。浅色主题下由 [_isLightPalette] 自动换档。
  static const Color _darkSurfaceNav = Color(0xFF141518);
  static const Color _darkSurfaceRaised = Color(0xFF222429);
  static const Color _lightSurfaceNav = Color(0xFFF0F1F4);
  static const Color _lightSurfaceRaised = Color(0xFFFFFFFF);

  /// 当前是浅色底色吗：由 [background] 的亮度判断，主题包换成亮底时
  /// [surfaceNav] / [surfaceRaised] 自动切到浅色档（现有字段口径不变）。
  static bool get _isLightPalette => background.computeLuminance() > 0.5;

  /// 描边（`--border-glass` 的 Flutter 等价物）。
  static Color border = _defaultBorder;

  /// 面板拼接处的接缝：比 [border] 更亮一档，让「搜索框 / 结果区」的分界一眼可见。
  static Color divider = _defaultDivider;

  /// 主色（`--accent-rgb` 207,200,187）。
  static Color accent = _defaultAccent;

  static Color text = _defaultText;
  static Color textDim = _defaultTextDim;
  static Color textMuted = _defaultTextMuted;
  static Color danger = _defaultDanger;

  /// 警示 / 「已停止」等中间态（v1 `--yellow` 的 Flutter 等价物）。
  static Color warning = _defaultWarning;

  /// 语义「正常 / 低占用」绿（用量条、上下文水位）。
  static Color success = _defaultSuccess;

  /// 终端底（v1 xterm 卡的 `background: #0b0b0c`）。
  static Color terminal = _defaultTerminal;

  /// 弹层遮罩（背景压暗那一层）。固定深色，不跟随主题变亮。
  static Color scrim = _defaultScrim;

  /// 浮层投影基色：用 `shadow.withValues(alpha: …)` 派生具体透明度。
  static Color shadow = _defaultShadow;

  /// 调音页「仅自身链」实测曲线的虚线色（中性紫，与合成曲线区分）。
  static Color chartNeutral = _defaultChartNeutral;

  /// 调音页「最终输出」实测曲线的点线色（绿，与合成曲线区分）。
  static Color chartSuccess = _defaultChartSuccess;

  /// 关键字（`if`/`return`/`fn`…）。
  static Color codeKeyword = _defaultCodeKeyword;

  /// 字符串 / 字符字面量。
  static Color codeString = _defaultCodeString;

  /// 注释。
  static Color codeComment = _defaultCodeComment;

  /// 数字字面量。
  static Color codeNumber = _defaultCodeNumber;

  /// 类型 / 类名 / 标签名。
  static Color codeType = _defaultCodeType;

  /// 函数名 / 属性名。
  static Color codeFunction = _defaultCodeFunction;

  /// 标点 / 括号。
  static Color codePunctuation = _defaultCodePunctuation;

  /// Diff 新增行的叠底（低透明度语义绿）。
  static Color codeDiffAddBg = _defaultCodeDiffAddBg;

  /// Diff 删除行的叠底（低透明度语义红）。
  static Color codeDiffDelBg = _defaultCodeDiffDelBg;

  /// 色板版本号：主题切换后自增，`main.dart` 的根组件据此重建。
  static final ValueNotifier<int> paletteRevision = ValueNotifier<int>(0);

  /// 覆盖色板（只覆盖非空项；null = 保持当前值）。改完通知根组件重建。
  ///
  /// [accent] 同时用于派生 `divider`：主题只给了主色时，接缝也要跟着走，否则
  /// 换主题后分隔线还是旧的米色。
  static void apply({
    Color? background,
    Color? surface,
    Color? surfaceHover,
    Color? border,
    Color? divider,
    Color? accent,
    Color? text,
    Color? textDim,
    Color? textMuted,
    Color? danger,
    Color? warning,
    Color? terminal,
  }) {
    if (background != null) {
      LunacColors.background = background;
    }
    if (surface != null) {
      LunacColors.surface = surface;
    }
    if (surfaceHover != null) {
      LunacColors.surfaceHover = surfaceHover;
    }
    if (border != null) {
      LunacColors.border = border;
    }
    if (divider != null) {
      LunacColors.divider = divider;
    }
    if (accent != null) {
      LunacColors.accent = accent;
      LunacColors.divider = accent.withValues(alpha: 0.24);
    }
    if (text != null) {
      LunacColors.text = text;
    }
    if (textDim != null) {
      LunacColors.textDim = textDim;
    }
    if (textMuted != null) {
      LunacColors.textMuted = textMuted;
    }
    if (danger != null) {
      LunacColors.danger = danger;
    }
    if (warning != null) {
      LunacColors.warning = warning;
    }
    if (terminal != null) {
      LunacColors.terminal = terminal;
    }
    paletteRevision.value++;
  }

  /// 恢复默认色板（v1「恢复默认主题」）。
  static void reset() {
    background = _defaultBackground;
    surface = _defaultSurface;
    surfaceHover = _defaultSurfaceHover;
    border = _defaultBorder;
    divider = _defaultDivider;
    accent = _defaultAccent;
    text = _defaultText;
    textDim = _defaultTextDim;
    textMuted = _defaultTextMuted;
    danger = _defaultDanger;
    warning = _defaultWarning;
    success = _defaultSuccess;
    terminal = _defaultTerminal;
    scrim = _defaultScrim;
    shadow = _defaultShadow;
    chartNeutral = _defaultChartNeutral;
    chartSuccess = _defaultChartSuccess;
    codeKeyword = _defaultCodeKeyword;
    codeString = _defaultCodeString;
    codeComment = _defaultCodeComment;
    codeNumber = _defaultCodeNumber;
    codeType = _defaultCodeType;
    codeFunction = _defaultCodeFunction;
    codePunctuation = _defaultCodePunctuation;
    codeDiffAddBg = _defaultCodeDiffAddBg;
    codeDiffDelBg = _defaultCodeDiffDelBg;
    paletteRevision.value++;
  }
}

/// 无描边的输入框边：6px 硬角 + [BorderSide.none]。
///
/// 输入框靠「内凹石墨底」定位自己，不再画一圈 1px 描边（2026-11-24 用户口径）。
/// `theme.dart` 的全局 `inputDecorationTheme` 与 `widgets/lunac_controls.dart` 的
/// [lunacInputDecoration] 共用这一个函数，两处口径不会再分叉。
OutlineInputBorder borderlessInputBorder(BorderRadius borderRadius) {
  return OutlineInputBorder(
    borderRadius: borderRadius,
    borderSide: BorderSide.none,
  );
}

/// 全局主题：Material 3 + 单一深色（跟随 [LunacColors] 的当前值）。
///
/// 每次调用都从 [LunacColors] 的**当前**值现算组件主题，所以主题包切换
/// （[LunacColors.apply]）后重建 `MaterialApp` 即生效。数值口径见
/// `docs/ui-style.md` §界面 2（按钮）与 §界面 3（圆角 / 间距 / 边框）：
/// 6-8px 硬角、1px 发丝描边、石墨底 + 香槟银强调色，语义色只用于状态 / 危险。
ThemeData buildLunacTheme() {
  final scheme = ColorScheme.dark(
    primary: LunacColors.accent,
    onPrimary: LunacColors.background,
    surface: LunacColors.surface,
    onSurface: LunacColors.text,
    error: LunacColors.danger,
    onError: LunacColors.background,
  );
  final base = ThemeData(useMaterial3: true, colorScheme: scheme);
  final radius6 = BorderRadius.circular(6);
  final radius8 = BorderRadius.circular(8);
  final hairline = BorderSide(color: LunacColors.border);
  final buttonShape = RoundedRectangleBorder(borderRadius: radius6);
  final buttonTextStyle = TextStyle(
    fontSize: 12,
    fontWeight: FontWeight.w500,
  );

  return base.copyWith(
    scaffoldBackgroundColor: LunacColors.background,
    textSelectionTheme: TextSelectionThemeData(
      cursorColor: LunacColors.accent,
      // 0.2 在深色玻璃底上几乎看不见（用户 2026-11-21 报障）；0.38 既可见又不遮字。
      // CMD-064：0.45 —— 选区既要压在普通正文上，也要压在行内代码的半透明底与
      // 代码块（`LunacColors.terminal`）的深底上；0.38 在这两处几乎分辨不出来。
      selectionColor: LunacColors.accent.withValues(alpha: 0.45),
      selectionHandleColor: LunacColors.accent,
    ),
    snackBarTheme: SnackBarThemeData(
      backgroundColor: LunacColors.surfaceHover,
      contentTextStyle: TextStyle(color: LunacColors.text, fontSize: 13),
      behavior: SnackBarBehavior.floating,
      elevation: 0,
      shape: RoundedRectangleBorder(
        borderRadius: radius8,
        side: hairline,
      ),
    ),
    // 文本框：**无描边**（2026-11-24 用户口径：一圈描边只是视觉噪音），只留
    // 内凹石墨底 + 6px 硬角；聚焦靠光标 / 选区强调，只有校验出错才画语义红。
    inputDecorationTheme: InputDecorationThemeData(
      isDense: true,
      filled: true,
      fillColor: LunacColors.background,
      contentPadding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      hintStyle: TextStyle(color: LunacColors.textMuted, fontSize: 12),
      labelStyle: TextStyle(color: LunacColors.textDim, fontSize: 12),
      border: borderlessInputBorder(radius6),
      enabledBorder: borderlessInputBorder(radius6),
      focusedBorder: borderlessInputBorder(radius6),
      disabledBorder: borderlessInputBorder(radius6),
      errorBorder: OutlineInputBorder(
        borderRadius: radius6,
        borderSide: BorderSide(color: LunacColors.danger),
      ),
      focusedErrorBorder: OutlineInputBorder(
        borderRadius: radius6,
        borderSide: BorderSide(color: LunacColors.danger),
      ),
    ),
    // 动作按钮：强调色底色蒙版 + 发丝描边 + 灰阶文字（§界面 2）。
    filledButtonTheme: FilledButtonThemeData(
      style: ButtonStyle(
        elevation: const WidgetStatePropertyAll<double>(0),
        shape: WidgetStatePropertyAll<OutlinedBorder>(buttonShape),
        padding: const WidgetStatePropertyAll<EdgeInsetsGeometry>(
          EdgeInsets.symmetric(horizontal: 12, vertical: 6),
        ),
        minimumSize: const WidgetStatePropertyAll<Size>(Size(0, 30)),
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        textStyle: WidgetStatePropertyAll<TextStyle>(buttonTextStyle),
        backgroundColor: WidgetStateProperty.resolveWith<Color>((states) {
          if (states.contains(WidgetState.disabled)) {
            return LunacColors.accent.withValues(alpha: 0.06);
          }
          if (states.contains(WidgetState.hovered) ||
              states.contains(WidgetState.pressed)) {
            return LunacColors.accent.withValues(alpha: 0.24);
          }
          return LunacColors.accent.withValues(alpha: 0.16);
        }),
        foregroundColor: WidgetStateProperty.resolveWith<Color>((states) {
          return states.contains(WidgetState.disabled)
              ? LunacColors.textMuted
              : LunacColors.text;
        }),
        side: WidgetStateProperty.resolveWith<BorderSide>((states) {
          return states.contains(WidgetState.disabled)
              ? hairline
              : BorderSide(
                  color: LunacColors.accent.withValues(alpha: 0.45),
                );
        }),
      ),
    ),
    // M3 的 elevated 一律压平：不投影、不用胶囊，和 filled 同一套硬角。
    elevatedButtonTheme: ElevatedButtonThemeData(
      style: ButtonStyle(
        elevation: const WidgetStatePropertyAll<double>(0),
        shadowColor: const WidgetStatePropertyAll<Color>(Colors.transparent),
        shape: WidgetStatePropertyAll<OutlinedBorder>(buttonShape),
        padding: const WidgetStatePropertyAll<EdgeInsetsGeometry>(
          EdgeInsets.symmetric(horizontal: 12, vertical: 6),
        ),
        minimumSize: const WidgetStatePropertyAll<Size>(Size(0, 30)),
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        textStyle: WidgetStatePropertyAll<TextStyle>(buttonTextStyle),
        backgroundColor: WidgetStateProperty.resolveWith<Color>((states) {
          if (states.contains(WidgetState.disabled)) {
            return LunacColors.accent.withValues(alpha: 0.06);
          }
          if (states.contains(WidgetState.hovered) ||
              states.contains(WidgetState.pressed)) {
            return LunacColors.accent.withValues(alpha: 0.24);
          }
          return LunacColors.accent.withValues(alpha: 0.16);
        }),
        foregroundColor: WidgetStateProperty.resolveWith<Color>((states) {
          return states.contains(WidgetState.disabled)
              ? LunacColors.textMuted
              : LunacColors.text;
        }),
        side: WidgetStateProperty.resolveWith<BorderSide>((states) {
          return states.contains(WidgetState.disabled)
              ? hairline
              : BorderSide(
                  color: LunacColors.accent.withValues(alpha: 0.45),
                );
        }),
      ),
    ),
    // 中性按钮：石墨 hover 底 + 发丝描边（hover 才亮强调色）。
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: ButtonStyle(
        elevation: const WidgetStatePropertyAll<double>(0),
        shape: WidgetStatePropertyAll<OutlinedBorder>(buttonShape),
        padding: const WidgetStatePropertyAll<EdgeInsetsGeometry>(
          EdgeInsets.symmetric(horizontal: 10, vertical: 6),
        ),
        minimumSize: const WidgetStatePropertyAll<Size>(Size(0, 30)),
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        textStyle: WidgetStatePropertyAll<TextStyle>(buttonTextStyle),
        backgroundColor: WidgetStateProperty.resolveWith<Color>((states) {
          if (states.contains(WidgetState.disabled)) {
            return Colors.transparent;
          }
          if (states.contains(WidgetState.hovered) ||
              states.contains(WidgetState.pressed)) {
            return LunacColors.surfaceHover.withValues(alpha: 0.85);
          }
          return LunacColors.surfaceHover.withValues(alpha: 0.55);
        }),
        foregroundColor: WidgetStateProperty.resolveWith<Color>((states) {
          if (states.contains(WidgetState.disabled)) {
            return LunacColors.textMuted;
          }
          return states.contains(WidgetState.hovered)
              ? LunacColors.text
              : LunacColors.textDim;
        }),
        side: WidgetStateProperty.resolveWith<BorderSide>((states) {
          if (states.contains(WidgetState.disabled)) {
            return BorderSide(
              color: LunacColors.border.withValues(alpha: 0.5),
            );
          }
          return states.contains(WidgetState.hovered) ||
                  states.contains(WidgetState.pressed)
              ? BorderSide(color: LunacColors.accent.withValues(alpha: 0.5))
              : hairline;
        }),
      ),
    ),
    // 文案按钮：无底色，只有 hover 一层淡石墨蒙版。
    textButtonTheme: TextButtonThemeData(
      style: ButtonStyle(
        elevation: const WidgetStatePropertyAll<double>(0),
        shape: WidgetStatePropertyAll<OutlinedBorder>(buttonShape),
        padding: const WidgetStatePropertyAll<EdgeInsetsGeometry>(
          EdgeInsets.symmetric(horizontal: 10, vertical: 6),
        ),
        minimumSize: const WidgetStatePropertyAll<Size>(Size(0, 28)),
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        textStyle: WidgetStatePropertyAll<TextStyle>(buttonTextStyle),
        foregroundColor: WidgetStateProperty.resolveWith<Color>((states) {
          if (states.contains(WidgetState.disabled)) {
            return LunacColors.textMuted;
          }
          return states.contains(WidgetState.hovered)
              ? LunacColors.text
              : LunacColors.textDim;
        }),
        overlayColor: WidgetStateProperty.resolveWith<Color>((states) {
          if (states.contains(WidgetState.hovered) ||
              states.contains(WidgetState.pressed)) {
            return LunacColors.surfaceHover.withValues(alpha: 0.55);
          }
          return Colors.transparent;
        }),
      ),
    ),
    iconButtonTheme: IconButtonThemeData(
      style: ButtonStyle(
        shape: WidgetStatePropertyAll<OutlinedBorder>(buttonShape),
        foregroundColor: WidgetStatePropertyAll<Color>(LunacColors.textDim),
        overlayColor: WidgetStateProperty.resolveWith<Color>((states) {
          if (states.contains(WidgetState.hovered) ||
              states.contains(WidgetState.pressed)) {
            return LunacColors.surfaceHover.withValues(alpha: 0.65);
          }
          return Colors.transparent;
        }),
        visualDensity: VisualDensity.compact,
      ),
    ),
    // 弹窗：石墨底 + 10px 硬角 + 发丝描边，不要 M3 的浮起 / 染色。
    dialogTheme: DialogThemeData(
      backgroundColor: LunacColors.surface,
      surfaceTintColor: Colors.transparent,
      elevation: 0,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(10),
        side: hairline,
      ),
      titleTextStyle: TextStyle(
        color: LunacColors.text,
        fontSize: 14,
        fontWeight: FontWeight.w600,
      ),
      contentTextStyle: TextStyle(
        color: LunacColors.textDim,
        fontSize: 12.5,
        height: 1.45,
      ),
    ),
    popupMenuTheme: PopupMenuThemeData(
      color: LunacColors.surfaceHover,
      surfaceTintColor: Colors.transparent,
      elevation: 4,
      shape: RoundedRectangleBorder(
        borderRadius: radius8,
        side: hairline,
      ),
      textStyle: TextStyle(color: LunacColors.text, fontSize: 12),
    ),
    // 提示气泡：深石墨底（不是浅色），发丝描边，6px 硬角。
    tooltipTheme: TooltipThemeData(
      waitDuration: const Duration(milliseconds: 500),
      decoration: BoxDecoration(
        color: LunacColors.surfaceHover,
        borderRadius: radius6,
        border: Border.all(color: LunacColors.border),
      ),
      textStyle: TextStyle(color: LunacColors.text, fontSize: 11.5),
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 5),
    ),
    dividerTheme: DividerThemeData(
      color: LunacColors.border,
      thickness: 1,
      space: 1,
    ),
    // 统一细滚动条（对应 v1 的全局 `::-webkit-scrollbar` 规则）。
    scrollbarTheme: ScrollbarThemeData(
      thickness: const WidgetStatePropertyAll<double>(4),
      radius: const Radius.circular(2),
      thumbColor: WidgetStateProperty.resolveWith<Color>((states) {
        final base = states.contains(WidgetState.disabled) ? 0.10 : 0.18;
        final alpha = states.contains(WidgetState.hovered) ||
                states.contains(WidgetState.dragged)
            ? 0.32
            : base;
        return LunacColors.text.withValues(alpha: alpha);
      }),
      trackBorderColor: const WidgetStatePropertyAll<Color>(Colors.transparent),
    ),
    switchTheme: SwitchThemeData(
      thumbColor: WidgetStateProperty.resolveWith<Color>((states) {
        if (states.contains(WidgetState.disabled)) {
          return LunacColors.textMuted;
        }
        return states.contains(WidgetState.selected)
            ? LunacColors.accent
            : LunacColors.textDim;
      }),
      trackColor: WidgetStateProperty.resolveWith<Color>((states) {
        if (states.contains(WidgetState.disabled)) {
          return LunacColors.surface;
        }
        return states.contains(WidgetState.selected)
            ? LunacColors.accent.withValues(alpha: 0.24)
            : LunacColors.background;
      }),
      trackOutlineColor: WidgetStateProperty.resolveWith<Color>((states) {
        return states.contains(WidgetState.selected)
            ? LunacColors.accent.withValues(alpha: 0.5)
            : LunacColors.border;
      }),
      materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
    ),
    checkboxTheme: CheckboxThemeData(
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(4)),
      side: WidgetStateBorderSide.resolveWith((states) {
        return states.contains(WidgetState.selected)
            ? BorderSide(color: LunacColors.accent.withValues(alpha: 0.5))
            : hairline;
      }),
      fillColor: WidgetStateProperty.resolveWith<Color>((states) {
        if (states.contains(WidgetState.disabled)) {
          return LunacColors.surface;
        }
        return states.contains(WidgetState.selected)
            ? LunacColors.accent.withValues(alpha: 0.24)
            : Colors.transparent;
      }),
      checkColor: WidgetStatePropertyAll<Color>(LunacColors.text),
      overlayColor: WidgetStateProperty.resolveWith<Color>((states) {
        if (states.contains(WidgetState.hovered) ||
            states.contains(WidgetState.pressed)) {
          return LunacColors.surfaceHover.withValues(alpha: 0.55);
        }
        return Colors.transparent;
      }),
      materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
      visualDensity: VisualDensity.compact,
    ),
    sliderTheme: SliderThemeData(
      trackHeight: 3,
      activeTrackColor: LunacColors.accent,
      inactiveTrackColor: LunacColors.border,
      thumbColor: LunacColors.accent,
      overlayColor: LunacColors.accent.withValues(alpha: 0.16),
      valueIndicatorColor: LunacColors.surfaceHover,
      activeTickMarkColor: LunacColors.background,
      inactiveTickMarkColor: LunacColors.textMuted,
      disabledActiveTrackColor: LunacColors.textMuted.withValues(alpha: 0.4),
      disabledInactiveTrackColor: LunacColors.border.withValues(alpha: 0.5),
      disabledThumbColor: LunacColors.textMuted,
    ),
    chipTheme: base.chipTheme.copyWith(
      backgroundColor: LunacColors.surfaceHover.withValues(alpha: 0.55),
      selectedColor: LunacColors.accent.withValues(alpha: 0.18),
      disabledColor: LunacColors.surface,
      surfaceTintColor: Colors.transparent,
      checkmarkColor: LunacColors.text,
      deleteIconColor: LunacColors.textMuted,
      labelStyle: TextStyle(color: LunacColors.textDim, fontSize: 12),
      secondaryLabelStyle: TextStyle(color: LunacColors.text, fontSize: 12),
      side: hairline,
      shape: RoundedRectangleBorder(borderRadius: radius6),
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
      labelPadding: const EdgeInsets.symmetric(horizontal: 2),
      elevation: 0,
      pressElevation: 0,
      showCheckmark: true,
    ),
  );
}

/// 自定义背景图（v1 的 `--bg-image` 三层叠加：图片 + 模糊 + 饱和度 + 反光）。
///
/// 参数刻意用基础类型而不是 `AppearanceConfig`：`platform/appearance.dart` 已经
/// 依赖本文件（色板），这里再反向引用会形成循环。
///
/// 2026-11-21（用户口径）：背景图**只铺在搜索结果区 / AI 对话面板内部**，不再铺整窗
/// （整窗透明区域会把图露在最底层，看起来像单独一层）。面板用 [AppearanceBackdropImage]
/// 在自身裁剪区内铺底，位置与圆角由面板容器决定。
class AppearanceBackdrop extends StatelessWidget {
  const AppearanceBackdrop({
    super.key,
    required this.imagePath,
    required this.blur,
    required this.saturate,
    required this.opacity,
    required this.sheen,
    required this.child,
  });

  final String? imagePath;
  final double blur;
  final double saturate;
  final double opacity;
  final double sheen;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    if (imagePath == null || imagePath!.isEmpty || opacity <= 0) {
      return child;
    }
    return Stack(
      fit: StackFit.expand,
      children: [
        AppearanceBackdropImage(
          imagePath: imagePath,
          blur: blur,
          saturate: saturate,
          opacity: opacity,
          sheen: sheen,
        ),
        child,
      ],
    );
  }
}

/// 只画背景图本身（无子组件）：面板把它放在内容下方即可。
///
/// 没有图片 / 透明度为 0 ⇒ [SizedBox.shrink]（调用方的 Stack 不需要额外判断）。
class AppearanceBackdropImage extends StatelessWidget {
  const AppearanceBackdropImage({
    super.key,
    required this.imagePath,
    required this.blur,
    required this.saturate,
    required this.opacity,
    required this.sheen,
  });

  final String? imagePath;
  final double blur;
  final double saturate;
  final double opacity;
  final double sheen;

  @override
  Widget build(BuildContext context) {
    final path = imagePath;
    if (path == null || path.isEmpty || opacity <= 0) {
      return const SizedBox.shrink();
    }
    Widget image = Image.file(
      File(path),
      fit: BoxFit.cover,
      gaplessPlayback: true,
      errorBuilder: (context, error, stackTrace) => const SizedBox.shrink(),
    );
    final sat = saturate.clamp(0.0, 200.0) / 100.0;
    if (sat != 1) {
      image = ColorFiltered(
        colorFilter: ColorFilter.matrix(_saturationMatrix(sat)),
        child: image,
      );
    }
    final sigma = blur.clamp(0.0, 40.0);
    if (sigma > 0) {
      image = ImageFiltered(
        imageFilter: ImageFilter.blur(sigmaX: sigma, sigmaY: sigma),
        child: image,
      );
    }
    image = Opacity(opacity: opacity.clamp(0.0, 1.0), child: image);
    return Stack(
      fit: StackFit.expand,
      children: [
        // CMD-043：模糊滤镜（`ImageFiltered`）每帧重算是面板里最贵的绘制之一。
        // 包一层 `RepaintBoundary` 之后，光标闪烁 / 打字 / 流式输出都只重绘
        // 它们自己那一层，背景图与滤镜的绘制结果直接复用上一层缓存。
        RepaintBoundary(child: image),
        // 「反光」：顶部一层很淡的白光（v1 `--glass-sheen-alpha` = sheen × 0.22）。
        if (sheen > 0)
          IgnorePointer(
            child: DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [
                    Colors.white.withValues(
                      alpha: sheen.clamp(0.0, 1.0) * 0.22,
                    ),
                    Colors.transparent,
                  ],
                  stops: const [0, 0.35],
                ),
              ),
            ),
          ),
      ],
    );
  }
}

/// 饱和度矩阵（0 = 灰度，1 = 原色，>1 = 加饱和；v1 `--bg-saturate` 0–200%）。
List<double> _saturationMatrix(double value) {
  const lumR = 0.2126;
  const lumG = 0.7152;
  const lumB = 0.0722;
  final invert = 1 - value;
  return [
    lumR * invert + value, lumG * invert, lumB * invert, 0, 0, //
    lumR * invert, lumG * invert + value, lumB * invert, 0, 0,
    lumR * invert, lumG * invert, lumB * invert + value, 0, 0,
    0, 0, 0, 1, 0,
  ];
}
