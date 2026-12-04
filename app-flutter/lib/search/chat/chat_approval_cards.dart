part of '../chat_panel.dart';

/// 计划审批卡（§待办 3-28.3）：逐条开关 + 一行备注，批准时把**改后**的计划交回 agent。
///
/// 与普通审批卡的区别：`ExitPlanMode` 的入参就是整份计划，批准前得能改。
/// 关掉的步骤不会出现在回包里（`editedPlanText` 按 1..N 重排）；
/// 全部关掉时批准键不可点 —— 交一份空计划出去等于让 agent 随便发挥。
/// 键盘/焦点安全：卡片不设「回车即批准」，批准必须是一次明确的点击。
class _PlanApprovalCard extends StatefulWidget {
  const _PlanApprovalCard({
    super.key,
    required this.originalPlan,
    required this.onApprove,
    required this.onDeny,
  });

  /// 模型给出的原始计划全文。
  final String originalPlan;

  /// 批准：`edited` 是去掉关掉的步骤、重新编号后的正文；`note` 是那一行备注。
  final void Function(String edited, String note) onApprove;
  final VoidCallback onDeny;

  @override
  State<_PlanApprovalCard> createState() => _PlanApprovalCardState();
}

class _PlanApprovalCardState extends State<_PlanApprovalCard> {
  late final List<PlanStep> _steps = planStepsOf(widget.originalPlan);
  final TextEditingController _note = TextEditingController();

  @override
  void dispose() {
    _note.dispose();
    super.dispose();
  }

  int get _kept => _steps.where((step) => step.enabled).length;

  @override
  Widget build(BuildContext context) {
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 8),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.accent),
        borderRadius: BorderRadius.circular(10),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(
                Icons.assignment_outlined,
                size: 14,
                color: LunacColors.accent,
              ),
              const SizedBox(width: 6),
              Expanded(
                child: Text(
                  '计划待批准',
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              Text(
                '${_steps.length} 步 · 保留 $_kept 步',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
              ),
            ],
          ),
          const SizedBox(height: 4),
          Text(
            '关掉的步骤不会交给 AI；批准后它会按下面的顺序执行。',
            style: TextStyle(
              color: LunacColors.textMuted,
              fontSize: 10.5,
              height: 1.4,
            ),
          ),
          if (_steps.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 6),
              child: Text(
                '这份计划没有可拆分的步骤，将整体批准。',
                style: TextStyle(color: LunacColors.textDim, fontSize: 12),
              ),
            ),
          for (var i = 0; i < _steps.length; i++)
            InkWell(
              borderRadius: BorderRadius.circular(4),
              onTap: () =>
                  setState(() => _steps[i].enabled = !_steps[i].enabled),
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 3, horizontal: 2),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Icon(
                      _steps[i].enabled
                          ? Icons.check_box_outlined
                          : Icons.check_box_outline_blank,
                      size: 15,
                      color: _steps[i].enabled
                          ? LunacColors.accent
                          : LunacColors.textMuted,
                    ),
                    const SizedBox(width: 6),
                    Expanded(
                      child: Text(
                        _steps[i].title,
                        style: TextStyle(
                          color: _steps[i].enabled
                              ? LunacColors.text
                              : LunacColors.textMuted,
                          fontSize: 12,
                          height: 1.4,
                          decoration: _steps[i].enabled
                              ? null
                              : TextDecoration.lineThrough,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          const SizedBox(height: 6),
          TextField(
            controller: _note,
            style: TextStyle(color: LunacColors.text, fontSize: 12),
            decoration: lunacInputDecoration(
              hintText: '一行备注（可选，会一起交给 AI）',
              contentPadding: const EdgeInsets.symmetric(
                horizontal: 8,
                vertical: 8,
              ),
            ),
            onChanged: (_) => setState(() {}),
          ),
          const SizedBox(height: 8),
          Row(
            children: [
              LunacButton(
                label: '批准并执行',
                tone: LunacButtonTone.primary,
                tooltip: '按当前保留的步骤执行',
                onPressed: _kept == 0 && _note.text.trim().isEmpty
                    ? null
                    : () => widget.onApprove(
                        editedPlanText(_steps, note: _note.text),
                        _note.text,
                      ),
              ),
              const SizedBox(width: 8),
              LunacButton(
                label: '拒绝',
                tone: LunacButtonTone.danger,
                onPressed: widget.onDeny,
              ),
              const Spacer(),
              if (_kept < _steps.length)
                Text(
                  '已关掉 ${_steps.length - _kept} 步',
                  style: TextStyle(
                    color: LunacColors.textMuted,
                    fontSize: 10.5,
                  ),
                ),
            ],
          ),
        ],
      ),
    );
  }
}

/// 审批卡外框：四类审批共用同一视觉（深底 + 描边）。
class _ApprovalFrame extends StatelessWidget {
  const _ApprovalFrame({
    required this.title,
    required this.children,
    this.borderColor,
  });

  final String title;
  final List<Widget> children;
  final Color? borderColor;

  @override
  Widget build(BuildContext context) {
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 8),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: borderColor ?? LunacColors.accent),
        borderRadius: BorderRadius.circular(10),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            title,
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 13,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 8),
          ...children,
        ],
      ),
    );
  }
}

/// 危险度徽标（CMD-042）：`riskHint` 为空 / 未知档 ⇒ `null`（什么都不画）。
///
/// 色只用语义色：低 = 成功绿，中 = 警告黄，高 = 危险红。**没有 emoji** ，
/// 文案两字 + 一个中性底，读起来像标签而不是警报。
Widget? riskHintPill(String? riskHint) {
  final color = switch (riskHint) {
    'low' => LunacColors.success,
    'medium' => LunacColors.warning,
    'high' => LunacColors.danger,
    _ => null,
  };
  if (color == null) {
    return null;
  }
  final label = switch (riskHint) {
    'low' => '低风险',
    'medium' => '中风险',
    _ => '高风险',
  };
  return Container(
    padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
    decoration: BoxDecoration(
      border: Border.all(color: color),
      borderRadius: BorderRadius.circular(4),
    ),
    child: Text(
      label,
      style: TextStyle(color: color, fontSize: 10, fontWeight: FontWeight.w600),
    ),
  );
}

/// elicitation 表单卡（MCP 服务端在 `tools/call` 前向用户收集输入）。
///
/// 回包复用审批通道：`updatedInput` 就是用户填的表单值（MCP 规范要的 `content`）。
class _ElicitationCard extends StatefulWidget {
  const _ElicitationCard({
    required this.entry,
    required this.onSubmit,
    required this.onCancel,
  });

