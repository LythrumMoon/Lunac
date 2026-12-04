// CMD-098：Antigravity 风格的左侧常驻多会话栏 + 三级工作区会话树。
//
// 两块界面：
//   · `ChatSessionSidebar` —— 预览收起时贴在 AI 窗最左侧的 224px 会话栏；
//   · `WorkspaceSessionTree` —— 预览展开时并进工作区左树的
//     `工作区 -> 并行会话 -> 该会话修改的文件` 三级结构。
//
// 两块都只吃 `ChatHistoryMeta` 元数据 + 一组回调，不碰 FFI / 不读盘：
// 这样既能单独做 widget 测试，也能被 `ChatPanel` 与 `SandboxPanel` 复用。
// 零 emoji：状态一律用颜色点 + 中文徽标 + Material 图标。
import 'package:flutter/material.dart';

import '../../platform/chat_history.dart';
import '../../theme.dart';

/// 会话实时活动（CMD-102）：`thinking` / `editing` / `running_cmd` /
/// `searching` / `waiting_approval` / `idle` 六种 `ChatPanel` 可产出的状态。
///
/// 图标是唯一入口：`ChatSessionSidebar` 与 `WorkspaceSessionTree` 都从这里取，
/// 保证两块界面永远显示同一枚图标。
IconData? chatSessionActivityIcon(String activity) {
  switch (activity) {
    case 'thinking':
      return Icons.psychology_outlined;
    case 'editing':
      return Icons.edit_note;
    case 'running_cmd':
      return Icons.terminal;
    case 'searching':
      return Icons.search;
    case 'waiting_approval':
      return Icons.hourglass_top;
    default:
      return null;
  }
}

/// 活动状态对应的强调色：待审批用警示色，其余用主色。
Color chatSessionActivityColor(String activity) {
  return activity == 'waiting_approval'
      ? LunacColors.warning
      : LunacColors.accent;
}

/// 活动状态的中文无障碍名（`Tooltip` / 测试断言用）。
String chatSessionActivityLabel(String activity) {
  switch (activity) {
    case 'thinking':
      return '思考中';
    case 'editing':
      return '正在编辑';
    case 'running_cmd':
      return '正在执行命令';
    case 'searching':
      return '正在搜索';
    case 'waiting_approval':
      return '等待审批';
    default:
      return '';
  }
}

/// 工作区路径的展示名：取最后一级目录（未绑定工作区时用「默认工作区」）。
String chatSessionWorkspaceName(String workspace) {
  final text = workspace.trim();
  if (text.isEmpty) {
    return '默认工作区';
  }
  final parts = text
      .split(RegExp(r'[\\/]'))
      .where((part) => part.trim().isNotEmpty)
      .toList();
  return parts.isEmpty ? text : parts.last;
}

/// 侧栏里的短时间：今天以内用相对时间，更早只留 `MM-DD` / `yyyy-MM-dd`。
String chatSessionTimeLabel(DateTime? time) {
  if (time == null) {
    return '刚刚';
  }
  final now = DateTime.now();
  final delta = now.difference(time);
  if (delta.isNegative || delta.inMinutes < 1) {
    return '刚刚';
  }
  if (delta.inMinutes < 60) {
    return '${delta.inMinutes} 分钟前';
  }
  if (delta.inHours < 24 && now.day == time.day) {
    return '${delta.inHours} 小时前';
  }
  if (delta.inDays < 7) {
    return '${delta.inDays} 天前';
  }
  String two(int value) => value.toString().padLeft(2, '0');
  if (now.year == time.year) {
    return '${two(time.month)}-${two(time.day)}';
  }
  return '${time.year}-${two(time.month)}-${two(time.day)}';
}

/// 状态优先级：运行中 > 待审批 > 可断点续跑 > 普通。
String _statusOf(ChatHistoryMeta meta, Set<String> runningSessionIds) {
  if (runningSessionIds.contains(meta.id) || meta.status == 'running') {
    return 'running';
  }
  if (meta.status == 'waiting_approval') {
    return 'waiting';
  }
  if (meta.status == 'resumable') {
    return 'resumable';
  }
  return 'idle';
}

