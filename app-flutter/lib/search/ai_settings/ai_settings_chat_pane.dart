part of '../ai_settings_panel.dart';

// 「工具」「人格」两栏 —— 原对话面板输入栏「更多设置」里剩下的两页。
//
// CMD-080：原来的「权限」「工作区」两栏已下线：
//   · 命令审批方式就在输入卡右下角切换（保存 `runMode`），不再占一整栏；
//   · 工作区由预览区 / 对话里的 `SetWorkspace` 审批卡负责，AI 设置不再重复一张表单；
//   · 全局「打开思考」开关由模型级 `thinkingEffort` 取代（模型栏 / 输入栏都能选）。
//
// 行为没变：仍然「保存后重启 AI」才生效；重启改成回调对话面板，由它决定时机
// （CMD-053：绝不半路杀 agent）。

extension _AiSettingsChatPane on _AiSettingsPanelState {
  /// 保存一组设置：写盘 -> 重读 -> 提示 -> 请求对话面板重启 agent。
  ///
  /// [notice] 会带进对话面板顶部的那条系统提示（重启是有感事件，不该静默发生）。
  void _applySettings(
    Map<String, Object?> patch,
    String notice, {
    bool restart = true,
  }) {
    final error = saveChatSettings(patch);
    if (!mounted) {
      return;
    }
    if (error != null) {
      _message = error;
      _messageError = true;
      return;
    }
    _settings = readChatSettings();
    _message = notice;
    _messageError = false;
    if (restart) {
      widget.onRequestAgentRestart?.call(notice: notice);
    }
  }

  void _saveTools() {
    final candidates = _settings.toolCandidates;
    // 保留用户手写、但不在候选表里的名字（v1 也允许任意自定义名）。
    final list = <String>[
      for (final name in _toolsOff)
        if (!candidates.contains(name)) name,
      for (final name in candidates)
        if (_toolsOff.contains(name)) name,
    ];
    _applySettings({'toolBlacklist': list}, '已保存，AI Agent 已重启');
  }