  final ChatEntry entry;
  final ValueChanged<Map<String, Object?>> onSubmit;
  final VoidCallback onCancel;

  @override
  State<_ElicitationCard> createState() => _ElicitationCardState();
}

class _ElicitationCardState extends State<_ElicitationCard> {
  late final Map<String, TextEditingController> _text = {
    for (final field in widget.entry.elicitFields)
      if (field.type != 'boolean' && field.options.isEmpty)
        field.key: TextEditingController(text: field.defaultValue ?? ''),
  };
  late final Map<String, String> _choice = {
    for (final field in widget.entry.elicitFields)
      if (field.options.isNotEmpty)
        field.key: field.options.contains(field.defaultValue)
            ? field.defaultValue!
            : field.options.first,
  };
  late final Map<String, bool> _checked = {
    for (final field in widget.entry.elicitFields)
      if (field.type == 'boolean') field.key: field.defaultValue == 'true',
  };

  @override
  void dispose() {
    for (final controller in _text.values) {
      controller.dispose();
    }
    super.dispose();
  }

  void _submit() {
    final content = <String, Object?>{};
    for (final field in widget.entry.elicitFields) {
      if (field.type == 'boolean') {
        content[field.key] = _checked[field.key] ?? false;
      } else if (field.options.isNotEmpty) {
        content[field.key] = _choice[field.key];
      } else if (field.type == 'number' || field.type == 'integer') {
        content[field.key] =
            num.tryParse(_text[field.key]?.text.trim() ?? '') ?? 0;
      } else {
        content[field.key] = _text[field.key]?.text ?? '';
      }
    }
    widget.onSubmit(content);
  }

  @override
  Widget build(BuildContext context) {
    final message = widget.entry.elicitMessage;
    return _ApprovalFrame(
      title: message.isEmpty ? '需要你补充信息' : message,
      children: [
        for (final field in widget.entry.elicitFields) _buildField(field),
        Row(
          children: [
            LunacButton(
              label: '提交',
              tone: LunacButtonTone.primary,
              onPressed: _submit,
            ),
            const SizedBox(width: 8),
            LunacButton(
              label: '取消',
              tone: LunacButtonTone.danger,
              onPressed: widget.onCancel,
            ),
          ],
        ),
      ],
    );
  }

  Widget _buildField(ElicitField field) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Row(
        children: [
          SizedBox(
            width: 120,
            child: Text(
              '${field.label}${field.required ? ' *' : ''}',
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textDim, fontSize: 12),
            ),
          ),
          Expanded(child: _buildControl(field)),
        ],
      ),
    );
  }

  Widget _buildControl(ElicitField field) {
    if (field.type == 'boolean') {
      return Align(
        alignment: Alignment.centerLeft,
        child: SizedBox(
          height: 24,
          child: Checkbox(
            value: _checked[field.key] ?? false,
            visualDensity: VisualDensity.compact,
            materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
            activeColor: LunacColors.accent,
            onChanged: (value) =>
                setState(() => _checked[field.key] = value ?? false),
          ),
        ),
      );
    }
    if (field.options.isNotEmpty) {
      return DropdownButtonHideUnderline(
        child: DropdownButton<String>(
          value: _choice[field.key],
          isDense: true,
          dropdownColor: LunacColors.surface,
          style: TextStyle(color: LunacColors.text, fontSize: 12),
          items: [
            for (final option in field.options)
              DropdownMenuItem(value: option, child: Text(option)),
          ],
          onChanged: (value) =>
              setState(() => _choice[field.key] = value ?? _choice[field.key]!),
        ),
      );
    }
    final numeric = field.type == 'number' || field.type == 'integer';
    return SizedBox(
      height: 26,
      child: TextField(
        controller: _text[field.key],
        style: TextStyle(color: LunacColors.text, fontSize: 12),
        cursorColor: LunacColors.accent,
        keyboardType: numeric ? TextInputType.number : TextInputType.text,
        // 表单行高固定在 26px：共享口径里只把内边距收窄，描边 / 底色仍同源。
        decoration: lunacInputDecoration(
          hintText: field.description,
          fillColor: LunacColors.surfaceHover,
          contentPadding: const EdgeInsets.symmetric(
            horizontal: 8,
            vertical: 6,
          ),
        ),
      ),
    );
  }
}

/// 项目 MCP 信任卡：`.mcp.json` 要在本机拉起这些命令，用户先点头。
class _TrustCard extends StatelessWidget {
  const _TrustCard({required this.entry, required this.onDecide});

  final ChatEntry entry;

  /// `(是否放行, 是否始终信任)`。
  final void Function(bool allow, bool remember) onDecide;