/// 左侧常驻多会话栏。
///
/// 只负责画：`sessions` 是 `ChatHistory.listMeta()` 的结果，选中 / 新建 / 续跑 /
/// 删除都通过回调交回 `ChatPanel`（它才知道当前模型里跑的是哪条会话）。
class ChatSessionSidebar extends StatefulWidget {
  const ChatSessionSidebar({
    super.key,
    this.sessions = const [],
    this.activeSessionId,
    this.runningSessionIds = const {},
    this.sessionActivities = const {},
    this.onSelectSession,
    this.onNewSession,
    this.onOpenSettings,
    this.onResumeSession,
    this.onDeleteSession,
    this.onCollapse,
    this.width = 224,
  });

  final List<ChatHistoryMeta> sessions;
  final String? activeSessionId;
  final Set<String> runningSessionIds;

  /// 每个会话的实时活动（CMD-102）。缺省时按「运行中」回退成 `thinking`。
  final Map<String, String> sessionActivities;

  final ValueChanged<String>? onSelectSession;
  final VoidCallback? onNewSession;

  /// 「更多设置」= 打开 AI 设置面板（CMD-102：放到会话栏左上角）。
  final VoidCallback? onOpenSettings;
  final ValueChanged<String>? onResumeSession;
  final ValueChanged<String>? onDeleteSession;

  /// 收起常驻栏（标题栏的开关也能再打开）。
  final VoidCallback? onCollapse;

  final double width;

  @override
  State<ChatSessionSidebar> createState() => _ChatSessionSidebarState();
}

class _ChatSessionSidebarState extends State<ChatSessionSidebar> {
  String? _hoveredId;