  /// 「人格」栏（CMD-081）：与「模型」栏同构的列表式管理。
  ///
  /// 每行是 `config/personas.json` 里的一条；点一行按它的作用域激活，
  /// 右侧铅笔 / 垃圾桶编辑与删除，左上角 `+ 新增人格` 打开独立编辑器。
  Widget _buildPersonaPane() {
    final personas = _personaStore.personas;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            _SettingsButton(
              key: const ValueKey('ai-persona-add-btn'),
              label: '+ 新增人格',
              onPressed: () => _openPersonaEditor(),
            ),
            const Spacer(),
            Text(
              '共 ${personas.length} 个人格',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          ],
        ),
        if (_personaMessage != null) ...[
          const SizedBox(height: 6),
          Text(
            _personaMessage!,
            key: const ValueKey('ai-persona-message'),
            style: TextStyle(
              color: _personaError ? LunacColors.danger : LunacColors.textMuted,
              fontSize: 11,
            ),
          ),
        ],
        const SizedBox(height: 8),
        if (personas.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: Text(
              '还没有保存的人格。',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          ),
        for (final persona in personas)
          _buildPersonaRow(
            persona,
            activeAi:
                persona.id == _personaStore.activeAiId &&
                _personaApplies(persona, 'ai'),
            activePet:
                persona.id == _personaStore.activePetId &&
                _personaApplies(persona, 'pet'),
          ),
        _hint('保存到 config/personas.json；点一行切换人格，改动在下次启动 AI 时生效。'),
      ],
    );
  }

  Widget _buildPersonaRow(
    PersonaPreset persona, {
    required bool activeAi,
    required bool activePet,
  }) {
    final active = activeAi || activePet;
    final role = persona.role.trim();
    final prompt = persona.prompt.trim().replaceAll(RegExp(r'\s+'), ' ');
    final preview = role.isNotEmpty
        ? role
        : (prompt.isNotEmpty ? prompt : '未填写角色定位');
    return Container(
      key: ValueKey('ai-persona-row-${persona.id}'),
      margin: const EdgeInsets.only(bottom: 5),
      decoration: BoxDecoration(
        color: active
            ? LunacColors.accent.withValues(alpha: 0.10)
            : LunacColors.surface,
        border: Border.all(
          color: active ? LunacColors.accent : LunacColors.border,
        ),
        borderRadius: BorderRadius.circular(8),
      ),
      child: InkWell(
        borderRadius: BorderRadius.circular(8),
        onTap: () => _activatePersonaPreset(persona),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 7, 4, 7),
          child: Row(
            children: [
              SizedBox(
                width: 18,
                child: active
                    ? Icon(
                        Icons.check_circle,
                        size: 14,
                        color: LunacColors.accent,
                      )
                    : Icon(
                        Icons.person_outline,
                        size: 14,
                        color: LunacColors.textMuted,
                      ),
              ),
              const SizedBox(width: 4),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Row(
                      children: [
                        Flexible(
                          child: Text(
                            _personaDisplayName(persona),
                            key: ValueKey('ai-persona-name-${persona.id}'),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: LunacColors.text,
                              fontSize: 12.5,
                              fontWeight: active
                                  ? FontWeight.w600
                                  : FontWeight.w400,
                            ),
                          ),
                        ),
                        const SizedBox(width: 6),
                        _personaPill(
                          _personaScopeLabel(persona.scope),
                          key: ValueKey('ai-persona-scope-${persona.id}'),
                        ),
                        if (activeAi) ...[
                          const SizedBox(width: 4),
                          _personaPill(
                            'AI 当前',
                            key: ValueKey('ai-persona-active-ai-${persona.id}'),
                          ),
                        ],
                        if (activePet) ...[
                          const SizedBox(width: 4),
                          _personaPill(
                            '桌宠 当前',
                            key: ValueKey(
                              'ai-persona-active-pet-${persona.id}',
                            ),
                          ),
                        ],
                      ],
                    ),
                    const SizedBox(height: 1),
                    Text(
                      preview,
                      key: ValueKey('ai-persona-preview-${persona.id}'),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 10.5,
                      ),
                    ),
                  ],
                ),
              ),
              IconButton(
                key: ValueKey('ai-persona-edit-${persona.id}'),
                tooltip: '编辑人格',
                icon: const Icon(Icons.edit_outlined, size: 15),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                onPressed: () => _openPersonaEditor(persona),
              ),
              IconButton(
                key: ValueKey('ai-persona-delete-${persona.id}'),
                tooltip: '删除人格',
                icon: const Icon(Icons.delete_outline, size: 15),
                color: LunacColors.textMuted,
                visualDensity: VisualDensity.compact,
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                onPressed: () => _deletePersona(persona),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _personaPill(String text, {Key? key}) {
    return Container(
      key: key,
      padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1),
      decoration: BoxDecoration(
        color: LunacColors.accent.withValues(alpha: 0.14),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Text(
        text,
        style: TextStyle(
          color: LunacColors.accent,
          fontSize: 9,
          fontWeight: FontWeight.w600,
        ),
      ),
    );
  }

  String _personaDisplayName(PersonaPreset persona) {
    final name = persona.name.trim();
    if (name.isNotEmpty) {
      return name;
    }
    return persona.id.isEmpty ? '未命名人格' : persona.id;
  }

  String _personaScopeLabel(String scope) => switch (scope) {
    'pet' => '桌宠',
    'both' => '通用',
    _ => 'AI',
  };

  bool _personaApplies(PersonaPreset persona, String scope) =>
      persona.scope == scope || persona.scope == 'both';

  /// 点一行：按预设的作用域激活（`both` 同时激活 AI 与桌宠）。
  void _activatePersonaPreset(PersonaPreset persona) {
    final store = _personaStore;
    final scopes = <String>[
      if (_personaApplies(persona, 'ai')) 'ai',
      if (_personaApplies(persona, 'pet')) 'pet',
    ];
    if (scopes.isEmpty) {
      return;
    }
    String? error;
    if (widget.debugPersonas == null) {
      for (final scope in scopes) {
        final result = activatePersona(scope: scope, id: persona.id);
        error ??= result;
      }
    }
    if (error != null) {
      _rebuild(() {
        _personaError = true;
        _personaMessage = '切换人格失败：$error';
      });
      return;
    }
    final next = widget.debugPersonas != null
        ? PersonaStore(
            activeAiId: scopes.contains('ai') ? persona.id : store.activeAiId,
            activePetId: scopes.contains('pet')
                ? persona.id
                : store.activePetId,
            personas: store.personas,
          )
        : readPersonas();
    _rebuild(() {
      _personaStore = next;
      _personaError = false;
      _personaMessage = '已切换人格：${_personaDisplayName(persona)}';
    });
    widget.onSettingsChanged?.call();
    widget.onRequestAgentRestart?.call(
      notice: '已切换人格：${_personaDisplayName(persona)}',
    );
  }

  /// 删除一个人格；最后一个不允许删（否则人格库会空掉）。
  void _deletePersona(PersonaPreset persona) {
    if (_personaStore.personas.length <= 1) {
      _rebuild(() {
        _personaError = true;
        _personaMessage = '至少要保留一个人格';
      });
      return;
    }
    final personas = List<PersonaPreset>.of(_personaStore.personas)
      ..removeWhere((item) => item.id == persona.id);
    _persistPersonas(
      personas,
      notice: '已删除人格：${_personaDisplayName(persona)}',
    );
  }

  /// 新增 / 编辑：打开独立模态（名称 / 作用域 / 角色 / 提示词 / 思考力度）。
  Future<void> _openPersonaEditor([PersonaPreset? initial]) async {
    final edited = await showDialog<PersonaPreset>(
      context: context,
      barrierColor: LunacColors.scrim,
      builder: (_) => _PersonaEditorDialog(initial: initial),
    );
    if (edited == null || !mounted) {
      return;
    }
    final personas = List<PersonaPreset>.of(_personaStore.personas);
    final index = personas.indexWhere((persona) => persona.id == edited.id);
    if (index >= 0) {
      personas[index] = edited;
    } else {
      personas.add(edited);
    }
    _persistPersonas(
      personas,
      notice: index >= 0
          ? '已保存人格：${_personaDisplayName(edited)}'
          : '已新增人格：${_personaDisplayName(edited)}',
    );
  }

  /// 整体落盘人格库，并修正被删掉的 active id。
  void _persistPersonas(
    List<PersonaPreset> personas, {
    required String notice,
  }) {
    if (personas.isEmpty) {
      _rebuild(() {
        _personaError = true;
        _personaMessage = '至少要保留一个人格';
      });
      return;
    }
    var activeAiId = _personaStore.activeAiId;
    var activePetId = _personaStore.activePetId;
    if (!personas.any(
      (persona) => persona.id == activeAiId && _personaApplies(persona, 'ai'),
    )) {
      activeAiId = personas
          .firstWhere(
            (persona) => _personaApplies(persona, 'ai'),
            orElse: () => const PersonaPreset(id: ''),
          )
          .id;
    }
    if (!personas.any(
      (persona) => persona.id == activePetId && _personaApplies(persona, 'pet'),
    )) {
      activePetId = personas
          .firstWhere(
            (persona) => _personaApplies(persona, 'pet'),
            orElse: () => const PersonaPreset(id: ''),
          )
          .id;
    }
    final store = PersonaStore(
      activeAiId: activeAiId,
      activePetId: activePetId,
      personas: personas,
    );
    final error = widget.debugPersonas == null ? savePersonas(store) : null;
    if (error != null) {
      _rebuild(() {
        _personaError = true;
        _personaMessage = error;
      });
      return;
    }
    _rebuild(() {
      _personaStore = widget.debugPersonas == null ? readPersonas() : store;
      _personaError = false;
      _personaMessage = notice;
    });
    widget.onSettingsChanged?.call();
    widget.onRequestAgentRestart?.call(notice: notice);
  }
}