  @override
  Widget build(BuildContext context) {
    return _ApprovalFrame(
      title: '项目要启动这些 MCP 服务器',
      children: [
        if (entry.trustProject.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: Text(
              entry.trustProject,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          ),
        for (final server in entry.trustServers)
          Padding(
            padding: const EdgeInsets.only(bottom: 4),
            child: Row(
              children: [
                Text(
                  server.name.isEmpty ? '未命名' : server.name,
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(width: 6),
                Text(
                  server.transport,
                  style: TextStyle(color: LunacColors.accent, fontSize: 10),
                ),
                const SizedBox(width: 6),
                Expanded(
                  child: Text(
                    server.target,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(color: LunacColors.textDim, fontSize: 11),
                  ),
                ),
              ],
            ),
          ),
        Padding(
          padding: EdgeInsets.only(top: 2),
          child: Text(
            '这些命令会在本机运行，请确认来源可信。',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        ),
        Row(
          children: [
            LunacButton(
              label: '仅本次',
              tone: LunacButtonTone.primary,
              onPressed: () => onDecide(true, false),
            ),
            const SizedBox(width: 8),
            LunacButton(
              label: '始终信任',
              tone: LunacButtonTone.primary,
              onPressed: () => onDecide(true, true),
            ),
            const SizedBox(width: 8),
            LunacButton(
              label: '拒绝',
              tone: LunacButtonTone.danger,
              onPressed: () => onDecide(false, false),
            ),
          ],
        ),
      ],
    );
  }
}

/// MCP sampling 授权卡：服务器要借本机模型；只有「允许（本会话）/ 拒绝」两档。
class _SamplingCard extends StatelessWidget {
  const _SamplingCard({required this.entry, required this.onDecide});

  final ChatEntry entry;
  final ValueChanged<bool> onDecide;

  @override
  Widget build(BuildContext context) {
    return _ApprovalFrame(
      title: 'MCP 服务器请求借用本机模型',
      borderColor: entry.samplingViaHttp ? LunacColors.danger : null,
      children: [
        if (entry.samplingViaHttp)
          Padding(
            padding: EdgeInsets.only(bottom: 6),
            child: Text(
              '这条请求由服务器经 HTTP 主动推来，请确认来源。',
              style: TextStyle(color: LunacColors.danger, fontSize: 11),
            ),
          ),
        Text(
          entry.samplingServer.isEmpty ? 'MCP' : entry.samplingServer,
          style: TextStyle(
            color: LunacColors.text,
            fontSize: 12,
            fontWeight: FontWeight.w600,
          ),
        ),
        const SizedBox(height: 2),
        Text(
          '消息 ${entry.samplingMessages} 条 · 最多 ${entry.samplingMaxTokens} tokens',
          style: TextStyle(color: LunacColors.textDim, fontSize: 11),
        ),
        Padding(
          padding: EdgeInsets.only(top: 4),
          child: Text(
            '允许后本会话内不再询问；重启后需重新确认。',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        ),
        Row(
          children: [
            LunacButton(
              label: '允许（本会话）',
              tone: LunacButtonTone.primary,
              onPressed: () => onDecide(true),
            ),
            const SizedBox(width: 8),
            LunacButton(
              label: '拒绝',
              tone: LunacButtonTone.danger,
              onPressed: () => onDecide(false),
            ),
          ],
        ),
      ],
    );
  }
}

/// 「始终允许」的安全边界：这些工具每一次都必须由人裁决，任何档位都不自动放行。
///
/// 与 `auto_approval.dart` 的名单保持同源；按钮直接不画，避免用户以为按下去就一劳永逸。
const Set<String> neverAlwaysAllowTools = {
  'AskUserQuestion',
  'ExitPlanMode',
  'Screenshot',
  'RunScript',
  'SetWorkspace',
  'CronCreate',
  'TaskEnqueue',
};

bool canAlwaysAllowTool(String? toolName) =>
    toolName != null &&
    toolName.trim().isNotEmpty &&
    !neverAlwaysAllowTools.contains(toolName);

String _inputText(Map<String, dynamic>? input, String key) {
  final value = input?[key];
  return value is String ? value.trim() : '';
}

String _firstInputText(Map<String, dynamic>? input, List<String> keys) {
  for (final key in keys) {
    final value = _inputText(input, key);
    if (value.isNotEmpty) {
      return value;
    }
  }
  return '';
}

String _oneLineText(String text) => text.trim().replaceAll(RegExp(r'\s+'), ' ');

String _baseNameOf(String path) {
  final normalized = path.replaceAll('\\', '/');
  final name = normalized.split('/').last;
  return name.isEmpty ? path : name;
}

/// `ApplyPatch` 的补丁头里列出的文件（`*** Add/Update/Delete File:`）。
List<String> applyPatchFileList(String patch) {
  final files = <String>[];
  for (final line in patch.split('\n')) {
    final match = RegExp(
      r'^\*\*\* (?:Add File|Update File|Delete File):\s*(.+)$',
    ).firstMatch(line.trimRight());
    final path = match?.group(1)?.trim();
    if (path != null && path.isNotEmpty && !files.contains(path)) {
      files.add(path);
    }
  }
  return files;
}

/// 审批卡标题里的「动作 · 目标」——例如 `修改文件 · pet.rs`、`执行命令 · PowerShell`。
String approvalActionTitle(ChatEntry entry) {
  final tool = (entry.toolName ?? '').trim();
  final input = entry.input;
  final label = switch (tool) {
    'Cmd' || 'PowerShell' || 'SandboxExec' => '执行命令',
    'Write' || 'Edit' || 'NotebookEdit' || 'ApplyPatch' => '修改文件',
    'Read' => '读取文件',
    'Glob' || 'Grep' => '检索文件',
    'SetWorkspace' => '切换工作区',
    'WebFetch' => '访问网页',
    'WebSearch' => '联网搜索',
    'CronCreate' => '创建定时任务',
    'TaskEnqueue' => '加入任务队列',
    'Agent' => '启动子代理',
    'AskUserQuestion' => '向你提问',
    _ => '需要你的确认',
  };
  String target = '';
  if (tool == 'Cmd' || tool == 'PowerShell' || tool == 'SandboxExec') {
    target = tool;
  } else if (tool == 'SetWorkspace') {
    target = _inputText(input, 'path');
  } else if (tool == 'ApplyPatch') {
    final files = applyPatchFileList(_inputText(input, 'patch'));
    target = files.length == 1
        ? _baseNameOf(files.single)
        : files.isEmpty
        ? ''
        : '${files.length} 个文件';
  } else if (tool == 'Glob' || tool == 'Grep') {
    target = _inputText(input, 'pattern');
  } else if (tool == 'WebFetch') {
    target = _inputText(input, 'url');
  } else if (tool == 'WebSearch') {
    target = _inputText(input, 'query');
  } else if (tool == 'CronCreate') {
    final schedule = input?['schedule'];
    if (schedule is Map) {
      final kind = '${schedule['kind'] ?? ''}';
      final every = schedule['everyMinutes'];
      final at = '${schedule['at'] ?? ''}';
      target = kind == 'daily' && at.isNotEmpty
          ? '每天 $at'
          : every is num
          ? '每 $every 分钟'
          : kind;
    }
  } else if (tool == 'TaskEnqueue') {
    target = _oneLineText(_inputText(input, 'prompt'));
  } else if (tool == 'Agent') {
    target = _firstInputText(input, const ['name', 'description']);
  } else {
    target = _firstInputText(input, const [
      'file_path',
      'notebook_path',
      'path',
      'name',
    ]);
    if (target.isNotEmpty && target.contains(RegExp(r'[\\/]'))) {
      target = _baseNameOf(target);
    }
  }
  if (target.isEmpty) {
    return tool.isEmpty ? label : '$label · $tool';
  }
  final single = _oneLineText(target);
  final clipped = single.length > 72 ? '${single.substring(0, 71)}…' : single;
  return '$label · $clipped';
}

/// 单个工具审批卡的 v1 风格版式（结构化参数 + 允许 / 始终允许 / 拒绝）。
class _ToolApprovalCard extends StatefulWidget {
  const _ToolApprovalCard({
    super.key,
    required this.entry,
    required this.why,
    required this.workspace,
    required this.onAllow,
    required this.onDeny,
    this.onAlwaysAllow,
  });

  final ChatEntry entry;

  /// 白箱结论（`为什么问我：…` 后半句）。
  final String why;
  final String workspace;
  final VoidCallback onAllow;
  final void Function(String reason) onDeny;
  final VoidCallback? onAlwaysAllow;

  @override
  State<_ToolApprovalCard> createState() => _ToolApprovalCardState();
}

class _ToolApprovalCardState extends State<_ToolApprovalCard> {
  final TextEditingController _reason = TextEditingController();

  @override
  void dispose() {
    _reason.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final entry = widget.entry;
    final riskPill = riskHintPill(entry.riskHint);
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 8),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(10),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(Icons.shield_outlined, size: 14, color: LunacColors.accent),
              const SizedBox(width: 6),
              Expanded(
                child: Text(
                  approvalActionTitle(entry),
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                    height: 1.35,
                  ),
                ),
              ),
              if (riskPill != null) ...[const SizedBox(width: 8), riskPill],
            ],
          ),
          if (widget.why.trim().isNotEmpty) ...[
            const SizedBox(height: 4),
            Text(
              '为什么问我：${widget.why}',
              style: TextStyle(
                color: LunacColors.textMuted,
                fontSize: 10.5,
                height: 1.4,
              ),
            ),
          ],
          const SizedBox(height: 8),
          _ApprovalParameters(entry: entry, workspace: widget.workspace),
          const SizedBox(height: 8),
          SizedBox(
            height: 28,
            child: TextField(
              controller: _reason,
              style: TextStyle(color: LunacColors.text, fontSize: 12),
              cursorColor: LunacColors.accent,
              decoration: lunacInputDecoration(
                hintText: '拒绝理由（可选）',
                fillColor: LunacColors.surfaceHover,
                contentPadding: const EdgeInsets.symmetric(
                  horizontal: 8,
                  vertical: 6,
                ),
              ),
            ),
          ),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              LunacButton(
                label: '允许',
                tone: LunacButtonTone.primary,
                onPressed: widget.onAllow,
              ),
              if (widget.onAlwaysAllow != null)
                LunacButton(
                  label: '始终允许',
                  tone: LunacButtonTone.secondary,
                  tooltip: '本会话内不再询问该工具（危险命令仍会询问）',
                  onPressed: widget.onAlwaysAllow,
                ),
              LunacButton(
                label: '拒绝',
                tone: LunacButtonTone.danger,
                onPressed: () => widget.onDeny(_reason.text.trim()),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

/// 审批卡的结构化参数区：命令块 / 文件卡 / 工作区卡 / 普通键值摘要，绝不倾倒原始 JSON。
class _ApprovalParameters extends StatelessWidget {
  const _ApprovalParameters({required this.entry, required this.workspace});

  final ChatEntry entry;
  final String workspace;

  @override
  Widget build(BuildContext context) {
    final tool = entry.toolName ?? '';
    final input = entry.input;
    if (tool == 'Cmd' || tool == 'PowerShell' || tool == 'SandboxExec') {
      final command = _inputText(input, 'command');
      if (command.isNotEmpty) {
        return _CommandBlock(command: command);
      }
    }
    if (tool == 'SetWorkspace') {
      return _WorkspaceSummary(entry: entry, workspace: workspace);
    }
    if (tool == 'Write' ||
        tool == 'Edit' ||
        tool == 'NotebookEdit' ||
        tool == 'ApplyPatch' ||
        tool == 'Read' ||
        tool == 'Glob' ||
        tool == 'Grep') {
      return _FileToolSummary(entry: entry);
    }
    return _GenericSummary(entry: entry);
  }
}

class _CommandBlock extends StatelessWidget {
  const _CommandBlock({required this.command});

  final String command;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          '命令',
          style: TextStyle(
            color: LunacColors.textMuted,
            fontSize: 10.5,
            fontWeight: FontWeight.w600,
          ),
        ),
        const SizedBox(height: 3),
        Container(
          width: double.infinity,
          padding: const EdgeInsets.all(8),
          decoration: BoxDecoration(
            color: LunacColors.surface,
            border: Border.all(color: LunacColors.divider),
            borderRadius: BorderRadius.circular(6),
          ),
          child: SelectableText(
            command,
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 11.5,
              height: 1.45,
              fontFamily: 'Consolas',
            ),
          ),
        ),
      ],
    );
  }
}

