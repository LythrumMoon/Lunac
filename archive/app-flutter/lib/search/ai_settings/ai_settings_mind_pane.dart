// 「认知与演进」栏（CMD-114）：认知图谱状态 + 人类主权提案审批 + 自举演进开关。
//
// 三段各管一件事：
//   ① 认知图谱与混合检索状态 —— 节点 / 边 / 向量覆盖率 / 后端，外加「重建向量索引」；
//   ② 人类主权提案审批 —— `mind_proposals` 的 `pending|approved|rejected|all` 列表，
//      待审项给「批准 / 拒绝」两颗按钮（批准即原子晋升为活跃节点，拒绝是干净拒绝）；
//   ③ 自举演进模式 —— 原版 3B 的自我诊断 / 迭代钩子，**默认关闭**：只用单个
//      `agent.exe` 的用户完全不受影响，开启才把这条链路接进慢循环。
//
// 边界（docs/flutter-migration.md §一）：本文件不出现 FFI，读写全走
// `platform/mind_graph.dart`；`client` 可注入，widget test 用它挡掉原生桥。
//
// 版式沿用 `ai_settings_widgets.dart` / 兄弟栏：分区标题是主题色浅底 + 左侧 3px 色条，
// 行扁平；按钮 / 徽标一律 `Icons.*`（无 emoji），易折行的位置用 `Wrap` 而不是 `Row`
// —— 窄窗（640 档）下这几栏最容易顶出 overflow。
import 'package:flutter/material.dart';

import '../../platform/mind_graph.dart';
import '../../platform/plugin_kv.dart';
import '../../theme.dart';
import '../../widgets/lunac_controls.dart';

/// 通知浮窗开关的归属与键名（`plugin_kv` 的 `ai` 命名空间；与 `advisory_center` 同键）。
const String _kMindPluginKvId = 'ai';
const String _kAdvisoryNotificationsKvKey = 'advisory_notifications_enabled';

/// 提案列表的筛选项（左到右：待审批 / 已批准 / 已拒绝 / 全部）。
const List<({String id, String label})> _kMindFilters = [
  (id: 'pending', label: '待审批'),
  (id: 'approved', label: '已批准'),
  (id: 'rejected', label: '已拒绝'),
  (id: 'all', label: '全部'),
];

class AiSettingsMindPane extends StatefulWidget {
  const AiSettingsMindPane({super.key, this.client});

  /// 数据来源（测试注入；null ⇒ 走 [NativeMindGraphClient] 真实现）。
  final MindGraphClient? client;

  @override
  State<AiSettingsMindPane> createState() => _AiSettingsMindPaneState();
}

class _AiSettingsMindPaneState extends State<AiSettingsMindPane> {
  late final MindGraphClient _client =
      widget.client ?? const NativeMindGraphClient();

  MindStats _stats = const MindStats(ok: false);
  MindEmbedStats _embed = const MindEmbedStats(ok: false);
  List<MindProposal> _proposals = const [];
  String _filter = 'pending';

  /// 自举演进开关的当前值（`plugin_kv` 持久化，默认关闭）。
  bool _selfBootstrap = false;

  /// 通知浮窗开关的当前值（`plugin_kv` 持久化，默认开启）。
  bool _advisoryNotifications = true;

  /// 首屏读取中（读完之前不显示「没有待审提案」这类会误导人的空态）。
  bool _loading = true;

  /// 重建索引 / 审批进行中：期间禁用重复点击。
  bool _busy = false;

  String? _message;
  bool _messageError = false;

  @override
  void initState() {
    super.initState();
    _loadAll();
  }

  /// 首屏一次性把四样东西都读回来（并行，测试里 `pump()` 一次就能落地）。
  Future<void> _loadAll() async {
    final values = await Future.wait<Object?>([
      _client.fetchStats(),
      _client.fetchEmbedStats(),
      _client.listProposals(status: _filter),
      _client.getSelfBootstrapEnabled(),
      _readAdvisoryNotifications(),
    ]);
    if (!mounted) {
      return;
    }
    setState(() {
      _stats = values[0] as MindStats? ?? const MindStats(ok: false);
      _embed = values[1] as MindEmbedStats? ?? const MindEmbedStats(ok: false);
      _proposals = (values[2] as List<MindProposal>?) ?? const [];
      _selfBootstrap = values[3] == true;
      _advisoryNotifications = values[4] != false;
      _loading = false;
    });
  }