/// 人格编辑模态（CMD-081）：新增 / 编辑共用，版式对齐模型编辑器。
class _PersonaEditorDialog extends StatefulWidget {
  const _PersonaEditorDialog({this.initial});

  final PersonaPreset? initial;

  @override
  State<_PersonaEditorDialog> createState() => _PersonaEditorDialogState();
}

class _PersonaEditorDialogState extends State<_PersonaEditorDialog> {
  late final TextEditingController _name = TextEditingController(
    text: widget.initial?.name ?? '',
  );
  late final TextEditingController _role = TextEditingController(
    text: widget.initial?.role ?? '',
  );
  late final TextEditingController _prompt = TextEditingController(
    text: widget.initial?.prompt ?? '',
  );
  late String _scope = widget.initial?.scope.trim() ?? 'ai';
  late String _effort = widget.initial?.thinkingEffort.trim() ?? '';
  String? _message;

  @override
  void dispose() {
    _name.dispose();
    _role.dispose();
    _prompt.dispose();
    super.dispose();
  }

  void _save() {
    final name = _name.text.trim();
    if (name.isEmpty) {
      setState(() => _message = '名称不能为空');
      return;
    }
    Navigator.of(context).pop(
      PersonaPreset(
        id:
            widget.initial?.id ??
            'persona-${DateTime.now().microsecondsSinceEpoch}',
        name: name,
        scope: _scope,
        role: _role.text.trim(),
        prompt: _prompt.text,
        thinkingEffort: _effort,
        builtin: widget.initial?.builtin ?? false,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final body = <Widget>[
      _field('名称', _textField(_name, hint: '例如 严谨工程师', key: const ValueKey('persona-editor-name'))),
      _field(
        '作用域',
        Wrap(
          spacing: 6,
          runSpacing: 5,
          children: [
            for (final option in const [
              ('ai', 'AI'),
              ('pet', '桌宠'),
              ('both', '通用'),
            ])
              _chip(
                key: ValueKey('persona-editor-scope-${option.$1}'),
                label: option.$2,
                selected: _scope == option.$1,
                onTap: () => setState(() => _scope = option.$1),
              ),
          ],
        ),
      ),
      _field('角色定位', _textField(_role, hint: '你扮演什么角色', key: const ValueKey('persona-editor-role'))),
      _field(
        '特色提示词',
        Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Container(
              decoration: _editorBoxDecoration(),
              child: TextField(
                key: const ValueKey('persona-editor-prompt'),
                controller: _prompt,
                minLines: 4,
                maxLines: 8,
                maxLength: 8000,
                buildCounter:
                    (
                      context, {
                      required currentLength,
                      required isFocused,
                      maxLength,
                    }) => null,
                onChanged: (_) => setState(() {}),
                style: TextStyle(
                  color: LunacColors.text,
                  fontSize: 12,
                  height: 1.45,
                ),
                cursorColor: LunacColors.accent,
                decoration: _editorDecoration(hint: '这个角色怎么说话、守什么规矩'),
              ),
            ),
            const SizedBox(height: 3),
            Text(
              '${_prompt.text.runes.length} / 8000',
              key: const ValueKey('persona-editor-counter'),
              textAlign: TextAlign.right,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            ),
          ],
        ),
      ),
      _field(
        '默认思考力度',
        Wrap(
          spacing: 6,
          runSpacing: 5,
          children: [
            for (final option in const [
              ('', '跟随模型'),
              ('off', '关闭'),
              ('low', '低'),
              ('medium', '中'),
              ('high', '高'),
            ])
              _chip(
                key: ValueKey(
                  'persona-editor-effort-${option.$1.isEmpty ? 'follow' : option.$1}',
                ),
                label: option.$2,
                selected: _effort == option.$1,
                onTap: () => setState(() => _effort = option.$1),
              ),
          ],
        ),
      ),
      if (_message != null)
        Padding(
          padding: const EdgeInsets.only(top: 6),
          child: Text(
            _message!,
            key: const ValueKey('persona-editor-message'),
            style: TextStyle(color: LunacColors.danger, fontSize: 11),
          ),
        ),
    ];
    return AlertDialog(
      key: const ValueKey('persona-editor-dialog'),
      backgroundColor: LunacColors.surface,
      title: Text(
        widget.initial == null ? '新增人格' : '编辑人格',
        style: TextStyle(
          color: LunacColors.text,
          fontSize: 13.5,
          fontWeight: FontWeight.w600,
        ),
      ),
      content: SizedBox(
        width: 560,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: body,
          ),
        ),
      ),
      actions: [
        TextButton(
          key: const ValueKey('persona-editor-cancel'),
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('取消'),
        ),
        TextButton(
          key: const ValueKey('persona-editor-save'),
          onPressed: _save,
          child: const Text('保存'),
        ),
      ],
    );
  }

  Widget _chip({
    required Key key,
    required String label,
    required bool selected,
    required VoidCallback onTap,
  }) {
    return InkWell(
      key: key,
      borderRadius: BorderRadius.circular(999),
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
        decoration: BoxDecoration(
          color: selected
              ? LunacColors.accent.withValues(alpha: 0.18)
              : LunacColors.surface,
          border: Border.all(
            color: selected ? LunacColors.accent : LunacColors.border,
          ),
          borderRadius: BorderRadius.circular(999),
        ),
        child: Text(
          label,
          style: TextStyle(
            color: selected ? LunacColors.text : LunacColors.textDim,
            fontSize: 11,
          ),
        ),
      ),
    );
  }

  Widget _field(String label, Widget body) => Padding(
    padding: const EdgeInsets.only(bottom: 7),
    child: Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(
          width: 72,
          child: Padding(
            padding: const EdgeInsets.only(top: 7),
            child: Text(
              label,
              style: TextStyle(color: LunacColors.textDim, fontSize: 12),
            ),
          ),
        ),
        const SizedBox(width: 8),
        Expanded(child: body),
      ],
    ),
  );

  Widget _textField(
    TextEditingController controller, {
    String? hint,
    Key? key,
  }) => Container(
    height: _kAiRowHeight,
    decoration: _editorBoxDecoration(),
    child: TextField(
      key: key,
      controller: controller,
      style: TextStyle(color: LunacColors.text, fontSize: 12),
      cursorColor: LunacColors.accent,
      textAlignVertical: TextAlignVertical.center,
      decoration: _editorDecoration(hint: hint),
    ),
  );

  BoxDecoration _editorBoxDecoration() => BoxDecoration(
    color: LunacColors.background,
    border: Border.all(color: LunacColors.border),
    borderRadius: BorderRadius.circular(6),
  );

  InputDecoration _editorDecoration({String? hint}) => InputDecoration(
    isDense: true,
    border: InputBorder.none,
    hintText: hint,
    hintStyle: TextStyle(color: LunacColors.textMuted, fontSize: 12),
    contentPadding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
  );
}