class _WorkspaceSummary extends StatelessWidget {
  const _WorkspaceSummary({required this.entry, required this.workspace});

  final ChatEntry entry;
  final String workspace;

  @override
  Widget build(BuildContext context) {
    final target = _inputText(entry.input, 'path');
    final reason = _inputText(entry.input, 'reason');
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        _ChipLine(
          icon: Icons.folder_open_outlined,
          label: '当前',
          value: workspace.isEmpty ? '默认' : workspace,
          muted: true,
        ),
        const SizedBox(height: 4),
        _ChipLine(
          icon: Icons.drive_file_move_outline,
          label: '目标',
          value: target.isEmpty ? (entry.detail ?? '') : target,
        ),
        if (reason.isNotEmpty) ...[
          const SizedBox(height: 4),
          Text(
            '原因：$reason',
            style: TextStyle(
              color: LunacColors.textMuted,
              fontSize: 11,
              height: 1.4,
            ),
          ),
        ],
      ],
    );
  }
}

class _ChipLine extends StatelessWidget {
  const _ChipLine({
    required this.icon,
    required this.label,
    required this.value,
    this.muted = false,
  });

  final IconData icon;
  final String label;
  final String value;
  final bool muted;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 5),
      decoration: BoxDecoration(
        color: muted ? LunacColors.surface : LunacColors.surfaceHover,
        border: Border.all(
          color: muted ? LunacColors.divider : LunacColors.border,
        ),
        borderRadius: BorderRadius.circular(6),
      ),
      child: Row(
        children: [
          Icon(
            icon,
            size: 13,
            color: muted ? LunacColors.textMuted : LunacColors.accent,
          ),
          const SizedBox(width: 6),
          Text(
            '$label：',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
          Expanded(
            child: Tooltip(
              message: value,
              child: Text(
                value,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  color: muted ? LunacColors.textMuted : LunacColors.text,
                  fontSize: 11.5,
                  fontWeight: muted ? FontWeight.w400 : FontWeight.w600,
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _FileToolSummary extends StatelessWidget {
  const _FileToolSummary({required this.entry});

  final ChatEntry entry;

  @override
  Widget build(BuildContext context) {
    final tool = entry.toolName ?? '';
    final input = entry.input;
    final path = _firstInputText(input, const [
      'file_path',
      'notebook_path',
      'path',
    ]);
    final pattern = _inputText(input, 'pattern');
    final files = tool == 'ApplyPatch'
        ? applyPatchFileList(_inputText(input, 'patch'))
        : const <String>[];
    final title = tool == 'ApplyPatch'
        ? files.length <= 1
              ? (files.isEmpty ? '补丁' : _baseNameOf(files.single))
              : '${files.length} 个文件'
        : path.isNotEmpty
        ? _baseNameOf(path)
        : pattern.isNotEmpty
        ? pattern
        : '参数';
    final detail = _fileToolDetail(tool, input, files);
    final full = path.isNotEmpty ? path : pattern;
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 7),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border.all(color: LunacColors.divider),
        borderRadius: BorderRadius.circular(6),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(
            tool == 'Read' || tool == 'Glob' || tool == 'Grep'
                ? Icons.search
                : Icons.description_outlined,
            size: 14,
            color: LunacColors.accent,
          ),
          const SizedBox(width: 7),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Tooltip(
                  message: full.isEmpty ? title : full,
                  child: Text(
                    title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.text,
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
                if (detail.isNotEmpty) ...[
                  const SizedBox(height: 2),
                  Text(
                    detail,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10.5,
                      height: 1.4,
                    ),
                  ),
                ],
                if (files.length > 1) ...[
                  const SizedBox(height: 3),
                  Text(
                    files.map(_baseNameOf).join(' · '),
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.textDim,
                      fontSize: 10.5,
                    ),
                  ),
                ],
              ],
            ),
          ),
        ],
      ),
    );
  }

  String _fileToolDetail(
    String tool,
    Map<String, dynamic>? input,
    List<String> files,
  ) {
    switch (tool) {
      case 'Write':
        final content = _inputText(input, 'content');
        if (content.isEmpty) {
          return '写入新内容';
        }
        return '写入 ${content.split('\n').length} 行 · ${content.length} 字符';
      case 'Edit':
        final oldText = _inputText(input, 'old_string');
        final newText = _inputText(input, 'new_string');
        final all = input?['replace_all'] == true;
        final summary = all ? '替换全部匹配' : '替换 1 处';
        if (oldText.isEmpty) {
          return summary;
        }
        return '$summary · ${_oneLineText(oldText).length} 字符 → '
            '${_oneLineText(newText).length} 字符';
      case 'NotebookEdit':
        final mode = _firstInputText(input, const ['edit_mode']);
        return mode.isEmpty ? '编辑笔记本单元格' : '单元格操作：$mode';
      case 'ApplyPatch':
        final patch = _inputText(input, 'patch');
        final added = patch
            .split('\n')
            .where((line) => line.startsWith('+') && !line.startsWith('+++'))
            .length;
        final removed = patch
            .split('\n')
            .where((line) => line.startsWith('-') && !line.startsWith('---'))
            .length;
        return '${files.length} 个文件 · +$added -$removed';
      case 'Read':
        return '读取该文件内容';
      case 'Glob':
        return '按通配符查找文件';
      case 'Grep':
        return '在文件内容里检索匹配';
      default:
        return '';
    }
  }
}