  @override
  Widget build(BuildContext context) {
    return SizedBox(
      width: widget.width,
      child: Container(
        key: const ValueKey('session-rail'),
        decoration: BoxDecoration(
          // CMD-102：用更深一档的导航面（#141518），和主对话 / 抬起输入卡形成
          // 三级高度差；顶栏 40px 的接缝与 `ChatPanel` 对齐。
          color: LunacColors.surfaceNav,
          border: Border(right: BorderSide(color: LunacColors.border)),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _buildHeader(),
            _buildActions(),
            Divider(height: 1, color: LunacColors.divider),
            Expanded(
              child: widget.sessions.isEmpty
                  ? Center(
                      child: Padding(
                        padding: const EdgeInsets.all(12),
                        child: Text(
                          '暂无历史会话',
                          textAlign: TextAlign.center,
                          style: TextStyle(
                            color: LunacColors.textMuted,
                            fontSize: 11,
                          ),
                        ),
                      ),
                    )
                  : ListView.builder(
                      key: const ValueKey('session-rail-list'),
                      padding: const EdgeInsets.symmetric(vertical: 4),
                      itemCount: widget.sessions.length,
                      itemBuilder: (context, index) =>
                          _buildSessionRow(widget.sessions[index]),
                    ),
            ),
          ],
        ),
      ),
    );
  }

  /// 顶部 40px 拖拽条：只放标题与收起键，**不放任何业务按钮** ——
  /// 这一段会被窗口当作 `HTCAPTION`，点击会被拖拽吞掉（CMD-102）。
  Widget _buildHeader() {
    return Container(
      height: 40,
      padding: const EdgeInsets.only(left: 10, right: 4),
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: LunacColors.divider)),
      ),
      child: Row(
        children: [
          Icon(Icons.forum_outlined, size: 14, color: LunacColors.textDim),
          const SizedBox(width: 5),
          Text(
            '会话',
            style: TextStyle(
              color: LunacColors.textDim,
              fontSize: 11,
              fontWeight: FontWeight.w600,
            ),
          ),
          const Spacer(),
          IconButton(
            key: const ValueKey('session-rail-collapse-btn'),
            tooltip: '收起会话栏',
            icon: const Icon(Icons.keyboard_double_arrow_left, size: 14),
            color: LunacColors.textMuted,
            visualDensity: VisualDensity.compact,
            padding: EdgeInsets.zero,
            constraints: const BoxConstraints(minWidth: 22, minHeight: 22),
            onPressed: widget.onCollapse,
          ),
        ],
      ),
    );
  }

  /// 拖拽条下面的两个一等操作（CMD-118）：整宽静态「图标 + 文字」按钮。
  ///
  /// 不再用 `HoverRevealActionButton` —— 那个静默态只露图标，标签要悬停才
  /// 从右侧展开；会话栏这两个是一等入口，标签必须常驻。也不要再套 `Tooltip`：
  /// 文字已经常驻，浮层只会盖住它。
  Widget _buildActions() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 6, 8, 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _RailActionButton(
            key: const ValueKey('session-rail-new-btn'),
            icon: Icons.add,
            label: '新建对话',
            semanticsLabel: '新建对话',
            onTap: widget.onNewSession,
          ),
          const SizedBox(height: 4),
          // 无障碍 / 测试都认这个干净的语义名（不要拼「更多设置」）。
          _RailActionButton(
            key: const ValueKey('session-rail-settings-btn'),
            icon: Icons.more_horiz,
            label: '更多设置',
            semanticsLabel: 'AI 设置',
            onTap: widget.onOpenSettings,
          ),
        ],
      ),
    );
  }

  Widget _buildSessionRow(ChatHistoryMeta meta) {
    final active = meta.id == widget.activeSessionId;
    final hovered = meta.id == _hoveredId;
    final status = _statusOf(meta, widget.runningSessionIds);
    return MouseRegion(
      onEnter: (_) => setState(() => _hoveredId = meta.id),
      onExit: (_) {
        if (_hoveredId == meta.id) {
          setState(() => _hoveredId = null);
        }
      },
      child: InkWell(
        key: ValueKey('session-rail-item-${meta.id}'),
        onTap: () => widget.onSelectSession?.call(meta.id),
        child: Container(
          margin: const EdgeInsets.fromLTRB(4, 2, 4, 2),
          padding: const EdgeInsets.fromLTRB(7, 5, 4, 6),
          decoration: BoxDecoration(
            color: active
                ? LunacColors.surfaceHover
                : (hovered ? LunacColors.surfaceHover.withValues(alpha: 0.5) : null),
            borderRadius: BorderRadius.circular(5),
            border: Border(
              left: BorderSide(
                color: active ? LunacColors.accent : Colors.transparent,
                width: 2,
              ),
            ),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  if (status != 'idle') ...[
                    _StatusDot(
                      color: status == 'waiting'
                          ? LunacColors.warning
                          : LunacColors.accent,
                    ),
                    const SizedBox(width: 4),
                  ],
                  _SessionActivityGlyph(
                    activity: _activityFor(meta, status),
                  ),
                  Expanded(
                    child: Text(
                      meta.title.isEmpty ? '未命名对话' : meta.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: active ? LunacColors.text : LunacColors.textDim,
                        fontSize: 11.5,
                        fontWeight: active
                            ? FontWeight.w600
                            : FontWeight.w400,
                      ),
                    ),
                  ),
                  IconButton(
                    key: ValueKey('session-rail-delete-${meta.id}'),
                    tooltip: '删除会话',
                    icon: const Icon(Icons.close, size: 12),
                    color: LunacColors.textMuted,
                    visualDensity: VisualDensity.compact,
                    padding: EdgeInsets.zero,
                    constraints: const BoxConstraints(
                      minWidth: 20,
                      minHeight: 20,
                    ),
                    onPressed: () => widget.onDeleteSession?.call(meta.id),
                  ),
                ],
              ),
              const SizedBox(height: 2),
              _buildStatusLine(meta, status),
              if (meta.workspace.trim().isNotEmpty) ...[
                const SizedBox(height: 3),
                Row(
                  children: [
                    Icon(
                      Icons.folder_outlined,
                      size: 11,
                      color: LunacColors.textMuted,
                    ),
                    const SizedBox(width: 3),
                    Expanded(
                      child: Text(
                        chatSessionWorkspaceName(meta.workspace),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 9.5,
                        ),
                      ),
                    ),
                    if (meta.modifiedFiles.isNotEmpty) ...[
                      const SizedBox(width: 4),
                      _CountChip(text: '${meta.modifiedFiles.length} 文件'),
                    ],
                  ],
                ),
              ] else if (meta.modifiedFiles.isNotEmpty) ...[
                const SizedBox(height: 3),
                Align(
                  alignment: Alignment.centerLeft,
                  child: _CountChip(text: '${meta.modifiedFiles.length} 文件'),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }

  /// 会话的实时活动：优先用 `ChatPanel` 传入的 `sessionActivities`，
  /// 没有再按状态回退（运行中 = thinking，待审批 = waiting_approval）。
  String? _activityFor(ChatHistoryMeta meta, String status) {
    final provided = widget.sessionActivities[meta.id];
    if (provided != null && provided != 'idle' && provided.isNotEmpty) {
      return provided;
    }
    if (status == 'waiting') {
      return 'waiting_approval';
    }
    if (status == 'running') {
      return 'thinking';
    }
    return null;
  }

  Widget _buildStatusLine(ChatHistoryMeta meta, String status) {
    if (status == 'resumable') {
      return Row(
        children: [
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1),
            decoration: BoxDecoration(
              color: LunacColors.accent.withValues(alpha: 0.14),
              borderRadius: BorderRadius.circular(4),
              border: Border.all(
                color: LunacColors.accent.withValues(alpha: 0.4),
              ),
            ),
            child: Text(
              '可断点续跑',
              style: TextStyle(
                color: LunacColors.accent,
                fontSize: 9,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
          const Spacer(),
          InkWell(
            key: ValueKey('session-resume-${meta.id}'),
            borderRadius: BorderRadius.circular(4),
            onTap: () => widget.onResumeSession?.call(meta.id),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1),
              child: Text(
                '续跑',
                style: TextStyle(
                  color: LunacColors.accent,
                  fontSize: 10,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
          ),
        ],
      );
    }
    if (status == 'running') {
      return Row(
        children: [
          _StatusDot(color: LunacColors.accent),
          const SizedBox(width: 4),
          Text(
            '运行中',
            style: TextStyle(
              color: LunacColors.accent,
              fontSize: 9.5,
              fontWeight: FontWeight.w600,
            ),
          ),
          const Spacer(),
          _CountChip(text: '${meta.messageCount} 条'),
        ],
      );
    }
    if (status == 'waiting') {
      return Row(
        children: [
          _StatusDot(color: LunacColors.warning),
          const SizedBox(width: 4),
          Text(
            '待审批',
            style: TextStyle(
              color: LunacColors.warning,
              fontSize: 9.5,
              fontWeight: FontWeight.w600,
            ),
          ),
          const Spacer(),
          _CountChip(text: '${meta.messageCount} 条'),
        ],
      );
    }
    return Row(
      children: [
        Expanded(
          child: Text(
            chatSessionTimeLabel(meta.updatedAt ?? meta.createdAt),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 9.5),
          ),
        ),
        _CountChip(text: '${meta.messageCount} 条'),
      ],
    );
  }
}

class _StatusDot extends StatelessWidget {
  const _StatusDot({required this.color});

  final Color color;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: 6,
      height: 6,
      decoration: BoxDecoration(color: color, shape: BoxShape.circle),
    );
  }
}

