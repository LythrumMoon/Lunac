part of '../settings_panel.dart';

// 设置面板里复用的独立小组件：市场行数据、次级按钮、AI 下拉、v1 风格开关。

/// 市场里的一行（已装 + 索引合并后的形状）。
class _MarketRow {
  const _MarketRow({
    required this.id,
    required this.name,
    required this.description,
    required this.icon,
    required this.version,
    required this.installed,
    required this.valid,
    required this.error,
    required this.deps,
    required this.permissions,
    required this.url,
    required this.sha256,
    required this.update,
    this.hasSidecar = false,
    this.enabled = true,
    this.builtin = false,
  });

  final String id;
  final String name;
  final String description;
  final String icon;
  final String version;

  /// 盘上有目录（含坏包）。
  final bool installed;

  /// 清单与入口都通过校验。
  final bool valid;

  /// `valid == false` 时的原因。
  final String error;

  final int deps;
  final List<String> permissions;

  /// 清单声明了 `sidecar`（插件自带本机进程，可用任何语言写）。
  final bool hasSidecar;

  /// 索引给的 https zip 地址；空 = 索引里没有这条（只可能「卸载」）。
  final String url;
  final String sha256;

  /// `url` 非空且版本不同 ⇒ 按钮写「更新」。
  final bool update;

  /// 用户是否启用（`config/plugins/state.json`）。停用的插件不开窗、不起 sidecar，
  /// 搜索里也不再出现。老数据没有这个键 ⇒ 默认启用。
  final bool enabled;

  /// 内置插件（CMD-052A）：随程序分发、没有安装目录。
  ///
  /// 它们不参与「已装 / 未装」这套账，因此没有 卸载 / 停用 / 补依赖 / 存储 / 工具链，
  /// 只有一个「打开」——按钮把 id 交回主界面，由搜索页决定开哪个面板。
  final bool builtin;
}

/// v1 `.settings-btn` / `.settings-install-btn` 的等价物：细描边 + 极浅底的小按钮。
///
/// v1 设置里的次按钮全都长这样（不是带强调色的文字按钮）；用同一个组件免得各处漂移。
/// 内部直接委托 [LunacButton] 的 secondary 紧凑档，所以悬停 / 描边 / 禁用态与
/// 其余面板完全同源 —— 改口径只需改 `lunac_controls.dart` 一处。
class _SettingsButton extends StatelessWidget {
  const _SettingsButton({super.key, required this.label, this.onPressed});

  final String label;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) => LunacButton(
    label: label,
    compact: true,
    tone: LunacButtonTone.secondary,
    onPressed: onPressed,
  );
}

/// v1 `.settings-toggle` 的等价物：36×20 轨道 + 14px 圆点（选中时滑到右侧、线条加亮）。
class _V1Toggle extends StatelessWidget {
  const _V1Toggle({required this.value, this.onChanged});

  final bool value;

  /// null = 禁用（开发构建不允许注册开机自启 / 正在处理中）。
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    final enabled = onChanged != null;
    final trackAlpha = enabled ? (value ? 0.44 : 0.31) : (value ? 0.22 : 0.18);
    return GestureDetector(
      onTap: enabled ? () => onChanged!(!value) : null,
      child: AnimatedContainer(
        duration: const Duration(milliseconds: 180),
        width: 36,
        height: 20,
        padding: const EdgeInsets.all(3),
        decoration: BoxDecoration(
          color: LunacColors.accent.withValues(alpha: trackAlpha),
          borderRadius: BorderRadius.circular(20),
          border: Border.all(
            color: value
                ? LunacColors.accent.withValues(alpha: enabled ? 1 : 0.4)
                : Colors.transparent,
          ),
        ),
        child: AnimatedAlign(
          duration: const Duration(milliseconds: 180),
          alignment: value ? Alignment.centerRight : Alignment.centerLeft,
          child: Container(
            width: 14,
            height: 14,
            decoration: BoxDecoration(
              color: value ? LunacColors.accent : LunacColors.textDim,
              shape: BoxShape.circle,
            ),
          ),
        ),
      ),
    );
  }
}
