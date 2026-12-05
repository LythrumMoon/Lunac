part of '../settings_panel.dart';

// ── CMD-125A1：WCAG ≥ 4.5:1 对比度守卫 ────────────────────────────────

/// 两个颜色的 WCAG 2.1 对比度，`(L1 + 0.05) / (L2 + 0.05)`，取值 1…21。
///
/// [Color.computeLuminance] 已经是 sRGB 相对亮度，亮的一侧恒做分子。
double wcagContrastRatio(Color a, Color b) {
  final la = a.computeLuminance();
  final lb = b.computeLuminance();
  final lighter = la > lb ? la : lb;
  final darker = la > lb ? lb : la;
  return (lighter + 0.05) / (darker + 0.05);
}

/// 「一定读得清」的两档文字色：深底配亮字、亮底配深字。
const Color _wcagDarkText = Color(0xFF141418);
const Color _wcagBrightText = Color(0xFFF2F4F8);

/// AA 正文门槛（WCAG 2.1）。
const double _wcagAaRatio = 4.5;

/// 期望文字色在 [bg] 上读不清（< 4.5:1）时，换成该底色上可读的那一档。
///
/// 达标就原样返回 [desiredText]，用户选的颜色不会被悄悄换掉。
Color ensureReadableTextColor(Color bg, Color desiredText) {
  if (wcagContrastRatio(bg, desiredText) >= _wcagAaRatio) {
    return desiredText;
  }
  final dark = wcagContrastRatio(bg, _wcagDarkText);
  final bright = wcagContrastRatio(bg, _wcagBrightText);
  return dark >= bright ? _wcagDarkText : _wcagBrightText;
}

/// 「文字明度」的渲染口径，与 `platform/appearance.dart` 的 `_shiftLightness` 同式。
Color _shiftedLightness(Color color, double amount) {
  final hsl = HSLColor.fromColor(color);
  return hsl
      .withLightness((hsl.lightness + amount / 200).clamp(0.0, 1.0))
      .toColor();
}