/// 会话栏的整宽静态动作按钮（CMD-118）：图标 + 常驻文字标签，悬停换底色。
///
/// 刻意不用 `HoverRevealActionButton`：那个是「静默只露图标、悬停展开」的形态，
/// 会话栏这两个是一等入口，标签要一直看得见（也没有 Tooltip 抢文字）。
class _RailActionButton extends StatefulWidget {
  const _RailActionButton({
    super.key,
    required this.icon,
    required this.label,
    this.semanticsLabel,
    this.onTap,
  });

  final IconData icon;
  final String label;
  final String? semanticsLabel;
  final VoidCallback? onTap;

  @override
  State<_RailActionButton> createState() => _RailActionButtonState();
}

class _RailActionButtonState extends State<_RailActionButton> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final enabled = widget.onTap != null;
    final foreground = !enabled
        ? LunacColors.textMuted.withValues(alpha: 0.55)
        : (_hovered ? LunacColors.text : LunacColors.textDim);
    return Semantics(
      label: widget.semanticsLabel ?? widget.label,
      button: true,
      enabled: enabled,
      child: MouseRegion(
        cursor: enabled ? SystemMouseCursors.click : SystemMouseCursors.basic,
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() => _hovered = false),
        child: Material(
          color: Colors.transparent,
          child: InkWell(
            onTap: widget.onTap,
            borderRadius: BorderRadius.circular(7),
            child: Container(
              decoration: BoxDecoration(
                color: _hovered && enabled
                    ? LunacColors.surfaceHover
                    : LunacColors.surfaceRaised.withValues(alpha: 0.6),
                borderRadius: BorderRadius.circular(7),
                border: Border.all(color: LunacColors.border),
              ),
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
              child: Row(
                children: [
                  Icon(widget.icon, size: 15, color: foreground),
                  const SizedBox(width: 8),
                  Expanded(
                    // 文字只负责显示：语义名由外层 `Semantics(label: …)` 统一给，
                    // 否则读屏会把「AI 设置」和标签拼成两个词。
                    child: ExcludeSemantics(
                      child: Text(
                        widget.label,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: foreground,
                          fontSize: 12.5,
                          fontWeight: FontWeight.w500,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// 实时任务活动图标（CMD-102）：运行中的会话在标题前显示对应动作。
class _SessionActivityGlyph extends StatelessWidget {
  const _SessionActivityGlyph({this.activity, this.size = 12});

  final String? activity;
  final double size;

  @override
  Widget build(BuildContext context) {
    final icon = activity == null ? null : chatSessionActivityIcon(activity!);
    if (icon == null) {
      return const SizedBox.shrink();
    }
    final color = chatSessionActivityColor(activity!);
    return Padding(
      padding: const EdgeInsets.only(right: 4),
      child: Tooltip(
        message: chatSessionActivityLabel(activity!),
        child: Icon(icon, size: size, color: color),
      ),
    );
  }
}

class _CountChip extends StatelessWidget {
  const _CountChip({required this.text});

  final String text;

  @override
  Widget build(BuildContext context) {
    return Text(
      text,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: TextStyle(color: LunacColors.textMuted, fontSize: 9),
    );
  }
}

/// 三级工作区会话树：`工作区 -> 并行会话 -> 该会话修改的文件`。
///
/// `-` = 已展开、`+` = 已收起（用户指定的指示符）。点项目行折叠 / 展开整组；
/// 点会话行切换会话并展开它的改动文件；点文件叶子直接打开预览。
class WorkspaceSessionTree extends StatefulWidget {
  const WorkspaceSessionTree({
    super.key,
    this.sessions = const [],
    this.activeSessionId,
    this.runningSessionIds = const {},
    this.sessionActivities = const {},
    this.onSelectSession,
    this.onNewSession,
    this.onResumeSession,
    this.onDeleteSession,
    this.onOpenFile,
    this.padding = const EdgeInsets.fromLTRB(6, 2, 6, 6),
    this.showHeader = true,
  });

  final List<ChatHistoryMeta> sessions;
  final String? activeSessionId;
  final Set<String> runningSessionIds;

  /// 每个会话的实时活动（CMD-102），与 `ChatSessionSidebar` 共用同一份映射。
  final Map<String, String> sessionActivities;
  final ValueChanged<String>? onSelectSession;
  final VoidCallback? onNewSession;
  final ValueChanged<String>? onResumeSession;
  final ValueChanged<String>? onDeleteSession;
  final ValueChanged<String>? onOpenFile;
  final EdgeInsets padding;

  /// 内嵌在 `会话 | AI 改动 | 全部文件` 分段条下面时传 `false`：
  /// 分段条已经承担了栏目标题，再画一行「会话 + 新对话」纯属浪费纵向空间。
  final bool showHeader;

  @override
  State<WorkspaceSessionTree> createState() => _WorkspaceSessionTreeState();
}

class _WorkspaceSessionTreeState extends State<WorkspaceSessionTree> {
  /// 收起的工作区分组（默认全部展开）。
  final Set<String> _collapsedProjects = <String>{};

  /// 收起的会话（默认全部展开，文件叶子直接可见）。
  final Set<String> _collapsedSessions = <String>{};

  String? _activityFor(ChatHistoryMeta meta, String status) {
    final provided = widget.sessionActivities[meta.id];
    if (provided != null && provided != 'idle' && provided.isNotEmpty) {
      return provided;
    }
    if (status == 'waiting') {
      return 'waiting_approval';
    }
    if (status == 'running') {
      return 'thinking';
    }
    return null;
  }

  @override
  Widget build(BuildContext context) {
    final groups = <String, List<ChatHistoryMeta>>{};
    for (final session in widget.sessions) {
      final key = chatSessionWorkspaceName(session.workspace);
      groups.putIfAbsent(key, () => <ChatHistoryMeta>[]).add(session);
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (widget.showHeader) ...[
          _buildTreeHeader(),
          Divider(height: 1, color: LunacColors.divider),
        ],
        Expanded(
          child: widget.sessions.isEmpty
              ? Center(
                  child: Padding(
                    padding: const EdgeInsets.all(12),
                    child: Text(
                      '暂无会话',
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 11,
                      ),
                    ),
                  ),
                )
              : ListView(
                  key: const ValueKey('session-tree-list'),
                  padding: widget.padding,
                  children: [
                    for (final entry in groups.entries)
                      ..._buildProjectGroup(entry.key, entry.value),
                  ],
                ),
        ),
      ],
    );
  }

  Widget _buildTreeHeader() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 4, 6, 4),
      child: Row(
        children: [
          Icon(Icons.account_tree_outlined, size: 13, color: LunacColors.textDim),
          const SizedBox(width: 5),
          Text(
            '会话',
            style: TextStyle(
              color: LunacColors.textDim,
              fontSize: 11,
              fontWeight: FontWeight.w600,
            ),
          ),
          const Spacer(),
          InkWell(
            key: const ValueKey('session-tree-new-btn'),
            borderRadius: BorderRadius.circular(4),
            onTap: widget.onNewSession,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
              child: Text(
                '+ 新对话',
                style: TextStyle(
                  color: LunacColors.accent,
                  fontSize: 10,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  List<Widget> _buildProjectGroup(
    String project,
    List<ChatHistoryMeta> sessions,
  ) {
    final collapsed = _collapsedProjects.contains(project);
    return [
      InkWell(
        key: ValueKey('session-tree-project-$project'),
        onTap: () => setState(() {
          if (collapsed) {
            _collapsedProjects.remove(project);
          } else {
            _collapsedProjects.add(project);
          }
        }),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 2, vertical: 4),
          child: Row(
            children: [
              SizedBox(
                width: 14,
                child: Text(
                  collapsed ? '+' : '-',
                  textAlign: TextAlign.center,
                  style: TextStyle(
                    color: LunacColors.textDim,
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              const SizedBox(width: 3),
              Icon(
                Icons.folder_outlined,
                size: 13,
                color: LunacColors.textMuted,
              ),
              const SizedBox(width: 4),
              Expanded(
                child: Text(
                  project,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 11,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              Text(
                '${sessions.length}',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 9.5),
              ),
            ],
          ),
        ),
      ),
      if (!collapsed)
        for (final session in sessions) ..._buildSessionRows(session),
      const SizedBox(height: 3),
    ];
  }

  List<Widget> _buildSessionRows(ChatHistoryMeta session) {
    final collapsed = _collapsedSessions.contains(session.id);
    final active = session.id == widget.activeSessionId;
    final status = _statusOf(session, widget.runningSessionIds);
    final hasFiles = session.modifiedFiles.isNotEmpty;
    return [
      InkWell(
        key: ValueKey('session-tree-session-${session.id}'),
        onTap: () {
          if (active && hasFiles) {
            setState(() {
              if (collapsed) {
                _collapsedSessions.remove(session.id);
              } else {
                _collapsedSessions.add(session.id);
              }
            });
            return;
          }
          setState(() => _collapsedSessions.remove(session.id));
          widget.onSelectSession?.call(session.id);
        },
        child: Container(
          margin: const EdgeInsets.only(left: 16, bottom: 1),
          padding: const EdgeInsets.fromLTRB(4, 3, 2, 3),
          decoration: BoxDecoration(
            color: active ? LunacColors.surfaceHover : null,
            borderRadius: BorderRadius.circular(4),
            border: Border(
              left: BorderSide(
                color: active ? LunacColors.accent : Colors.transparent,
                width: 2,
              ),
            ),
          ),
          child: Row(
            children: [
              SizedBox(
                width: 12,
                child: Text(
                  collapsed && hasFiles ? '+' : (hasFiles ? '-' : ' '),
                  textAlign: TextAlign.center,
                  style: TextStyle(
                    color: LunacColors.textMuted,
                    fontSize: 11,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              const SizedBox(width: 2),
              if (status != 'idle') ...[
                _StatusDot(
                  color: status == 'waiting'
                      ? LunacColors.warning
                      : LunacColors.accent,
                ),
                const SizedBox(width: 4),
              ],
              _SessionActivityGlyph(
                activity: _activityFor(session, status),
                size: 11,
              ),
              Expanded(
                child: Text(
                  session.title.isEmpty ? '未命名对话' : session.title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: active ? LunacColors.text : LunacColors.textDim,
                    fontSize: 10.5,
                    fontWeight: active ? FontWeight.w600 : FontWeight.w400,
                  ),
                ),
              ),
              if (status != 'idle') ...[
                const SizedBox(width: 3),
                Text(
                  status == 'waiting'
                      ? '待审批'
                      : (status == 'running' ? '运行中' : '可断点续跑'),
                  style: TextStyle(
                    color: status == 'waiting'
                        ? LunacColors.warning
                        : LunacColors.accent,
                    fontSize: 9,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ],
              if (status == 'resumable')
                InkWell(
                  key: ValueKey('session-tree-resume-${session.id}'),
                  onTap: () => widget.onResumeSession?.call(session.id),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 4,
                      vertical: 1,
                    ),
                    child: Text(
                      '续跑',
                      style: TextStyle(
                        color: LunacColors.accent,
                        fontSize: 9.5,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                ),
              InkWell(
                key: ValueKey('session-tree-delete-${session.id}'),
                onTap: () => widget.onDeleteSession?.call(session.id),
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 3),
                  child: Icon(
                    Icons.close,
                    size: 11,
                    color: LunacColors.textMuted,
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
      if (!collapsed)
        for (var index = 0; index < session.modifiedFiles.length; index++)
          _buildFileLeaf(session, index, session.modifiedFiles[index]),
    ];
  }

  Widget _buildFileLeaf(ChatHistoryMeta session, int index, String path) {
    final name = path.trim().isEmpty
        ? '未命名文件'
        : path.split(RegExp(r'[\\/]')).last;
    return InkWell(
      key: ValueKey('session-tree-file-${session.id}-$index'),
      onTap: () => widget.onOpenFile?.call(path),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(34, 2, 2, 2),
        child: Row(
          children: [
            Icon(
              Icons.description_outlined,
              size: 11,
              color: LunacColors.textMuted,
            ),
            const SizedBox(width: 4),
            Expanded(
              child: Tooltip(
                message: path,
                child: Text(
                  name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: LunacColors.textMuted,
                    fontSize: 9.5,
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
