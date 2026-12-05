// 「能力包（CapabilityPack abi: 3）」管理段：已装列表 / 本地目录安装 / 卸载。
//
// 三段职责：
//   ① 顶部一条操作反馈横幅 —— 安装 / 卸载的成败与「挂了几个节点 / 边」一律挂在最上面，
//      既不会被滚出视野，也不用在每段各写一份提示位；
//   ② 已装能力包列表 —— `name` / `id` / `version` / `bucket` / `scope` + 「卸载」；
//   ③ 本地目录输入 + 「安装本地能力包」。
//
// 边界（docs/flutter-migration.md §一）：本文件不出现 FFI，读写全走
// `platform/capability_pack.dart`；`client` 可注入，widget test 用它挡掉原生桥。
//
// 版式：分区标题沿用设置面板「主题色浅底 + 左侧 3px 色条」；徽标与按钮一律 `Wrap`，
// 640 档窄窗下不会顶出 overflow；图标只用 `Icons.*`，没有 emoji。
import 'package:flutter/material.dart';

import '../../platform/capability_pack.dart';
import '../../theme.dart';
import '../../widgets/lunac_controls.dart';

class CapabilityPackSection extends StatefulWidget {
  const CapabilityPackSection({super.key, this.client});

  /// 数据来源（测试注入；null ⇒ 走 [NativeCapabilityPackClient] 真实现）。
  final CapabilityPackClient? client;

  @override
  State<CapabilityPackSection> createState() => CapabilityPackSectionState();
}

class CapabilityPackSectionState extends State<CapabilityPackSection> {
  late final CapabilityPackClient _client =
      widget.client ?? const NativeCapabilityPackClient();

  final TextEditingController _pathController = TextEditingController();

  List<CapabilityPackEntry> _packs = const [];

  /// 首次读取中（读完之前不显示「还没有安装任何能力包」这种会误导人的空态）。
  bool _loading = true;

  /// 安装 / 卸载进行中：期间禁用重复点击。
  bool _busy = false;

  String? _message;
  bool _messageError = false;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  @override
  void dispose() {
    _pathController.dispose();
    super.dispose();
  }

  Future<void> _refresh() async {
    final packs = await _client.listPacks();
    if (!mounted) {
      return;
    }
    setState(() {
      _packs = packs;
      _loading = false;
    });
  }

  /// 读一遍列表并复位忙碌标记（安装 / 卸载之后都要刷新列表）。
  Future<void> _reloadBusy() async {
    final packs = await _client.listPacks();
    if (!mounted) {
      return;
    }
    setState(() {
      _packs = packs;
      _loading = false;
      _busy = false;
    });
  }

  Future<void> _install() async {
    if (_busy) {
      return;
    }
    final path = _pathController.text.trim();
    setState(() {
      _busy = true;
      _message = null;
    });
    final receipt = await _client.installLocalPack(path);
    if (!mounted) {
      return;
    }
    setState(() {
      _messageError = !receipt.ok;
      if (receipt.ok) {
        final name = _receiptName(receipt);
        _message =
            '已安装「$name」：挂载 ${receipt.nodesMounted} 个节点、'
            '${receipt.edgesMounted} 条边';
      } else {
        _message = receipt.error.isEmpty ? '安装失败' : '安装失败：${receipt.error}';
      }
    });
    await _reloadBusy();
  }

  String _receiptName(PackInstallReceipt receipt) {
    final name = receipt.name.trim();
    if (name.isNotEmpty) {
      return name;
    }
    final id = receipt.id.trim();
    return id.isEmpty ? '能力包' : id;
  }