  /// 读通知浮窗开关：没写过 / 桥接缺失都按「开启」（默认弹窗，用户才看得见提示）。
  Future<bool> _readAdvisoryNotifications() async {
    final reply = readPluginKv(_kMindPluginKvId, _kAdvisoryNotificationsKvKey);
    if (!reply.ok || !reply.found) {
      return true;
    }
    final value = reply.value;
    if (value is bool) {
      return value;
    }
    if (value is num) {
      return value != 0;
    }
    if (value is String) {
      return value.trim().toLowerCase() != 'false';
    }
    return true;
  }

  /// 只重读提案列表（切筛选时用，省掉两次统计查询）。
  Future<void> _reloadProposals() async {
    final proposals = await _client.listProposals(status: _filter);
    if (!mounted) {
      return;
    }
    setState(() {
      _proposals = proposals;
      _loading = false;
    });
  }

  void _setFilter(String status) {
    if (status == _filter) {
      return;
    }
    setState(() {
      _filter = status;
      _loading = true;
      _message = null;
    });
    _reloadProposals();
  }

  /// 重建向量索引：回填缺失 / 过期向量，然后把覆盖率与体量刷新回来。
  Future<void> _reindex() async {
    if (_busy) {
      return;
    }
    setState(() {
      _busy = true;
      _message = null;
    });
    final count = await _client.reindexEmbeddings();
    final embed = await _client.fetchEmbedStats();
    final stats = await _client.fetchStats();
    if (!mounted) {
      return;
    }
    setState(() {
      _busy = false;
      _embed = embed;
      _stats = stats;
      _messageError = count < 0;
      if (count < 0) {
        _message = '重建向量索引失败，请查看 AI 日志';
      } else if (count == 0) {
        _message = '向量索引已是最新，没有需要重建的节点';
      } else {
        _message = '已重建 $count 个节点的向量';
      }
    });
  }

  /// 审批一条提案：批准 = 原子晋升为活跃节点，拒绝 = 干净拒绝。
  ///
  /// 两种结果都重读列表与体量 —— 待审项会从当前筛选里消失，节点 / 边数会变。
  Future<void> _review(MindProposal proposal, {required bool approve}) async {
    if (_busy) {
      return;
    }
    setState(() {
      _busy = true;
      _message = null;
    });
    final ok = await _client.reviewProposal(proposal.id, approve: approve);
    final proposals = await _client.listProposals(status: _filter);
    final stats = await _client.fetchStats();
    if (!mounted) {
      return;
    }
    setState(() {
      _busy = false;
      _proposals = proposals;
      _stats = stats;
      _messageError = !ok;
      if (!ok) {
        _message = '审批失败：提案可能已被处理';
      } else {
        _message = approve
            ? '已批准「${proposal.title}」，已晋升为活跃节点'
            : '已拒绝「${proposal.title}」';
      }
    });
  }

  /// 自举演进开关：先回填界面再写盘（开关要跟手），写失败不撤回。
  Future<void> _toggleSelfBootstrap(bool enabled) async {
    setState(() {
      _selfBootstrap = enabled;
      _message = null;
    });
    await _client.setSelfBootstrapEnabled(enabled);
    if (!mounted) {
      return;
    }
    setState(() {
      _messageError = false;
      _message = enabled
          ? '已开启自举演进（实验性），下一次 AI 启动后生效'
          : '已关闭自举演进';
    });
  }