/// 「风格」分区：主题包 / 背景图 / 四组取色器 / 调色板预设。
extension _SettingsAppearancePane on _SettingsPanelState {
  /// 「风格 → 背景」：背景图来源 + 「自定义」四个滑块（v1 `buildAppearancePane` 第一段）。
  ///
  /// 背景图保存的是**盘上绝对路径**（v1 存 `convertFileSrc` 后的 asset URL）；
  /// 由搜索结果区 / AI 对话面板内部的 [AppearanceBackdropImage] 负责画（不再铺整窗）。
  List<Widget> _buildBackgroundRows() {
    final rows = <Widget>[];
    final path = _appearance.bgImage;
    final hasImage = path != null && path.isNotEmpty;
    final locked = _appearance.themeId != 'default';

    rows.add(
      Row(
        children: [
          _label('背景图片'),
          const Spacer(),
          Text(
            hasImage ? '已设置' : '未设置',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
          const SizedBox(width: 8),
          _settingsButton('选择图片', locked ? null : _pickBackground),
          const SizedBox(width: 6),
          _settingsButton(
            _bgPanelOpen ? '自定义 ▴' : '自定义 ▾',
            () => _updateUi(() => _bgPanelOpen = !_bgPanelOpen),
          ),
          const SizedBox(width: 6),
          _settingsButton('清除', hasImage ? _clearBackground : null),
        ],
      ),
    );

    if (_bgPanelOpen) {
      rows.add(
        _appearanceSliderRow(
          '毛玻璃化',
          _appearance.bgBlur,
          0,
          40,
          display: '${_appearance.bgBlur.round()}px',
          onChanged: (value) =>
              _previewAppearance(_appearance.copyWith(bgBlur: value)),
          onEnd: (value) => _persistAppearance({'bgBlur': value}),
        ),
      );
      rows.add(
        _appearanceSliderRow(
          '饱和度',
          _appearance.bgSaturate,
          0,
          200,
          display: '${_appearance.bgSaturate.round()}%',
          onChanged: (value) =>
              _previewAppearance(_appearance.copyWith(bgSaturate: value)),
          onEnd: (value) => _persistAppearance({'bgSaturate': value}),
        ),
      );
      rows.add(
        _appearanceSliderRow(
          '背景透明度',
          _appearance.bgOpacity,
          0,
          1,
          onChanged: (value) =>
              _previewAppearance(_appearance.copyWith(bgOpacity: value)),
          onEnd: (value) => _persistAppearance({'bgOpacity': value}),
        ),
      );
      rows.add(
        _appearanceSliderRow(
          '反光',
          _appearance.sheen,
          0,
          1,
          onChanged: (value) =>
              _previewAppearance(_appearance.copyWith(sheen: value)),
          onEnd: (value) => _persistAppearance({'sheen': value}),
        ),
      );
    }
    return rows;
  }

  /// 「风格 → 主题颜色」：恢复默认主题开关 + 四组「自定义 ▾」面板（v1 同序）。
  ///
  /// 配色只在「默认主题 + 未恢复默认」时可调；四条透明度滑块**不受锁定管辖**
  /// （v1 2026-10-18 裁定：透明度不是配色）。
  List<Widget> _buildColorRows() {
    final rows = <Widget>[];
    final locked = _appearance.themeId != 'default' || _appearance.tintBase;

    // CMD-125A1：先给一张实时小预览卡，用户改色时立刻看见「字还读不读得清」。
    rows.add(_contrastPreviewCard());

    rows.add(
      Row(
        children: [
          _label('恢复默认主题'),
          const Spacer(),
          _V1Toggle(value: _appearance.tintBase, onChanged: _setTintBase),
        ],
      ),
    );
    if (_appearance.tintBase) {
      rows.add(_hint('配色已锁定，透明度仍可调。'));
    } else if (_appearance.themeId != 'default') {
      rows.add(_hint('主题已锁定配色与背景图，切回「默认」才能自定义。'));
    }

    // ① 底色：取色 + 底色透明度 + 饱和度 / 明度。
    rows.add(
      _customPanelRow(
        '底色',
        '底色自定义',
        _basePanelOpen,
        () => _updateUi(() => _basePanelOpen = !_basePanelOpen),
      ),
    );
    if (_basePanelOpen) {
      rows.add(
        _appearanceColorRow('底色', 'baseColor', _baseColor, enabled: !locked),
      );
      rows.add(
        _appearanceSliderRow(
          '底色透明度',
          _appearance.surfaceAlpha,
          0.3,
          1,
          onChanged: (value) =>
              _previewAppearance(_appearance.copyWith(surfaceAlpha: value)),
          onEnd: (value) => _persistAppearance({'surfaceAlpha': value}),
        ),
      );
      rows.add(_colorAxisRow('底色饱和度', 'baseColor', true, enabled: !locked));
      rows.add(_colorAxisRow('底色明度', 'baseColor', false, enabled: !locked));
    }

    // ② 按钮：线条（取色 + 透明度 + 饱和 / 明度）+ 背景（同）。
    rows.add(
      _customPanelRow(
        '按钮颜色',
        '按钮自定义',
        _btnPanelOpen,
        () => _updateUi(() => _btnPanelOpen = !_btnPanelOpen),
      ),
    );
    if (_btnPanelOpen) {
      rows.add(
        _appearanceColorRow(
          '按钮线条',
          'btnLineColor',
          _btnLineColor,
          enabled: !locked,
        ),
      );
      rows.add(
        _appearanceSliderRow(
          '线条透明度',
          _appearance.btnLineAlpha,
          0,
          1,
          onChanged: (value) =>
              _previewAppearance(_appearance.copyWith(btnLineAlpha: value)),
          onEnd: (value) => _persistAppearance({'btnLineAlpha': value}),
        ),
      );
      rows.add(_colorAxisRow('线条饱和度', 'btnLineColor', true, enabled: !locked));
      rows.add(_colorAxisRow('线条明度', 'btnLineColor', false, enabled: !locked));
      rows.add(
        _appearanceColorRow(
          '按钮背景',
          'btnBgColor',
          _btnBgColor,
          enabled: !locked,
        ),
      );
      rows.add(
        _appearanceSliderRow(
          '背景透明度',
          _appearance.btnBgAlpha,
          0,
          1,
          onChanged: (value) =>
              _previewAppearance(_appearance.copyWith(btnBgAlpha: value)),
          onEnd: (value) => _persistAppearance({'btnBgAlpha': value}),
        ),
      );
      rows.add(_colorAxisRow('背景饱和度', 'btnBgColor', true, enabled: !locked));
      rows.add(_colorAxisRow('背景明度', 'btnBgColor', false, enabled: !locked));
    }

    // ③ 文字：只调三档文字的明度偏移。
    rows.add(
      _customPanelRow(
        '文字',
        '文字自定义',
        _textPanelOpen,
        () => _updateUi(() => _textPanelOpen = !_textPanelOpen),
      ),
    );
    if (_textPanelOpen) {
      rows.add(
        _appearanceSliderRow(
          '文字明度',
          _appearance.textLight,
          -100,
          100,
          display: _appearance.textLight.toStringAsFixed(0),
          onChanged: (value) =>
              _previewAppearance(_appearance.copyWith(textLight: value)),
          onEnd: (value) => _setTextLight(value, persist: true),
        ),
      );
    }
    // 守卫改过明度就留一行提示：改底色 / 改明度都可能触发，所以放在面板外。
    if (_contrastAdjusted) {
      rows.add(_hint('对比度过低，已自动调整至可读范围'));
    }

    // ④ 按钮蒙版：一组取色 + 一条透明度（v1 2026-09-21 合并成「统一控制」）。
    rows.add(
      _customPanelRow(
        '按钮蒙版',
        '按钮蒙版自定义',
        _otherPanelOpen,
        () => _updateUi(() => _otherPanelOpen = !_otherPanelOpen),
      ),
    );
    if (_otherPanelOpen) {
      rows.add(
        _appearanceColorRow(
          '蒙版颜色',
          'overlayColor',
          _overlayColor,
          enabled: !locked,
        ),
      );
      rows.add(
        _appearanceSliderRow(
          '蒙版透明度',
          _appearance.overlayAlpha,
          0,
          1,
          onChanged: (value) =>
              _previewAppearance(_appearance.copyWith(overlayAlpha: value)),
          onEnd: (value) => _persistAppearance({'overlayAlpha': value}),
        ),
      );
    }

    if (_appearanceMessage != null) {
      rows.add(
        Padding(
          padding: const EdgeInsets.only(top: 2),
          child: Text(
            _appearanceMessage!,
            style: TextStyle(
              color: _appearanceError
                  ? LunacColors.danger
                  : LunacColors.textMuted,
              fontSize: 11,
            ),
          ),
        ),
      );
    }
    rows.add(_hint('留空 = 跟随主题。'));
    return rows;
  }

  /// 「风格 → 主题包」：主题目录入口 + 一排主题泡泡框（点一下立即切换）。
  List<Widget> _buildThemeRows() {
    final themes = _themes;
    final rows = <Widget>[
      Row(
        children: [
          _label('主题目录'),
          const Spacer(),
          _settingsButton('打开目录', _openThemesDir),
        ],
      ),
    ];

    if (themes == null) {
      rows.add(
        Text(
          '不可用（rust 桥接未加载）',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    } else if (themes.isEmpty) {
      rows.add(
        Text(
          '未找到主题包（把 theme.json 放进主题目录后重新打开设置）',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
        ),
      );
    } else {
      rows.add(const SizedBox(height: 6));
      rows.add(
        Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [for (final theme in themes) _themeBubble(theme)],
        ),
      );
    }
    return rows;
  }

  /// 一行「标签 + 自定义 ▾」（v1 `.ap-bg-custom` 的展开按钮）。
  Widget _customPanelRow(
    String label,
    String buttonLabel,
    bool open,
    VoidCallback onTap,
  ) {
    return Row(
      children: [
        _label(label),
        const Spacer(),
        _settingsButton('$buttonLabel ${open ? '▴' : '▾'}', onTap),
      ],
    );
  }

  /// 选背景图：应用内文件选择器 → 写 `bgImage` → 重套外观（背景层随色板版本重建）。
  Future<void> _pickBackground() async {
    final current = _appearance.bgImage;
    final path = await pickFileDialog(
      context,
      title: '选择背景图片',
      initialPath: current ?? '',
      filters: const [imageFileFilter],
    );
    if (!mounted || path == null || path.isEmpty) {
      return;
    }
    final error = saveAppearanceConfig({'bgImage': path});
    if (error == null) {
      _updateUi(() => _appearance = _appearance.copyWith(bgImage: path));
      _applyAppearanceLocal();
    }
    _updateUi(() {
      _appearanceError = error != null;
      _appearanceMessage = error;
    });
  }

  /// 清除背景图（`bgImage: null`）。
  void _clearBackground() {
    final error = saveAppearanceConfig({'bgImage': null});
    if (error == null) {
      _updateUi(() => _appearance = _appearance.copyWith(clearBgImage: true));
      _applyAppearanceLocal();
    }
    _updateUi(() {
      _appearanceError = error != null;
      _appearanceMessage = error;
    });
  }

  /// v1「恢复默认主题」开关：打开时配色回主题自带值，四种透明度一次性写回默认值。
  void _setTintBase(bool on) {
    final patch = <String, Object?>{
      'tintBase': on,
      if (on) 'surfaceAlpha': 1.0,
      if (on) 'btnLineAlpha': 1.0,
      if (on) 'btnBgAlpha': 0.09,
      if (on) 'overlayAlpha': 0.1,
    };
    final error = saveAppearanceConfig(patch);
    if (error == null) {
      _appearance = _appearance.copyWith(
        tintBase: on,
        surfaceAlpha: on ? 1 : _appearance.surfaceAlpha,
        btnLineAlpha: on ? 1 : _appearance.btnLineAlpha,
        btnBgAlpha: on ? 0.09 : _appearance.btnBgAlpha,
        overlayAlpha: on ? 0.1 : _appearance.overlayAlpha,
      );
      _applyAppearanceLocal();
    }
    _updateUi(() {
      _appearanceError = error != null;
      _appearanceMessage = error;
    });
  }

  /// 「跟随态」下取色器该显示的色（v1 `resolvedSwatches` 的 v2 等价物）。
  Color _resolvedSwatch(String field) {
    switch (field) {
      case 'baseColor':
        return LunacColors.background;
      case 'btnLineColor':
        return LunacColors.border;
      case 'btnBgColor':
        return LunacColors.accent;
      default:
        return LunacColors.divider;
    }
  }

  /// 当前槽位的实际颜色：用户写过就用用户的，否则用主题派生色。
  Color _currentSwatch(String field) {
    return parseThemeColor(_colorOf(field)) ?? _resolvedSwatch(field);
  }

  String _colorOf(String field) => switch (field) {
    'baseColor' => _appearance.baseColor,
    'btnLineColor' => _appearance.btnLineColor,
    'btnBgColor' => _appearance.btnBgColor,
    _ => _appearance.overlayColor,
  };

  /// 把颜色写回对应的输入框（HSV 轴滑块拖动时同步；避免回环不再触发输入框 onChanged）。
  void _syncColorController(String field, String hex) {
    final controller = switch (field) {
      'baseColor' => _baseColor,
      'btnLineColor' => _btnLineColor,
      'btnBgColor' => _btnBgColor,
      _ => _overlayColor,
    };
    if (controller.text != hex) {
      controller.text = hex;
    }
  }

  /// 一行「饱和度 / 明度」：从当前色取 HSV 轴，拖动即写回十六进制。
  Widget _colorAxisRow(
    String label,
    String field,
    bool saturation, {
    bool enabled = true,
  }) {
    final hsv = HSVColor.fromColor(_currentSwatch(field));
    final value = (saturation ? hsv.saturation : hsv.value) * 100;
    return _appearanceSliderRow(
      label,
      value,
      0,
      100,
      display: value.round().toString(),
      onChanged: enabled
          ? (next) {
              final base = HSVColor.fromColor(_currentSwatch(field));
              final updated = saturation
                  ? base.withSaturation((next / 100).clamp(0.0, 1.0))
                  : base.withValue((next / 100).clamp(0.0, 1.0));
              final hex = _hexOf(updated.toColor());
              _syncColorController(field, hex);
              _setAppearanceColor(field, hex, persist: false);
            }
          : null,
      onEnd: enabled
          ? (_) => _persistAppearance({field: _colorOf(field)})
          : null,
    );
  }

  /// `Color` → `#RRGGBB`（丢弃 alpha）。
  String _hexOf(Color color) {
    final rgb = color.toARGB32() & 0xFFFFFF;
    return '#${rgb.toRadixString(16).padLeft(6, '0').toUpperCase()}';
  }

  /// 按 id 找主题包（当前主题用于叠加自定义配色）。
  ThemePackage? _themeById(String id) {
    final themes = _themes;
    if (themes == null) {
      return null;
    }
    for (final theme in themes) {
      if (theme.id == id) {
        return theme;
      }
    }
    return null;
  }

  /// 把「主题包 + 自定义配色」重新套到运行时色板上（即时预览）。
  void _applyAppearanceLocal() {
    applyAppearance(_themeById(_appearance.themeId), _appearance);
  }

  /// 应用一个主题包：先落盘（失败就不改色板），成功后覆盖运行时色板并重建。
  void _applyTheme(ThemePackage theme) {
    final error = setAppearanceTheme(theme.id);
    if (error == null) {
      _appearance = _appearance.copyWith(themeId: theme.id);
      _applyAppearanceLocal();
    }
    _updateUi(() {
      _appearanceTheme = error == null ? theme.id : _appearance.themeId;
      _appearanceError = error != null;
      _appearanceMessage =
          error ?? '已应用主题「${theme.name.isEmpty ? theme.id : theme.name}」';
    });
  }

  /// 校验并应用一个颜色（空串 = 跟随主题）。非法写法只提示、不入盘、不改色板。
  ///
  /// [persist] = false 用于滑块拖动（即时预览，松手时由 `onEnd` 统一写盘）。
  void _setAppearanceColor(String field, String raw, {bool persist = true}) {
    final text = raw.trim();
    final valid = text.isEmpty || RegExp(r'^#[0-9a-fA-F]{6}$').hasMatch(text);
    if (!valid) {
      _updateUi(() {
        _appearanceError = true;
        _appearanceMessage = '颜色要写成 #RRGGBB（留空 = 跟随主题）';
      });
      return;
    }
    _appearance = _appearance.copyWith(
      baseColor: field == 'baseColor' ? text : null,
      btnLineColor: field == 'btnLineColor' ? text : null,
      btnBgColor: field == 'btnBgColor' ? text : null,
      overlayColor: field == 'overlayColor' ? text : null,
    );
    _applyAppearanceLocal();
    // CMD-125A1：底色换完就让守卫复核一遍文字可读性（可能连带推进文字明度）。
    if (field == 'baseColor') {
      _enforceContrast();
    }
    if (!persist) {
      return;
    }
    final error = saveAppearanceConfig({
      field: text,
      if (field == 'baseColor') 'textLight': _appearance.textLight,
    });
    _updateUi(() {
      _appearanceError = error != null;
      _appearanceMessage = error;
    });
  }

  /// 滑块即时预览（写盘只在松手时做，避免拖动过程刷爆磁盘）。
  void _previewAppearance(AppearanceConfig next) {
    _updateUi(() => _appearance = next);
    _applyAppearanceLocal();
  }

  /// 某一档「文字明度」渲染出来的正文色（与 `applyAppearance` 同式）。
  Color _textAtLightness(double light) =>
      _shiftedLightness(LunacColors.text, light);

  /// 对比度守卫：底色 / 文字明度更新后，正文读不清就把它推进到 ≥ 4.5:1。
  ///
  /// 达标时什么都不做（用户选的明度不会被悄悄改掉）；只改 `textLight`，
  /// 因为底色是用户的取色结果，不该被反向覆盖。
  void _enforceContrast() {
    final bg = LunacColors.background;
    if (wcagContrastRatio(bg, _textAtLightness(_appearance.textLight)) >=
        _wcagAaRatio) {
      if (_contrastAdjusted) {
        _updateUi(() => _contrastAdjusted = false);
      }
      return;
    }
    // 以当前值为中心向两侧逐步试探，取第一个达标的明度（先试用户正在推的方向）。
    double? readable;
    for (var step = 8.0; step <= 200 && readable == null; step += 8) {
      for (final candidate in [
        _appearance.textLight + step,
        _appearance.textLight - step,
      ]) {
        final clamped = candidate.clamp(-100.0, 100.0);
        if (wcagContrastRatio(bg, _textAtLightness(clamped)) >= _wcagAaRatio) {
          readable = clamped;
          break;
        }
      }
    }
    if (readable == null) {
      // 纯中间灰底：两档文字色都够不到 4.5:1，保持原值只提示。
      _updateUi(() => _contrastAdjusted = true);
      return;
    }
    _previewAppearance(_appearance.copyWith(textLight: readable));
    _updateUi(() => _contrastAdjusted = true);
  }

  /// 「文字明度」滑块：先应用用户的值，再由守卫兜住可读性；[persist] 时写盘。
  void _setTextLight(double value, {bool persist = false}) {
    _previewAppearance(_appearance.copyWith(textLight: value));
    _enforceContrast();
    if (persist) {
      _persistAppearance({'textLight': _appearance.textLight});
    }
  }

  void _persistAppearance(Map<String, Object?> patch) {
    final error = saveAppearanceConfig(patch);
    if (error == null) {
      return;
    }
    _updateUi(() {
      _appearanceError = true;
      _appearanceMessage = error;
    });
  }

  /// 实时小预览卡：同一份底色 / 正文 / 主色，改完配色当场看见读不读得清。
  Widget _contrastPreviewCard() {
    final bg = LunacColors.background;
    final titleColor = ensureReadableTextColor(bg, LunacColors.text);
    final bodyColor = ensureReadableTextColor(bg, LunacColors.textDim);
    final buttonTextColor = ensureReadableTextColor(bg, LunacColors.accent);
    final ratio = wcagContrastRatio(bg, titleColor);
    return Container(
      margin: const EdgeInsets.only(top: 2, bottom: 6),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: LunacColors.border),
      ),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  '标题预览',
                  style: TextStyle(
                    color: titleColor,
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  '正文预览 · 这样看清不清楚',
                  style: TextStyle(color: bodyColor, fontSize: 10),
                ),
              ],
            ),
          ),
          const SizedBox(width: 8),
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
            decoration: BoxDecoration(
              color: LunacColors.accent,
              borderRadius: BorderRadius.circular(6),
            ),
            child: Text(
              '按钮',
              style: TextStyle(color: buttonTextColor, fontSize: 10),
            ),
          ),
          const SizedBox(width: 8),
          Text(
            '${ratio.toStringAsFixed(1)}:1',
            style: TextStyle(color: bodyColor, fontSize: 10),
          ),
        ],
      ),
    );
  }

  /// 一行「颜色」：标签 + 十六进制输入 + 色块 + 「跟随主题」。
  ///
  /// 输入框留空时色块显示该槽位的主题派生色（v1 `resolvedSwatches` 的口径）。
  /// 点色块 / ▾ 展开 v1 同款色板：饱和度-明度方块 + 色相条 + 预设色板。
  Widget _appearanceColorRow(
    String label,
    String field,
    TextEditingController controller, {
    bool enabled = true,
  }) {
    final dot = _currentSwatch(field);
    final open = _pickerOpen == field;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            SizedBox(width: 58, child: _label(label)),
            SizedBox(
              width: 96,
              height: 28,
              child: TextField(
                controller: controller,
                enabled: enabled,
                inputFormatters: [LengthLimitingTextInputFormatter(7)],
                onChanged: (value) => _commitHexInput(field, value),
                onTapOutside: (_) => _revertHexField(field, controller),
                style: TextStyle(color: LunacColors.text, fontSize: 11.5),
                cursorColor: LunacColors.accent,
                // 色板本身（SV 方块 / 色相条 / 白黑预设）不走主题；
                // 这里只是那个十六进制输入框，统一到共享内凹口径。
                decoration: lunacInputDecoration(
                  hintText: '跟随主题',
                  fillColor: LunacColors.surface,
                  contentPadding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 6,
                  ),
                ),
              ),
            ),
            const SizedBox(width: 6),
            Tooltip(
              message: open ? '收起色板' : '展开色板',
              child: InkWell(
                onTap: enabled
                    ? () => _updateUi(() => _pickerOpen = open ? null : field)
                    : null,
                borderRadius: BorderRadius.circular(6),
                child: Container(
                  width: 34,
                  height: 26,
                  decoration: BoxDecoration(
                    color: dot,
                    border: Border.all(color: LunacColors.border),
                    borderRadius: BorderRadius.circular(6),
                  ),
                ),
              ),
            ),
            const SizedBox(width: 4),
            SizedBox(
              width: 28,
              height: 26,
              child: TextButton(
                onPressed: enabled
                    ? () => _updateUi(() => _pickerOpen = open ? null : field)
                    : null,
                style: TextButton.styleFrom(
                  foregroundColor: LunacColors.textDim,
                  padding: EdgeInsets.zero,
                  minimumSize: Size.zero,
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(6),
                    side: BorderSide(color: LunacColors.border),
                  ),
                ),
                child: Text(
                  open ? '▴' : '▾',
                  style: const TextStyle(fontSize: 10),
                ),
              ),
            ),
            const Spacer(),
            _settingsButton(
              '跟随主题',
              enabled
                  ? () {
                      controller.clear();
                      _pickerHue.remove(field);
                      _setAppearanceColor(field, '');
                    }
                  : null,
            ),
          ],
        ),
        if (open) _colorPickerPanel(field, enabled: enabled),
      ],
    );
  }

  /// v1 口径：输入框里**合法**才提交（打字中间态静默忽略）；空串 = 跟随主题。
  void _commitHexInput(String field, String raw) {
    var text = raw.trim();
    if (text.isEmpty) {
      if (_colorOf(field).isNotEmpty) {
        _pickerHue.remove(field);
        _setAppearanceColor(field, '');
      }
      return;
    }
    if (!text.startsWith('#')) {
      text = '#$text';
    }
    if (!RegExp(r'^#[0-9a-fA-F]{6}$').hasMatch(text)) {
      return;
    }
    final parsed = parseThemeColor(text);
    if (parsed != null) {
      _pickerHue[field] = HSVColor.fromColor(parsed).hue;
    }
    _setAppearanceColor(field, text);
  }

  /// 失焦时把非法输入回滚成已存值（v1 `paint(false)`）。
  void _revertHexField(String field, TextEditingController controller) {
    final stored = _colorOf(field);
    if (controller.text.trim() != stored) {
      controller.text = stored;
    }
  }

  /// 当前槽位色板的色相（用户拖过色相条就沿用那一档）。
  double _hueOf(String field) =>
      _pickerHue[field] ?? HSVColor.fromColor(_currentSwatch(field)).hue;

  /// v1 `.ap-pick-panel`：SV 方块 + 色相条 + 预设色板。
  Widget _colorPickerPanel(String field, {required bool enabled}) {
    return Padding(
      padding: const EdgeInsets.only(left: 58, top: 4),
      child: Container(
        key: ValueKey('appearance-picker-$field'),
        padding: const EdgeInsets.all(6),
        decoration: BoxDecoration(
          border: Border.all(color: LunacColors.border),
          borderRadius: BorderRadius.circular(8),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _svSquare(field, enabled: enabled),
            const SizedBox(height: 4),
            _hueBar(field, enabled: enabled),
            const SizedBox(height: 5),
            _presetRow(field, enabled: enabled),
          ],
        ),
      ),
    );
  }

  /// 饱和度-明度方块（x = 饱和度，y = 明度；上亮下暗）。
  Widget _svSquare(String field, {required bool enabled}) {
    final hue = _hueOf(field);
    final hsv = HSVColor.fromColor(_currentSwatch(field));
    final saturation = hsv.saturation;
    final value = hsv.value;
    return LayoutBuilder(
      builder: (context, constraints) {
        final width = constraints.maxWidth;
        void apply(Offset local) {
          final s = (local.dx / width).clamp(0.0, 1.0);
          final v = (1 - local.dy / 80).clamp(0.0, 1.0);
          final hex = _hexOf(HSVColor.fromAHSV(1, hue, s, v).toColor());
          _pickerHue[field] = hue;
          _syncColorController(field, hex);
          _setAppearanceColor(field, hex, persist: false);
        }

        return GestureDetector(
          onPanDown: enabled ? (d) => apply(d.localPosition) : null,
          onPanUpdate: enabled ? (d) => apply(d.localPosition) : null,
          onPanEnd: enabled
              ? (_) => _persistAppearance({field: _colorOf(field)})
              : null,
          child: SizedBox(
            height: 80,
            child: Stack(
              children: [
                Positioned.fill(
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      color: HSVColor.fromAHSV(1, hue, 1, 1).toColor(),
                      borderRadius: BorderRadius.circular(6),
                    ),
                  ),
                ),
                Positioned.fill(
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      borderRadius: BorderRadius.circular(6),
                      gradient: LinearGradient(
                        colors: [Colors.white, Colors.white.withAlpha(0)],
                      ),
                    ),
                  ),
                ),
                Positioned.fill(
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      borderRadius: BorderRadius.circular(6),
                      gradient: LinearGradient(
                        begin: Alignment.topCenter,
                        end: Alignment.bottomCenter,
                        colors: [Colors.transparent, Colors.black],
                      ),
                    ),
                  ),
                ),
                Positioned(
                  left: saturation * width - 6,
                  top: (1 - value) * 80 - 6,
                  child: _pickerCursor(),
                ),
                Positioned.fill(
                  child: IgnorePointer(
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        borderRadius: BorderRadius.circular(6),
                        border: Border.all(color: LunacColors.border),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }

  /// 色相条（0° 在最左，红 → 紫红）。
  Widget _hueBar(String field, {required bool enabled}) {
    final hue = _hueOf(field);
    return LayoutBuilder(
      builder: (context, constraints) {
        final width = constraints.maxWidth;
        void apply(Offset local) {
          final next = (local.dx / width).clamp(0.0, 1.0) * 360;
          final hsv = HSVColor.fromColor(_currentSwatch(field));
          _pickerHue[field] = next;
          final hex = _hexOf(
            HSVColor.fromAHSV(1, next, hsv.saturation, hsv.value).toColor(),
          );
          _syncColorController(field, hex);
          _setAppearanceColor(field, hex, persist: false);
        }

        return GestureDetector(
          onPanDown: enabled ? (d) => apply(d.localPosition) : null,
          onPanUpdate: enabled ? (d) => apply(d.localPosition) : null,
          onPanEnd: enabled
              ? (_) => _persistAppearance({field: _colorOf(field)})
              : null,
          child: SizedBox(
            height: 14,
            child: Stack(
              children: [
                Positioned.fill(
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      borderRadius: BorderRadius.circular(7),
                      gradient: LinearGradient(
                        colors: [
                          for (var i = 0; i <= 6; i++)
                            HSVColor.fromAHSV(1, i * 60.0, 1, 1).toColor(),
                        ],
                      ),
                    ),
                  ),
                ),
                Positioned(
                  left: (hue / 360) * width - 6,
                  top: 1,
                  child: _pickerCursor(),
                ),
                Positioned.fill(
                  child: IgnorePointer(
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        borderRadius: BorderRadius.circular(7),
                        border: Border.all(color: LunacColors.border),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }

  /// 预设色板（v1 `colorPickerHtml` 里那 8 个）。
  Widget _presetRow(String field, {required bool enabled}) {
    return Wrap(
      spacing: 5,
      runSpacing: 4,
      children: [
        for (final hex in _appearancePresets)
          InkWell(
            key: ValueKey('appearance-preset-$hex'),
            onTap: enabled
                ? () {
                    final parsed = parseThemeColor(hex);
                    if (parsed != null) {
                      _pickerHue[field] = HSVColor.fromColor(parsed).hue;
                    }
                    _syncColorController(field, hex);
                    _setAppearanceColor(field, hex);
                  }
                : null,
            borderRadius: BorderRadius.circular(4),
            child: Container(
              width: 18,
              height: 18,
              decoration: BoxDecoration(
                color: parseThemeColor(hex) ?? LunacColors.surface,
                border: Border.all(color: LunacColors.border),
                borderRadius: BorderRadius.circular(4),
              ),
            ),
          ),
      ],
    );
  }

  Widget _pickerCursor() {
    return Container(
      width: 12,
      height: 12,
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        border: Border.all(color: Colors.white, width: 2),
        boxShadow: [
          BoxShadow(
            color: Colors.black.withAlpha(130),
            blurRadius: 0,
            spreadRadius: 1,
          ),
        ],
      ),
    );
  }

  /// 一行紧凑滑块（v1 `appearanceSliderRow`）。`onChanged` 为 null = 禁用（配色被锁）。
  Widget _appearanceSliderRow(
    String label,
    double value,
    double min,
    double max, {
    ValueChanged<double>? onChanged,
    ValueChanged<double>? onEnd,
    String? display,
  }) {
    return Row(
      children: [
        SizedBox(width: 58, child: _label(label)),
        Expanded(
          child: SliderTheme(
            data: SliderTheme.of(context).copyWith(
              trackHeight: 2,
              thumbShape: const RoundSliderThumbShape(enabledThumbRadius: 6),
              overlayShape: SliderComponentShape.noOverlay,
              activeTrackColor: LunacColors.accent,
              inactiveTrackColor: LunacColors.border,
              thumbColor: LunacColors.accent,
            ),
            child: SizedBox(
              height: 22,
              child: Slider(
                value: value.clamp(min, max),
                min: min,
                max: max,
                onChanged: onChanged,
                onChangeEnd: onEnd,
              ),
            ),
          ),
        ),
        SizedBox(
          width: 42,
          child: Text(
            display ?? value.toStringAsFixed(2),
            textAlign: TextAlign.right,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        ),
      ],
    );
  }

  /// 一个主题泡泡框（v1 `.ap-theme`）：主色圆点 + 名称 + 内置徽标；点击即应用。
  Widget _themeBubble(ThemePackage theme) {
    final dot = parseThemeColor(theme.accent);
    final active = theme.id == _appearanceTheme;
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(
        onTap: () => _applyTheme(theme),
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
          decoration: BoxDecoration(
            color: active ? LunacColors.surfaceHover : null,
            border: Border.all(
              color: active ? LunacColors.accent : LunacColors.border,
            ),
            borderRadius: BorderRadius.circular(999),
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Container(
                width: 8,
                height: 8,
                decoration: BoxDecoration(
                  color: dot ?? LunacColors.textMuted,
                  shape: BoxShape.circle,
                ),
              ),
              const SizedBox(width: 6),
              Text(
                theme.name.isEmpty ? '默认' : theme.name,
                style: TextStyle(
                  color: active ? LunacColors.text : LunacColors.textDim,
                  fontSize: 12,
                ),
              ),
              if (theme.builtin && theme.id != 'default') ...[
                const SizedBox(width: 6),
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 5,
                    vertical: 1,
                  ),
                  decoration: BoxDecoration(
                    borderRadius: BorderRadius.circular(999),
                    border: Border.all(color: LunacColors.border),
                  ),
                  child: Text(
                    '内置',
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10,
                    ),
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }

  /// 打开主题目录（Rust 侧不存在时会先创建，用户可直接往里放主题）。
  void _openThemesDir() {
    final dir = themesDirectory();
    if (dir != null && dir.isNotEmpty) {
      openPath(dir);
    }
  }
}