class _GenericSummary extends StatelessWidget {
  const _GenericSummary({required this.entry});

  final ChatEntry entry;

  /// 这些字段要么已在标题 / 文件卡里，要么是超长正文，不重复铺开。
  static const Set<String> _skip = {
    'command',
    'file_path',
    'notebook_path',
    'path',
    'content',
    'old_string',
    'new_string',
    'patch',
  };

  @override
  Widget build(BuildContext context) {
    final input = entry.input;
    if (input == null || input.isEmpty) {
      final detail = (entry.detail ?? '').trim();
      if (detail.isEmpty) {
        return const SizedBox.shrink();
      }
      return Text(
        _oneLineText(detail),
        style: TextStyle(color: LunacColors.textDim, fontSize: 11.5),
      );
    }
    final rows = <Widget>[];
    for (final item in input.entries) {
      if (_skip.contains(item.key)) {
        continue;
      }
      final value = item.value;
      if (value is! String && value is! num && value is! bool) {
        continue;
      }
      final text = _oneLineText('$value');
      if (text.isEmpty) {
        continue;
      }
      rows.add(
        Padding(
          padding: const EdgeInsets.only(bottom: 3),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              SizedBox(
                width: 88,
                child: Text(
                  item.key,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
                ),
              ),
              Expanded(
                child: Text(
                  text.length > 240 ? '${text.substring(0, 239)}…' : text,
                  maxLines: 4,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: LunacColors.textDim,
                    fontSize: 11.5,
                    height: 1.4,
                  ),
                ),
              ),
            ],
          ),
        ),
      );
      if (rows.length >= 6) {
        break;
      }
    }
    if (rows.isEmpty) {
      return Text(
        '该工具没有可摘要的参数；允许后按原参数执行。',
        style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
      );
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.start, children: rows);
  }
}

/// `AskUserQuestion` 的一个选项。
class AskQuestionOption {
  const AskQuestionOption({required this.label, this.description = ''});

  final String label;
  final String description;
}

/// `AskUserQuestion` 的一道题（与 core-agent 的入参同构）。
class AskQuestionSpec {
  const AskQuestionSpec({
    required this.question,
    required this.options,
    this.header = '',
    this.multiSelect = false,
  });

  final String header;
  final String question;
  final List<AskQuestionOption> options;
  final bool multiSelect;
}

/// 从审批请求的 `input['questions']` 解析题目；形状不对就返回空表（回落普通审批卡）。
List<AskQuestionSpec> askUserQuestionsOf(Map<String, dynamic>? input) {
  final raw = input?['questions'];
  if (raw is! List) {
    return const [];
  }
  final questions = <AskQuestionSpec>[];
  for (final item in raw) {
    if (item is! Map) {
      continue;
    }
    final question = '${item['question'] ?? ''}'.trim();
    if (question.isEmpty) {
      continue;
    }
    final options = <AskQuestionOption>[];
    final rawOptions = item['options'];
    if (rawOptions is List) {
      for (final option in rawOptions) {
        if (option is! Map) {
          continue;
        }
        final label = '${option['label'] ?? ''}'.trim();
        if (label.isEmpty) {
          continue;
        }
        options.add(
          AskQuestionOption(
            label: label,
            description: '${option['description'] ?? ''}'.trim(),
          ),
        );
      }
    }
    questions.add(
      AskQuestionSpec(
        header: '${item['header'] ?? ''}'.trim(),
        question: question,
        options: options,
        multiSelect: item['multiSelect'] == true,
      ),
    );
  }
  return questions;
}