  /// 通知浮窗开关：先跟手回填，再写盘（写失败不撤回，下一次读盘会纠正）。
  Future<void> _toggleAdvisoryNotifications(bool enabled) async {
    setState(() {
      _advisoryNotifications = enabled;
      _message = null;
    });
    writePluginKv(
      id: _kMindPluginKvId,
      key: _kAdvisoryNotificationsKvKey,
      value: enabled,
    );
    if (!mounted) {
      return;
    }
    setState(() {
      _messageError = false;
      _message = enabled
          ? '已开启通知浮窗：必须处理的事项会在顶部弹出 3 秒'
          : '已关闭通知浮窗：记录仍静默保留在通知中心';
    });
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // 三段都可能产生操作反馈（重建 / 审批 / 开关），统一挂在最上面一条，
        // 既不会被滚出视野，也不用在每一段里各写一份提示位。
        _buildMessage(),
        _section('认知图谱与混合检索状态', _buildStatsSection()),
        _section('人类主权提案审批', _buildProposalSection()),
        _section('自举演进模式（实验性，默认关闭）', [_buildBootstrapSection()]),
      ],
    );
  }

  // ── ① 认知图谱与混合检索状态 ────────────────────────────────────

  List<Widget> _buildStatsSection() {
    final backend = _embed.backend.isEmpty ? '未知' : _embed.backend;
    final model = _embed.model.isEmpty ? '未知' : _embed.model;
    return [
      Wrap(
        spacing: 8,
        runSpacing: 8,
        children: [
          _statTile(
            key: const ValueKey('ai-mind-stat-nodes'),
            label: '认知节点',
            value: '${_stats.nodes}',
          ),
          _statTile(
            key: const ValueKey('ai-mind-stat-edges'),
            label: '关联边',
            value: '${_stats.edges}',
          ),
          _statTile(
            key: const ValueKey('ai-mind-stat-embedded'),
            label: '向量覆盖 ${_embed.coveragePercent}%',
            value: '${_embed.embeddedNodes} / ${_embed.totalNodes}',
          ),
          _statTile(
            key: const ValueKey('ai-mind-stat-pending'),
            label: '待审提案',
            value: '${_stats.pendingProposals}',
            highlight: _stats.pendingProposals > 0,
          ),
        ],
      ),
      const SizedBox(height: 10),
      Wrap(
        spacing: 14,
        runSpacing: 4,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          _metaText(Icons.memory, '模型 $model'),
          _metaText(Icons.hub_outlined, '后端 $backend'),
          if (_embed.dim > 0) _metaText(Icons.straighten, '维度 ${_embed.dim}'),
        ],
      ),
      const SizedBox(height: 10),
      Wrap(
        spacing: 8,
        runSpacing: 8,
        children: [
          LunacButton(
            key: const ValueKey('ai-mind-reindex'),
            label: '重建向量索引',
            icon: Icons.autorenew,
            tone: LunacButtonTone.primary,
            compact: true,
            tooltip: '补齐缺失或模型过期的节点向量',
            onPressed: _busy ? null : _reindex,
          ),
          LunacButton(
            key: const ValueKey('ai-mind-refresh'),
            label: '刷新',
            icon: Icons.refresh,
            compact: true,
            onPressed: _busy ? null : _reloadAll,
          ),
        ],
      ),
      if (_embed.totalNodes > 0 && !_embed.fullyCovered)
        _hint(
          '还有 ${_embed.totalNodes - _embed.embeddedNodes} 个节点没有当前模型的向量，'
          '混合检索会退化成纯关键词匹配。',
        )
      else if (_embed.totalNodes > 0)
        _hint('全部节点都带当前模型的向量，混合检索完整生效。'),
    ];
  }

  Future<void> _reloadAll() async {
    setState(() {
      _busy = true;
      _message = null;
    });
    final stats = await _client.fetchStats();
    final embed = await _client.fetchEmbedStats();
    final proposals = await _client.listProposals(status: _filter);
    if (!mounted) {
      return;
    }
    setState(() {
      _busy = false;
      _stats = stats;
      _embed = embed;
      _proposals = proposals;
      _loading = false;
    });
  }

  // ── ② 人类主权提案审批 ─────────────────────────────────────────

  List<Widget> _buildProposalSection() {
    return [
      Wrap(
        spacing: 6,
        runSpacing: 6,
        children: [
          for (final filter in _kMindFilters)
            _filterChip(
              key: ValueKey('ai-mind-filter-${filter.id}'),
              label: filter.label,
              selected: filter.id == _filter,
              onTap: () => _setFilter(filter.id),
            ),
        ],
      ),
      const SizedBox(height: 8),
      if (_loading)
        _hint('正在读取提案…')
      else if (_proposals.isEmpty)
        Padding(
          padding: const EdgeInsets.symmetric(vertical: 10),
          child: Row(
            children: [
              Icon(Icons.inbox_outlined, size: 15, color: LunacColors.textMuted),
              const SizedBox(width: 6),
              Expanded(
                child: Text(
                  _emptyText(),
                  key: const ValueKey('ai-mind-empty'),
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 11.5),
                ),
              ),
            ],
          ),
        )
      else
        for (final proposal in _proposals) ...[
          _buildProposalCard(proposal),
          const SizedBox(height: 6),
        ],
      _hint('批准会把提案原子晋升为活跃认知节点；拒绝只改状态，不留残余边。'),
    ];
  }

  String _emptyText() => switch (_filter) {
    'pending' => '没有待审提案：当前没有等你裁决的认知变更。',
    'approved' => '还没有批准过的提案。',
    'rejected' => '还没有拒绝过的提案。',
    _ => '认知库里还没有任何提案。',
  };

  Widget _buildProposalCard(MindProposal proposal) {
    final surprise = proposal.surprise.toStringAsFixed(2);
    return Container(
      key: ValueKey('ai-mind-proposal-${proposal.id}'),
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
            proposal.title.isEmpty ? proposal.id : proposal.title,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 12.5,
              fontWeight: FontWeight.w600,
            ),
          ),
          if (proposal.summary.isNotEmpty) ...[
            const SizedBox(height: 3),
            Text(
              proposal.summary,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textDim, fontSize: 11.5),
            ),
          ],
          const SizedBox(height: 7),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (proposal.kind.isNotEmpty) _tag('类型 ${proposal.kind}'),
              _tag('作用域 ${proposal.scope.isEmpty ? 'global' : proposal.scope}'),
              _tag('惊讶度 $surprise'),
              if (proposal.isPending) ...[
                LunacButton(
                  key: ValueKey('ai-mind-approve-${proposal.id}'),
                  label: '批准',
                  icon: Icons.check,
                  tone: LunacButtonTone.primary,
                  compact: true,
                  onPressed: _busy
                      ? null
                      : () => _review(proposal, approve: true),
                ),
                LunacButton(
                  key: ValueKey('ai-mind-reject-${proposal.id}'),
                  label: '拒绝',
                  icon: Icons.close,
                  tone: LunacButtonTone.danger,
                  compact: true,
                  onPressed: _busy
                      ? null
                      : () => _review(proposal, approve: false),
                ),
              ] else
                _statusBadge(proposal.status),
            ],
          ),
        ],
      ),
    );
  }

  Widget _statusBadge(String status) {
    final (label, color) = switch (status) {
      'approved' => ('已批准', LunacColors.success),
      'rejected' => ('已拒绝', LunacColors.danger),
      _ => ('待审批', LunacColors.warning),
    };
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.14),
        border: Border.all(color: color.withValues(alpha: 0.5)),
        borderRadius: BorderRadius.circular(4),
      ),
      child: Text(label, style: TextStyle(color: color, fontSize: 10.5)),
    );
  }

  // ── ③ 自举演进模式（实验性，默认关闭）──────────────────────────

  Widget _buildBootstrapSection() {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _switchCard(
          icon: Icons.settings_suggest_outlined,
          highlighted: _selfBootstrap,
          title: '自举演进模式',
          description:
              '默认关闭：只跑单个 agent.exe 的用户不受任何影响。开启后会接入'
              '自我诊断与迭代钩子，慢循环据此提出认知变更（仍然全部走人类审批），'
              '属实验性能力。',
          trailing: _plainSwitch(
            key: const ValueKey('ai-mind-bootstrap-switch'),
            value: _selfBootstrap,
            onChanged: _toggleSelfBootstrap,
          ),
        ),
        const SizedBox(height: 6),
        _switchCard(
          icon: Icons.notifications_active_outlined,
          highlighted: _advisoryNotifications,
          title: '自动弹出通知浮窗',
          description:
              '关闭后不再弹出顶部 3 秒浮窗，后台仍静默记录并在模型判定必须处理时'
              '提供展开入口。',
          trailing: _plainSwitch(
            key: const ValueKey('ai-mind-advisory-switch'),
            value: _advisoryNotifications,
            onChanged: _toggleAdvisoryNotifications,
          ),
        ),
      ],
    );
  }

  /// 一行「图标 + 标题 / 说明 + 开关」的卡片（两张开关卡共用，版式严格一致）。
  Widget _switchCard({
    required IconData icon,
    required bool highlighted,
    required String title,
    required String description,
    required Widget trailing,
  }) {
    return Container(
      padding: const EdgeInsets.fromLTRB(10, 8, 6, 8),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(6),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          Icon(
            icon,
            size: 16,
            color: highlighted ? LunacColors.accent : LunacColors.textMuted,
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  title,
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 12.5,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 3),
                Text(
                  description,
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
                ),
              ],
            ),
          ),
          const SizedBox(width: 6),
          trailing,
        ],
      ),
    );
  }

  /// 无描边的 M3 开关：M3 默认给轨道画一圈 outline，深色底上像一条多余的灰线。
  ///
  /// `thumbColor` 与 `activeThumbColor` 互斥（同传会触发 assert），这里统一用
  /// `WidgetStatePropertyAll`，轨道 / 拇指四态都由 token 决定。
  Widget _plainSwitch({
    required Key key,
    required bool value,
    required ValueChanged<bool> onChanged,
  }) {
    return Switch(
      key: key,
      value: value,
      onChanged: onChanged,
      trackOutlineColor: const WidgetStatePropertyAll(Colors.transparent),
      activeTrackColor: LunacColors.accent,
      inactiveTrackColor: LunacColors.surfaceHover,
      thumbColor: WidgetStatePropertyAll(LunacColors.text),
      materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
    );
  }

  // ── 小组件（与兄弟栏同款 token）────────────────────────────────

  /// 分区标题：主题色浅底 + 左侧 3px 色条（与设置面板逐字同款）。
  Widget _section(String title, List<Widget> children) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Container(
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
        ),
        ...children.map(
          (child) =>
              Padding(padding: const EdgeInsets.symmetric(vertical: 4), child: child),
        ),
      ],
    );
  }

  Widget _statTile({
    Key? key,
    required String label,
    required String value,
    bool highlight = false,
  }) {
    return Container(
      key: key,
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border.all(
          color: highlight
              ? LunacColors.warning.withValues(alpha: 0.55)
              : LunacColors.border,
        ),
        borderRadius: BorderRadius.circular(6),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            value,
            style: TextStyle(
              color: highlight ? LunacColors.warning : LunacColors.text,
              fontSize: 15,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 1),
          Text(
            label,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
          ),
        ],
      ),
    );
  }

  Widget _metaText(IconData icon, String text) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Icon(icon, size: 13, color: LunacColors.textMuted),
        const SizedBox(width: 4),
        Text(text, style: TextStyle(color: LunacColors.textDim, fontSize: 11.5)),
      ],
    );
  }

  Widget _tag(String text) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      decoration: BoxDecoration(
        color: LunacColors.surfaceHover.withValues(alpha: 0.55),
        borderRadius: BorderRadius.circular(4),
      ),
      child: Text(text, style: TextStyle(color: LunacColors.textDim, fontSize: 10.5)),
    );
  }

  Widget _filterChip({
    Key? key,
    required String label,
    required bool selected,
    required VoidCallback onTap,
  }) {
    return InkWell(
      key: key,
      onTap: onTap,
      borderRadius: BorderRadius.circular(4),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
        decoration: BoxDecoration(
          color: selected
              ? LunacColors.accent.withValues(alpha: 0.16)
              : Colors.transparent,
          border: Border.all(
            color: selected ? LunacColors.accent : LunacColors.border,
          ),
          borderRadius: BorderRadius.circular(4),
        ),
        child: Text(
          label,
          style: TextStyle(
            color: selected ? LunacColors.text : LunacColors.textDim,
            fontSize: 11.5,
            fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
          ),
        ),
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

  Widget _buildMessage() {
    final message = _message;
    if (message == null) {
      return const SizedBox.shrink();
    }
    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: Text(
        message,
        key: const ValueKey('ai-mind-message'),
        style: TextStyle(
          color: _messageError ? LunacColors.danger : LunacColors.textMuted,
          fontSize: 11,
        ),
      ),
    );
  }
}