extension _AiSettingsToolPane on _AiSettingsPanelState {
  /// 「工具」栏（CMD-125B2）：三块可折叠卡片，纵向可滚，互不折叠联动。
  List<Widget> _buildToolsRows() => [
    _buildToolPane(),
    const SizedBox(height: 12),
    _buildBlacklistPane(),
    const SizedBox(height: 12),
    _buildMcpRows(),
  ];

  /// ①「内置工具与权限」：候选工具逐条开 / 关，关掉就等于进黑名单。
  Widget _buildToolPane() {
    final candidates = _settings.toolCandidates;
    return _AiSettingsCard(
      key: const ValueKey('ai-tools-card'),
      title: '内置工具与权限',
      subtitle: candidates.isEmpty ? '' : '${candidates.length} 个',
      expanded: _toolsCardExpanded,
      onToggle: () => _rebuild(() => _toolsCardExpanded = !_toolsCardExpanded),
      children: [
        Text(
          '关掉一个工具就是把它加进黑名单：请求里不再出现（缓存不易失效）。'
          '「保存并重启」之后 AI 才看到新清单。',
          style: TextStyle(
            color: LunacColors.textMuted,
            fontSize: 10.5,
            height: 1.4,
          ),
        ),
        const SizedBox(height: 6),
        if (candidates.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: Text(
              '工具清单不可用（Rust 桥未加载）',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          )
        else
          for (final name in candidates) _buildToolToggleRow(name),
        const SizedBox(height: 8),
        Row(
          children: [_MoreTextButton(label: '保存并重启', onTap: _saveTools)],
        ),
      ],
    );
  }

  /// 一行开 / 关：整行可点，右侧 M3 开关注明「无描边」，深色底不留一圈灰线。
  Widget _buildToolToggleRow(String name) {
    final enabled = !_toolsOff.contains(name);
    void setEnabled(bool on) => _rebuild(() {
      if (on) {
        _toolsOff.remove(name);
      } else {
        _toolsOff.add(name);
      }
    });

    return InkWell(
      key: ValueKey('ai-tool-row-$name'),
      borderRadius: BorderRadius.circular(4),
      onTap: () => setEnabled(!enabled),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(2, 1, 0, 1),
        child: Row(
          children: [
            Expanded(
              child: Text(
                name,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  color: enabled ? LunacColors.text : LunacColors.textMuted,
                  fontSize: 11.5,
                ),
              ),
            ),
            Switch(
              key: ValueKey('ai-tool-switch-$name'),
              value: enabled,
              onChanged: setEnabled,
              trackOutlineColor: const WidgetStatePropertyAll(
                Colors.transparent,
              ),
              activeTrackColor: LunacColors.accent,
              inactiveTrackColor: LunacColors.surfaceHover,
              thumbColor: WidgetStatePropertyAll(LunacColors.text),
              materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
            ),
          ],
        ),
      ),
    );
  }

  /// ②「工具黑名单」：`toolBlacklist` 的内容本身 + 手写工具名的入口。
  ///
  /// 与①读写同一份 `_toolsOff`（保存时由 `_saveTools` 落盘），所以两处永远一致。
  Widget _buildBlacklistPane() {
    final names = _toolsOff.toList()..sort();
    return _AiSettingsCard(
      key: const ValueKey('ai-tools-blacklist-card'),
      title: '工具黑名单',
      subtitle: names.isEmpty ? '未禁用任何工具' : '${names.length} 个',
      expanded: _blacklistCardExpanded,
      onToggle: () =>
          _rebuild(() => _blacklistCardExpanded = !_blacklistCardExpanded),
      children: [
        if (names.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: Text(
              '没有被禁用的工具。',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
            ),
          )
        else
          for (final name in names) _buildBlacklistRow(name),
        const SizedBox(height: 8),
        Row(
          children: [
            Expanded(child: _blacklistField()),
            const SizedBox(width: 8),
            _settingsButton('加入黑名单', _addBlacklistName),
          ],
        ),
      ],
    );
  }

  Widget _buildBlacklistRow(String name) {
    return Padding(
      key: ValueKey('ai-tool-blacklist-$name'),
      padding: const EdgeInsets.fromLTRB(2, 1, 0, 1),
      child: Row(
        children: [
          Icon(Icons.block, size: 13, color: LunacColors.danger),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 11.5),
            ),
          ),
          IconButton(
            key: ValueKey('ai-tool-blacklist-remove-$name'),
            tooltip: '移出黑名单',
            icon: const Icon(Icons.close, size: 14),
            color: LunacColors.textDim,
            visualDensity: VisualDensity.compact,
            padding: EdgeInsets.zero,
            constraints: const BoxConstraints.tightFor(width: 24, height: 24),
            onPressed: () => _rebuild(() => _toolsOff.remove(name)),
          ),
        ],
      ),
    );
  }

  Widget _blacklistField() => SizedBox(
    height: _kAiRowHeight,
    child: TextField(
      key: const ValueKey('ai-tool-blacklist-input'),
      controller: _blacklistInput,
      style: TextStyle(color: LunacColors.text, fontSize: 12),
      cursorColor: LunacColors.accent,
      textAlignVertical: TextAlignVertical.center,
      onSubmitted: (_) => _addBlacklistName(),
      decoration: lunacInputDecoration(
        hintText: '手动添加工具名（保存时一并写入）',
        contentPadding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
      ),
    ),
  );

  /// 手写名字进黑名单：v1 也允许任意自定义名，保存时由 `_saveTools` 原样保留。
  void _addBlacklistName() {
    final name = _blacklistInput.text.trim();
    if (name.isEmpty) {
      return;
    }
    _rebuild(() {
      _toolsOff.add(name);
      _blacklistInput.clear();
    });
  }
}

// 浮层时代的小按钮跟着这两页一起搬过来：搬走四页后 `chat_chrome_widgets.dart`
// 里它们就没人用了。
/// v1 `.chat-more-actions button`：细描边小按钮（设置 / 打开目录 / 保存并重启）。
///
/// 直接走 [LunacButton] 的 compact 档：悬停 / 描边 / 禁用口径与其余面板同源，
/// 「更多设置」浮层里十几个按钮不再各画一套边框。
class _MoreTextButton extends StatelessWidget {
  const _MoreTextButton({required this.label, required this.onTap});

  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) =>
      LunacButton(label: label, onPressed: onTap, compact: true);
}