/// 按 `core-agent::ask_user_question` 的口径构造 `answers`：
///   · 键 = 题目原文（`question`）；
///   · 单选 = 字符串，多选 = 字符串数组；
///   · 自定义补充文本与选中项合并，不丢任何一个。
Map<String, Object?> buildAskAnswers(
  List<AskQuestionSpec> questions,
  List<Set<String>> selectedLabels,
  List<String> customTexts,
) {
  final answers = <String, Object?>{};
  for (var i = 0; i < questions.length; i++) {
    final question = questions[i];
    final selected = i < selectedLabels.length
        ? selectedLabels[i].toList()
        : const <String>[];
    final custom = i < customTexts.length ? customTexts[i].trim() : '';
    if (question.multiSelect) {
      final values = <String>[...selected];
      if (custom.isNotEmpty && !values.contains(custom)) {
        values.add(custom);
      }
      if (values.isNotEmpty) {
        answers[question.question] = values;
      }
    } else {
      final base = selected.isEmpty ? '' : selected.first;
      final value = base.isEmpty
          ? custom
          : custom.isEmpty
          ? base
          : '$base（$custom）';
      if (value.isNotEmpty) {
        answers[question.question] = value;
      }
    }
  }
  return answers;
}

/// 已提交回执的摘要：只展示用户的选择，**绝不**回显原始 JSON。
String askAnswersSummary(Map<String, Object?>? answers) {
  if (answers == null || answers.isEmpty) {
    return '未记录';
  }
  final parts = <String>[];
  for (final value in answers.values) {
    if (value is List) {
      parts.add(value.map((item) => '$item').join('、'));
    } else {
      parts.add('$value');
    }
  }
  final text = _oneLineText(parts.join(' · '));
  return text.length > 96 ? '${text.substring(0, 95)}…' : text;
}

/// `AskUserQuestion` 的交互卡：单选 / 多选 / 自定义补充 + 结构化提交。
class _AskUserQuestionCard extends StatefulWidget {
  const _AskUserQuestionCard({
    super.key,
    required this.entry,
    required this.questions,
    required this.onSubmit,
    required this.onCancel,
  });

  final ChatEntry entry;
  final List<AskQuestionSpec> questions;
  final ValueChanged<Map<String, Object?>> onSubmit;
  final VoidCallback onCancel;

  @override
  State<_AskUserQuestionCard> createState() => _AskUserQuestionCardState();
}

class _AskUserQuestionCardState extends State<_AskUserQuestionCard> {
  late final List<TextEditingController> _custom = [
    for (final _ in widget.questions) TextEditingController(),
  ];
  late final List<Set<String>> _selected = [
    for (final _ in widget.questions) <String>{},
  ];

  /// CMD-079：多题只显示一页。选项 / 补充文本按题目索引保存，翻页不丢。
  int _page = 0;

  int get _pageCount => widget.questions.length;

  bool get _isLastPage => _page >= _pageCount - 1;

  @override
  void dispose() {
    for (final controller in _custom) {
      controller.dispose();
    }
    super.dispose();
  }

  bool get _canSubmit {
    for (var i = 0; i < widget.questions.length; i++) {
      final custom = _custom[i].text.trim();
      if (_selected[i].isEmpty && custom.isEmpty) {
        return false;
      }
    }
    return true;
  }

  void _toggle(int index, String label) {
    final question = widget.questions[index];
    setState(() {
      if (question.multiSelect) {
        if (!_selected[index].remove(label)) {
          _selected[index].add(label);
        }
      } else {
        _selected[index]
          ..clear()
          ..add(label);
      }
    });
  }

  void _submit() {
    final answers = buildAskAnswers(widget.questions, _selected, [
      for (final controller in _custom) controller.text,
    ]);
    if (answers.isEmpty) {
      return;
    }
    widget.onSubmit(answers);
  }