  Future<void> _uninstall(CapabilityPackEntry pack) async {
    if (_busy) {
      return;
    }
    setState(() {
      _busy = true;
      _message = null;
    });
    final receipt = await _client.uninstallPack(pack.id);
    if (!mounted) {
      return;
    }
    setState(() {
      _messageError = !receipt.ok;
      if (receipt.ok) {
        _message =
            '已卸载「${pack.displayName}」：移除 ${receipt.nodesRemoved} 个节点、'
            '${receipt.edgesRemoved} 条边';
      } else {
        _message = receipt.error.isEmpty ? '卸载失败' : '卸载失败：${receipt.error}';
      }
    });
    await _reloadBusy();
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _sectionTitle('能力包 (CapabilityPack abi: 3)'),
        _buildMessage(),
        _buildInstallRow(),
        const SizedBox(height: 6),
        ..._buildPackRows(),
        _hint('能力包把工具 / 技能 / 应用适配器一起装进认知图谱，装谁 = 信任谁。'),
      ],
    );
  }

  // ── ① 操作反馈横幅 ──────────────────────────────────────────────

  Widget _buildMessage() {
    final message = _message;
    if (message == null) {
      return const SizedBox.shrink();
    }
    final color = _messageError ? LunacColors.danger : LunacColors.success;
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.12),
          border: Border.all(color: color.withValues(alpha: 0.5)),
          borderRadius: BorderRadius.circular(6),
        ),
        child: Row(
          children: [
            Icon(
              _messageError ? Icons.error_outline : Icons.check_circle_outline,
              size: 15,
              color: color,
            ),
            const SizedBox(width: 6),
            Expanded(
              child: Text(
                message,
                key: const ValueKey('capability-pack-message'),
                style: TextStyle(color: color, fontSize: 11.5),
              ),
            ),
          ],
        ),
      ),
    );
  }

  // ── ② 已装列表 ─────────────────────────────────────────────────

  List<Widget> _buildPackRows() {
    if (_loading) {
      return [_hint('正在读取已装能力包…')];
    }
    if (_packs.isEmpty) {
      return [_buildEmptyState()];
    }
    return [
      for (final pack in _packs) ...[
        _buildPackCard(pack),
        const SizedBox(height: 6),
      ],
    ];
  }

  Widget _buildEmptyState() {
    return Container(
      key: const ValueKey('capability-pack-empty'),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 12),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(6),
      ),
      child: Row(
        children: [
          Icon(
            Icons.inventory_2_outlined,
            size: 16,
            color: LunacColors.textMuted,
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              '还没有安装任何能力包。填一个包目录（内含 capability-pack.json）就能装上。',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11.5),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildPackCard(CapabilityPackEntry pack) {
    final bucketLabel = pack.isMarket ? '市场' : '本地';
    return Container(
      key: ValueKey('capability-pack-row-${pack.id}'),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(6),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            pack.displayName,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 12.5,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 4),
          // 元数据与按钮同处一个 `Wrap`：640 档窄窗下按行折，不会顶出边界。
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              _tag(pack.id, icon: Icons.badge_outlined),
              if (pack.version.isNotEmpty)
                _tag('v${pack.version}', icon: Icons.sell_outlined),
              _tag(
                bucketLabel,
                icon: pack.isMarket
                    ? Icons.storefront_outlined
                    : Icons.folder_open_outlined,
              ),
              if (pack.scope.isNotEmpty)
                _tag(pack.scope, icon: Icons.layers_outlined),
              if (pack.tools > 0) _tag('工具 ${pack.tools}'),
              if (pack.skills > 0) _tag('技能 ${pack.skills}'),
              if (pack.dependencies > 0) _tag('依赖 ${pack.dependencies}'),
              LunacButton(
                key: ValueKey('capability-pack-uninstall-${pack.id}'),
                label: '卸载',
                icon: Icons.delete_outline,
                tone: LunacButtonTone.danger,
                compact: true,
                onPressed: _busy ? null : () => _uninstall(pack),
              ),
            ],
          ),
        ],
      ),
    );
  }

  // ── ③ 本地目录安装 ──────────────────────────────────────────────

  Widget _buildInstallRow() {
    return Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        SizedBox(
          width: 320,
          child: TextField(
            key: const ValueKey('capability-pack-path-input'),
            controller: _pathController,
            enabled: !_busy,
            style: TextStyle(color: LunacColors.text, fontSize: 11.5),
            cursorColor: LunacColors.accent,
            onSubmitted: (_) => _install(),
            decoration: lunacInputDecoration(
              hintText: r'能力包目录，例如 D:\packs\my-pack',
              fillColor: LunacColors.background,
              contentPadding: const EdgeInsets.symmetric(
                horizontal: 8,
                vertical: 6,
              ),
            ),
          ),
        ),
        LunacButton(
          key: const ValueKey('capability-pack-install'),
          label: '安装本地能力包',
          icon: Icons.unarchive_outlined,
          tone: LunacButtonTone.primary,
          compact: true,
          onPressed: _busy ? null : _install,
        ),
        LunacButton(
          key: const ValueKey('capability-pack-refresh'),
          label: '刷新',
          icon: Icons.refresh,
          compact: true,
          onPressed: _busy ? null : _refresh,
        ),
      ],
    );
  }

  // ── 小组件（与兄弟栏同款 token）─────────────────────────────────

  /// 分区标题：主题色浅底 + 左侧 3px 色条（与设置面板逐字同款）。
  Widget _sectionTitle(String title) {
    return Container(
      margin: const EdgeInsets.only(top: 18, bottom: 8),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
      decoration: BoxDecoration(
        color: LunacColors.accent.withValues(alpha: 0.14),
        border: Border(left: BorderSide(width: 3, color: LunacColors.accent)),
        borderRadius: BorderRadius.circular(4),
      ),
      child: Text(
        title,
        style: TextStyle(
          color: LunacColors.text,
          fontSize: 13.5,
          fontWeight: FontWeight.w600,
        ),
      ),
    );
  }

  Widget _tag(String text, {IconData? icon}) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      decoration: BoxDecoration(
        color: LunacColors.surfaceHover.withValues(alpha: 0.55),
        borderRadius: BorderRadius.circular(4),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (icon != null) ...[
            Icon(icon, size: 11, color: LunacColors.textMuted),
            const SizedBox(width: 3),
          ],
          Text(
            text,
            style: TextStyle(color: LunacColors.textDim, fontSize: 10.5),
          ),
        ],
      ),
    );
  }

  Widget _hint(String text) => Padding(
    padding: const EdgeInsets.only(top: 4),
    child: Text(
      text,
      style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
    ),
  );
}