  @override
  Widget build(BuildContext context) {
    if (widget.questions.isEmpty) {
      return const SizedBox.shrink();
    }
    final page = _page.clamp(0, _pageCount - 1);
    final question = widget.questions[page];
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 8),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(10),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(
                Icons.question_answer_outlined,
                size: 14,
                color: LunacColors.accent,
              ),
              const SizedBox(width: 6),
              Expanded(
                child: Text(
                  'AI 想先确认几件事',
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              if (_pageCount > 1)
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 6,
                    vertical: 2,
                  ),
                  decoration: BoxDecoration(
                    color: LunacColors.surfaceHover,
                    borderRadius: BorderRadius.circular(4),
                  ),
                  child: Text(
                    '${page + 1} / $_pageCount',
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 10.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
            ],
          ),
          const SizedBox(height: 6),
          // CMD-079：一次只显示一道题，翻页不丢已勾选项与补充文本。
          _buildQuestion(page, question),
          const SizedBox(height: 10),
          Row(
            children: [
              if (page > 0) ...[
                LunacButton(
                  label: '上一页',
                  tone: LunacButtonTone.secondary,
                  compact: true,
                  onPressed: () => setState(() => _page = page - 1),
                ),
                const SizedBox(width: 8),
              ],
              if (!_isLastPage)
                LunacButton(
                  label: '下一页',
                  tone: LunacButtonTone.secondary,
                  compact: true,
                  onPressed: () => setState(() => _page = page + 1),
                ),
              if (_isLastPage)
                LunacButton(
                  label: '提交回答',
                  tone: LunacButtonTone.primary,
                  onPressed: _canSubmit ? _submit : null,
                ),
              const SizedBox(width: 8),
              LunacButton(
                label: '取消',
                tone: LunacButtonTone.secondary,
                onPressed: widget.onCancel,
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildQuestion(int index, AskQuestionSpec question) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (question.header.isNotEmpty)
          Container(
            margin: const EdgeInsets.only(bottom: 4),
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
            decoration: BoxDecoration(
              color: LunacColors.accent.withValues(alpha: 0.12),
              border: Border.all(
                color: LunacColors.accent.withValues(alpha: 0.45),
              ),
              borderRadius: BorderRadius.circular(4),
            ),
            child: Text(
              question.header,
              style: TextStyle(
                color: LunacColors.accent,
                fontSize: 10,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
        Text(
          question.question,
          style: TextStyle(
            color: LunacColors.text,
            fontSize: 12.5,
            fontWeight: FontWeight.w600,
            height: 1.4,
          ),
        ),
        const SizedBox(height: 5),
        for (final option in question.options)
          _buildOption(index, question, option),
        const SizedBox(height: 4),
        SizedBox(
          height: 28,
          child: TextField(
            controller: _custom[index],
            style: TextStyle(color: LunacColors.text, fontSize: 12),
            cursorColor: LunacColors.accent,
            onChanged: (_) => setState(() {}),
            decoration: lunacInputDecoration(
              hintText: '其它 / 补充说明（可选）',
              fillColor: LunacColors.surfaceHover,
              contentPadding: const EdgeInsets.symmetric(
                horizontal: 8,
                vertical: 6,
              ),
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildOption(
    int index,
    AskQuestionSpec question,
    AskQuestionOption option,
  ) {
    final selected = _selected[index].contains(option.label);
    return Padding(
      padding: const EdgeInsets.only(bottom: 4),
      child: InkWell(
        borderRadius: BorderRadius.circular(7),
        onTap: () => _toggle(index, option.label),
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 7),
          decoration: BoxDecoration(
            color: selected
                ? LunacColors.accent.withValues(alpha: 0.10)
                : LunacColors.surface,
            border: Border.all(
              color: selected ? LunacColors.accent : LunacColors.divider,
            ),
            borderRadius: BorderRadius.circular(7),
          ),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(
                question.multiSelect
                    ? (selected
                          ? Icons.check_box_outlined
                          : Icons.check_box_outline_blank)
                    : (selected
                          ? Icons.radio_button_checked
                          : Icons.radio_button_unchecked),
                size: 15,
                color: selected ? LunacColors.accent : LunacColors.textMuted,
              ),
              const SizedBox(width: 7),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      option.label,
                      style: TextStyle(
                        color: LunacColors.text,
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                        height: 1.35,
                      ),
                    ),
                    if (option.description.isNotEmpty) ...[
                      const SizedBox(height: 1),
                      Text(
                        option.description,
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 10.5,
                          height: 1.4,
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// CMD-079：已回答的 `AskUserQuestion` 回执。
///
/// 形态是一个**可折叠下拉卡**：收起时只给一句摘要（`已回答 · N 个问题`），展开后
/// **单页分页**显示「原题 + 用户答案」，保留题目原文，绝不回显原始 JSON。
class _AnsweredAskCard extends StatefulWidget {
  const _AnsweredAskCard({super.key, required this.entry});

  final ChatEntry entry;

  @override
  State<_AnsweredAskCard> createState() => _AnsweredAskCardState();
}

class _AnsweredAskCardState extends State<_AnsweredAskCard> {
  bool _open = false;
  int _page = 0;

  List<AskQuestionSpec> get _questions =>
      askUserQuestionsOf(widget.entry.input);

  String get _title {
    final questions = _questions;
    if (questions.length > 1) {
      return '已回答 · ${questions.length} 个问题';
    }
    if (questions.length == 1) {
      final question = questions.first;
      final label = question.header.isNotEmpty
          ? question.header
          : question.question;
      final text = _oneLineText(label);
      return '已回答 · ${text.length > 40 ? '${text.substring(0, 39)}…' : text}';
    }
    return '已回答 · ${askAnswersSummary(widget.entry.askAnswers)}';
  }

  String _answerOf(AskQuestionSpec question) {
    final answers = widget.entry.askAnswers;
    if (answers == null) {
      return '';
    }
    final value = answers[question.question];
    if (value is List) {
      return value.map((item) => '$item').join('、');
    }
    return value == null ? '' : '$value';
  }

  @override
  Widget build(BuildContext context) {
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 6),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(8),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          InkWell(
            onTap: () => setState(() => _open = !_open),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
              child: Row(
                children: [
                  Icon(
                    Icons.check_circle_outline,
                    size: 14,
                    color: LunacColors.textMuted,
                  ),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Text(
                      _title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textDim,
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                  Icon(
                    _open ? Icons.expand_less : Icons.expand_more,
                    size: 15,
                    color: LunacColors.textMuted,
                  ),
                ],
              ),
            ),
          ),
          // 折叠态零渲染：展开才构建分页正文。
          if (_open)
            Container(
              width: double.infinity,
              padding: const EdgeInsets.fromLTRB(10, 0, 10, 8),
              decoration: BoxDecoration(
                border: Border(top: BorderSide(color: LunacColors.divider)),
              ),
              child: _buildBody(),
            ),
        ],
      ),
    );
  }

  Widget _buildBody() {
    final questions = _questions;
    if (questions.isEmpty) {
      return Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Text(
          askAnswersSummary(widget.entry.askAnswers),
          style: TextStyle(color: LunacColors.text, fontSize: 12),
        ),
      );
    }
    final total = questions.length;
    final page = _page.clamp(0, total - 1);
    final question = questions[page];
    final answer = _answerOf(question);
    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _answeredLine('问题', question.question),
          const SizedBox(height: 6),
          _answeredLine('回答', answer.isEmpty ? '未记录' : answer),
          if (total > 1) ...[
            const SizedBox(height: 8),
            Row(
              children: [
                if (page > 0)
                  LunacButton(
                    label: '上一页',
                    tone: LunacButtonTone.secondary,
                    compact: true,
                    onPressed: () => setState(() => _page = page - 1),
                  )
                else
                  const SizedBox.shrink(),
                const SizedBox(width: 8),
                if (page < total - 1)
                  LunacButton(
                    label: '下一页',
                    tone: LunacButtonTone.secondary,
                    compact: true,
                    onPressed: () => setState(() => _page = page + 1),
                  ),
                const Spacer(),
                Text(
                  '${page + 1} / $total',
                  style: TextStyle(
                    color: LunacColors.textMuted,
                    fontSize: 10.5,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ],
            ),
          ],
        ],
      ),
    );
  }

  Widget _answeredLine(String label, String text) {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Container(
          margin: const EdgeInsets.only(top: 1),
          padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1),
          decoration: BoxDecoration(
            color: LunacColors.surfaceHover,
            borderRadius: BorderRadius.circular(4),
          ),
          child: Text(
            label,
            style: TextStyle(
              color: LunacColors.textMuted,
              fontSize: 10,
              fontWeight: FontWeight.w600,
            ),
          ),
        ),
        const SizedBox(width: 6),
        Expanded(
          child: Text(
            text,
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 12,
              height: 1.4,
            ),
          ),
        ),
      ],
    );
  }
}

/// 测试入口：单独挂一张交互问答卡（真实面板里由 `ChatPanel` 按工具名挂载）。
Widget debugAskUserQuestionCard({
  required ChatEntry entry,
  required ValueChanged<Map<String, Object?>> onSubmit,
  VoidCallback? onCancel,
}) => _AskUserQuestionCard(
  entry: entry,
  questions: askUserQuestionsOf(entry.input),
  onSubmit: onSubmit,
  onCancel: onCancel ?? () {},
);

/// 批量命令审批卡（2026-11-14，用户要求）。
///
/// 形态：**一张**大卡片，顶部一行「N 个命令需要你的确认」+「全部允许 / 全部取消」；
/// 下面每行一个命令 —— 工具名 + 省略成一行的命令原文 + ✓ / ×。
/// 勾掉 / 叉掉某一条后，那一条从列表里消失（由外层过滤 `handled` 实现）。
class _ApprovalGroup extends StatelessWidget {
  const _ApprovalGroup({
    super.key,
    required this.entries,
    required this.onAllow,
    required this.onDeny,
    required this.onAllowAll,
    required this.onDenyAll,
  });

  final List<ChatEntry> entries;
  final ValueChanged<ChatEntry> onAllow;
  final ValueChanged<ChatEntry> onDeny;
  final VoidCallback onAllowAll;
  final VoidCallback onDenyAll;

  @override
  Widget build(BuildContext context) {
    final hasWorkspace = entries.any((e) => e.toolName == 'SetWorkspace');
    // CMD-064：只有「这一批就是一次切换工作区」时才用那句专属标题。混着其它命令时
    // 用准确条数，**不能**让批量标题把真正的命令藏起来（用户会以为只批一个切换）。
    final onlyWorkspace =
        entries.length == 1 && entries.single.toolName == 'SetWorkspace';
    final title = onlyWorkspace
        ? '模型请求切换工作区'
        : hasWorkspace
        ? '${entries.length} 项需要你的确认（含切换工作区）'
        : '${entries.length} 个命令需要你的确认';
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 8),
      padding: const EdgeInsets.fromLTRB(12, 10, 12, 8),
      decoration: BoxDecoration(
        color: LunacColors.background,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(10),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Icon(Icons.shield_outlined, size: 14, color: LunacColors.accent),
              const SizedBox(width: 6),
              Expanded(
                child: Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 4),
          Wrap(
            spacing: 6,
            alignment: WrapAlignment.end,
            children: [
              LunacButton(
                label: '全部允许',
                tone: LunacButtonTone.primary,
                compact: true,
                onPressed: onAllowAll,
              ),
              LunacButton(
                label: '全部取消',
                tone: LunacButtonTone.danger,
                compact: true,
                onPressed: onDenyAll,
              ),
            ],
          ),
          Divider(height: 10, color: LunacColors.divider),
          for (final entry in entries) _buildRow(entry),
        ],
      ),
    );
  }

  Widget _buildRow(ChatEntry entry) {
    final name = switch (entry.toolName) {
      'Cmd' || 'PowerShell' || 'SandboxExec' => '执行命令',
      'Write' || 'Edit' || 'NotebookEdit' || 'ApplyPatch' => '修改文件',
      'Read' => '读取文件',
      'Glob' || 'Grep' => '检索文件',
      'SetWorkspace' => '切换工作区',
      'CronCreate' => '定时任务',
      'TaskEnqueue' => '任务队列',
      final other when other != null && other.isNotEmpty => other,
      _ => '工具',
    };
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Row(
        children: [
          SizedBox(
            width: 76,
            child: Text(
              name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textDim, fontSize: 11.5),
            ),
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Tooltip(
              // 悬停看到的是**完整**命令（一行化），而不是被截到 400 字的 detail。
              message: _approvalSummary(entry),
              child: Text(
                _approvalSummary(entry),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(color: LunacColors.textMuted, fontSize: 11.5),
              ),
            ),
          ),
          IconButton(
            tooltip: '允许',
            icon: const Icon(Icons.check, size: 16),
            color: LunacColors.accent,
            visualDensity: VisualDensity.compact,
            constraints: const BoxConstraints(minWidth: 30, minHeight: 28),
            padding: EdgeInsets.zero,
            onPressed: () => onAllow(entry),
          ),
          IconButton(
            tooltip: '取消',
            icon: const Icon(Icons.close, size: 16),
            color: LunacColors.danger,
            visualDensity: VisualDensity.compact,
            constraints: const BoxConstraints(minWidth: 30, minHeight: 28),
            padding: EdgeInsets.zero,
            onPressed: () => onDeny(entry),
          ),
        ],
      ),
    );
  }
}

/// 审批行的一行摘要：命令类取 `command`，其余取第一个非空字符串值，最后压成一行。
String _approvalSummary(ChatEntry entry) {
  String oneLine(String text) => text.trim().replaceAll(RegExp(r'\s+'), ' ');
  // CMD-064：命令类直接取**完整**入参 —— `entry.detail` 被 `compactJson` 截到 400 字，
  // 审批行只剩半条命令（forbidden #26）。其余工具才走下面的压缩 JSON 解析。
  final rawCommand = entry.input?['command'];
  if (rawCommand is String && rawCommand.trim().isNotEmpty) {
    return oneLine(rawCommand);
  }
  final detail = (entry.detail ?? '').trim();
  if (detail.isEmpty) {
    return '';
  }
  try {
    final value = jsonDecode(detail);
    if (value is Map) {
      if (entry.toolName == 'SetWorkspace') {
        final path = value['path'];
        if (path is String && path.trim().isNotEmpty) {
          return oneLine(path);
        }
      }
      final command = value['command'];
      if (command is String && command.trim().isNotEmpty) {
        return oneLine(command);
      }
      for (final item in value.values) {
        if (item is String && item.trim().isNotEmpty) {
          return oneLine(item);
        }
      }
    }
  } catch (_) {
    // 不是 JSON：原样压成一行。
  }
  return oneLine(detail);
}
