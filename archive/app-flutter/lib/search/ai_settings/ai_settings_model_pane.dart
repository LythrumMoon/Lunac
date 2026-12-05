part of '../ai_settings_panel.dart';

// 「模型」「用量与成本」「工具 (MCP)」三栏。
//
// CMD-080：模型栏从「一张四行表单」改成**多模型列表**——
//   · 左上「+ 新增模型」；
//   · 每行是 `ai.json:savedModels` 里的一条（当前模型高亮 + 当前徽标）；
//   · 行内编辑 / 删除；点一行就激活（写 `activeModelId`）；
//   · 编辑走独立模态，表单仍是提供商 / 模型 / 地址 / 密钥 / 思考力度 + 测试连通。
//
// 字段在 `_AiSettingsPanelState` 里，方法挂在下面的 extension 上
// （Dart 的 extension 不许声明字段）；part 之间共享同一个库。

/// 供应商的展示名（`providerPreset` 命中就用预设 label，否则原样显示）。
String _modelProviderLabel(String provider) {
  if (provider.trim().isEmpty) {
    return '自定义';
  }
  final preset = providerPreset(provider);
  return preset.key.isEmpty ? provider : preset.label;
}

extension _AiSettingsModelPane on _AiSettingsPanelState {
  // ── 多模型列表 ──────────────────────────────────────────────────

  /// 模型在列表里的显示名：保存的 name 优先，其次模型 id，最后给占位。
  String _modelDisplayName(AiModelProfile profile) {
    final name = profile.name.trim();
    if (name.isNotEmpty) {
      return name;
    }
    final model = profile.model.trim();
    if (model.isNotEmpty) {
      return model;
    }
    return profile.id == 'default' ? '未命名模型' : profile.id;
  }

  String _effortLabelOf(String effort) => switch (effort) {
    'off' => '关闭',
    'low' => '低',
    'medium' => '中',
    'high' => '高',
    _ => '默认',
  };

  String _providerLabelOf(String provider) => _modelProviderLabel(provider);

  /// 重新读 `ai.json`（测试注入的配置保持不变）。
  void _refreshAiConfig() {
    if (widget.debugAiConfig != null) {
      return;
    }
    _aiConfig = Map<String, dynamic>.from(readAiConfig());
  }

  /// 把模型列表整体落盘，并同步顶层生效字段（老宿主仍读那四个键）。
  void _persistModels(
    List<AiModelProfile> models, {
    required String activeId,
    required String notice,
  }) {
    if (models.isEmpty) {
      _rebuild(() {
        _modelError = true;
        _modelMessage = '至少要保留一个模型';
      });
      return;
    }
    final active = models.firstWhere(
      (model) => model.id == activeId,
      orElse: () => models.first,
    );
    final reason = saveAiConfig({
      'savedModels': [for (final model in models) model.toJson()],
      'activeModelId': active.id,
      'provider': active.provider,
      'url': active.url,
      'key': active.key,
      'model': active.model,
      'thinkingEffort': active.thinkingEffort,
    });
    if (reason != null) {
      _rebuild(() {
        _modelError = true;
        _modelMessage = reason;
      });
      return;
    }
    _refreshAiConfig();
    _rebuild(() {
      _modelError = false;
      _modelMessage = notice;
    });
    widget.onSettingsChanged?.call();
    // 模型 / 思考力度只在 agent spawn 时读；让对话面板决定什么时候重启。
    widget.onRequestAgentRestart?.call(notice: notice);
  }

  /// 点一行：激活该模型（思考力度保持它自己的值）。
  void _activateModel(AiModelProfile profile) {
    if (activeAiModel(_aiConfig).id == profile.id) {
      return;
    }
    _persistModels(
      List<AiModelProfile>.of(aiModelProfiles(_aiConfig)),
      activeId: profile.id,
      notice: '已切换模型：${_modelDisplayName(profile)}（下一回合生效）',
    );
  }

  /// 删除一个模型；最后一个不允许删（否则 agent 没有可用凭据）。
  void _deleteModel(AiModelProfile profile) {
    final models = List<AiModelProfile>.of(aiModelProfiles(_aiConfig));
    if (models.length <= 1) {
      _rebuild(() {
        _modelError = true;
        _modelMessage = '至少要保留一个模型';
      });
      return;
    }
    models.removeWhere((model) => model.id == profile.id);
    var activeId = activeAiModel(_aiConfig).id;
    if (activeId == profile.id) {
      activeId = models.first.id;
    }
    _persistModels(
      models,
      activeId: activeId,
      notice: '已删除模型：${_modelDisplayName(profile)}',
    );
  }

  /// 新增 / 编辑：打开独立模态（provider / url / key / model / thinkingEffort）。
  Future<void> _openModelEditor([AiModelProfile? initial]) async {
    final edited = await showDialog<AiModelProfile>(
      context: context,
      barrierColor: LunacColors.scrim,
      builder: (_) => _ModelEditorDialog(initial: initial),
    );
    if (edited == null || !mounted) {
      return;
    }
    final models = List<AiModelProfile>.of(aiModelProfiles(_aiConfig));
    final index = models.indexWhere((model) => model.id == edited.id);
    final currentActiveId = activeAiModel(_aiConfig).id;
    final keepActive = index >= 0 && currentActiveId != edited.id;
    if (index >= 0) {
      models[index] = edited;
    } else {
      models.add(edited);
    }
    _persistModels(
      models,
      activeId: keepActive ? currentActiveId : edited.id,
      notice: index >= 0 ? '已保存模型：${_modelDisplayName(edited)}' : '已新增模型：${_modelDisplayName(edited)}',
    );
  }

  /// 「模型」栏：左上新增 + 已保存模型列表（当前高亮，行内编辑 / 删除）。
  List<Widget> _buildModelRows() {
    final models = aiModelProfiles(_aiConfig);
    final activeId = activeAiModel(_aiConfig).id;
    return [
      Row(
        children: [
          _settingsButton(
            '+ 新增模型',
            () => _openModelEditor(),
            key: const ValueKey('ai-model-add'),
          ),
          const Spacer(),
          Text(
            '共 ${models.length} 个模型',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        ],
      ),
      if (_modelMessage != null) ...[
        const SizedBox(height: 6),
        Text(
          _modelMessage!,
          key: const ValueKey('ai-model-message'),
          style: TextStyle(
            color: _modelError ? LunacColors.danger : LunacColors.textMuted,
            fontSize: 11,
          ),
        ),
      ],
      const SizedBox(height: 8),
      for (final profile in models)
        _buildModelRow(profile, active: profile.id == activeId),
      _hint('保存到 config/ai.json；点一行切换当前模型，下一回合生效。'),
    ];
  }

  Widget _buildModelRow(AiModelProfile profile, {required bool active}) {
    return Container(
      key: ValueKey('ai-model-row-${profile.id}'),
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
        onTap: () => _activateModel(profile),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 7, 4, 7),
          child: Row(
            children: [
              SizedBox(
                width: 18,
                child: active
                    ? Icon(
                        Icons.radio_button_checked,
                        size: 14,
                        color: LunacColors.accent,
                      )
                    : Icon(
                        Icons.radio_button_unchecked,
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
                            _modelDisplayName(profile),
                            key: ValueKey('ai-model-name-${profile.id}'),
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
                        if (active) ...[
                          const SizedBox(width: 6),
                          Container(
                            key: ValueKey('ai-model-active-${profile.id}'),
                            padding: const EdgeInsets.symmetric(
                              horizontal: 6,
                              vertical: 1,
                            ),
                            decoration: BoxDecoration(
                              color: LunacColors.accent.withValues(alpha: 0.16),
                              borderRadius: BorderRadius.circular(999),
                            ),
                            child: Text(
                              '当前',
                              style: TextStyle(
                                color: LunacColors.accent,
                                fontSize: 9.5,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                        ],
                      ],
                    ),
                    const SizedBox(height: 1),
                    Text(
                      '${_providerLabelOf(profile.provider)} · '
                      '${profile.model.isEmpty ? '未填写模型名' : profile.model} · '
                      '思考 ${_effortLabelOf(profile.thinkingEffort)}',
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
                key: ValueKey('ai-model-edit-${profile.id}'),
                tooltip: '编辑模型',
                icon: const Icon(Icons.edit_outlined, size: 15),
                color: LunacColors.textDim,
                visualDensity: VisualDensity.compact,
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                onPressed: () => _openModelEditor(profile),
              ),
              IconButton(
                key: ValueKey('ai-model-delete-${profile.id}'),
                tooltip: '删除模型',
                icon: const Icon(Icons.delete_outline, size: 15),
                color: LunacColors.textMuted,
                visualDensity: VisualDensity.compact,
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                onPressed: () => _deleteModel(profile),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 模型编辑模态（CMD-080）：新增 / 编辑共用。
///
/// 独立成一个 StatefulWidget 而不是塞进 `_AiSettingsPanelState`：表单里的八个
/// 输入框、测试连通状态、密钥显示开关都只属于这次编辑，关掉对话框就该一起消失。
class _ModelEditorDialog extends StatefulWidget {
  const _ModelEditorDialog({this.initial});

  final AiModelProfile? initial;

  @override
  State<_ModelEditorDialog> createState() => _ModelEditorDialogState();
}

class _ModelEditorDialogState extends State<_ModelEditorDialog> {
  late final TextEditingController _name = TextEditingController(
    text: widget.initial?.name ?? '',
  );
  late final TextEditingController _provider = TextEditingController(
    text: widget.initial?.provider ?? '',
  );
  late final TextEditingController _model = TextEditingController(
    text: widget.initial?.model ?? '',
  );
  late final TextEditingController _url = TextEditingController(
    text: widget.initial?.url ?? '',
  );
  late final TextEditingController _key = TextEditingController(
    text: widget.initial?.key ?? '',
  );
  late String _effort = widget.initial?.thinkingEffort.trim() ?? '';
  final FocusNode _modelFocus = FocusNode();
  final FocusNode _providerFocus = FocusNode();
  bool _keyVisible = false;
  bool _testing = false;
  String? _message;
  bool _messageError = false;

  @override
  void dispose() {
    _name.dispose();
    _provider.dispose();
    _model.dispose();
    _url.dispose();
    _key.dispose();
    _modelFocus.dispose();
    _providerFocus.dispose();
    super.dispose();
  }

  void _setProvider(String value) {
    _provider.text = value;
    final preset = providerPreset(value);
    if (preset.key.isNotEmpty && preset.url.isNotEmpty) {
      _url.text = preset.url;
    }
    setState(() {});
  }

  List<_AiOption> get _providerOptions {
    final out = <_AiOption>[];
    for (final preset in aiProviderPresets) {
      if (preset.key == 'custom') {
        continue;
      }
      out.add(_AiOption(value: preset.key, label: preset.label));
    }
    final current = _provider.text.trim();
    if (current.isNotEmpty &&
        current != 'custom' &&
        !out.any((option) => option.value == current)) {
      out.add(_AiOption(value: current, label: current));
    }
    return out;
  }

  Future<void> _testConnection() async {
    final url = _url.text.trim().replaceAll(RegExp(r'/+$'), '');
    final model = _model.text.trim();
    final key = _key.text.trim();
    if (url.isEmpty || model.isEmpty || key.isEmpty) {
      setState(() {
        _messageError = true;
        _message = '接口地址 / 模型 / API 密钥都不能为空';
      });
      return;
    }
    setState(() {
      _testing = true;
      _message = '测试中...';
      _messageError = false;
    });
    final client = HttpClient()..connectionTimeout = const Duration(seconds: 10);
    try {
      final request = await client
          .postUrl(Uri.parse('$url/chat/completions'))
          .timeout(const Duration(seconds: 15));
      request.headers.contentType = ContentType.json;
      request.headers.set('Authorization', 'Bearer $key');
      request.write(
        jsonEncode({
          'model': model,
          'messages': [
            {'role': 'user', 'content': 'ping'},
          ],
          'max_tokens': 1,
        }),
      );
      final response = await request.close().timeout(const Duration(seconds: 20));
      final code = response.statusCode;
      await response.drain<void>();
      if (!mounted) {
        return;
      }
      setState(() {
        _testing = false;
        _messageError = code < 200 || code >= 300;
        _message = switch (code) {
          401 || 403 => 'API 密钥无效（HTTP $code）',
          404 => '接口地址或模型不存在（HTTP 404）',
          429 => '请求过于频繁（HTTP 429），稍后再试',
          >= 200 && < 300 => '连接正常',
          _ => '请求失败（HTTP $code）',
        };
      });
    } catch (error) {
      if (!mounted) {
        return;
      }
      setState(() {
        _testing = false;
        _messageError = true;
        _message = '连接失败：$error';
      });
    } finally {
      client.close(force: true);
    }
  }

  void _save() {
    final model = _model.text.trim();
    final url = _url.text.trim();
    final key = _key.text.trim();
    if (model.isEmpty || url.isEmpty || key.isEmpty) {
      setState(() {
        _messageError = true;
        _message = '接口地址 / 模型 / API 密钥都不能为空';
      });
      return;
    }
    final name = _name.text.trim();
    Navigator.of(context).pop(
      AiModelProfile(
        id:
            widget.initial?.id ??
            'model-${DateTime.now().microsecondsSinceEpoch}',
        name: name.isEmpty ? model : name,
        provider: _provider.text.trim(),
        url: url,
        key: key,
        model: model,
        thinkingEffort: _effort,
        vision: widget.initial?.vision ?? false,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final body = <Widget>[
      _field('名称', _textField(_name, hint: '例如 深度求索 · 主力')),
      _field(
        '提供商',
        LayoutBuilder(
          builder: (context, constraints) {
            final width = constraints.maxWidth;
            return _AiDropdown(
              boxKey: const ValueKey('model-editor-provider'),
              value: _provider.text.trim(),
              label: _modelProviderLabel(_provider.text.trim()),
              emptyText: '选择或输入供应商',
              options: _providerOptions,
              customLabel: '自定义',
              width: width,
              height: _kAiRowHeight,
              tooltip: '供应商',
              focusNode: _providerFocus,
              foreground: TextField(
                controller: _provider,
                focusNode: _providerFocus,
                style: TextStyle(color: LunacColors.text, fontSize: 12),
                cursorColor: LunacColors.accent,
                textAlignVertical: TextAlignVertical.center,
                decoration: _editorDecoration(hint: '选择或输入供应商'),
              ),
              onPick: _setProvider,
              onDelete: (_) {},
              onCustom: _setProvider,
            );
          },
        ),
      ),
      _field(
        '模型',
        Container(
          height: _kAiRowHeight,
          decoration: _editorBoxDecoration(),
          child: TextField(
            key: const ValueKey('model-editor-model'),
            controller: _model,
            focusNode: _modelFocus,
            style: TextStyle(color: LunacColors.text, fontSize: 12),
            cursorColor: LunacColors.accent,
            textAlignVertical: TextAlignVertical.center,
            decoration: _editorDecoration(hint: '例如 deepseek-chat'),
          ),
        ),
      ),
      _field(
        '接口地址',
        Container(
          height: _kAiRowHeight,
          decoration: _editorBoxDecoration(),
          child: TextField(
            key: const ValueKey('model-editor-url'),
            controller: _url,
            style: TextStyle(color: LunacColors.text, fontSize: 12),
            cursorColor: LunacColors.accent,
            textAlignVertical: TextAlignVertical.center,
            decoration: _editorDecoration(hint: 'https://api.example.com'),
          ),
        ),
      ),
      _field(
        'API 密钥',
        Container(
          height: _kAiRowHeight,
          decoration: _editorBoxDecoration(),
          child: Row(
            children: [
              Expanded(
                child: TextField(
                  key: const ValueKey('model-editor-key'),
                  controller: _key,
                  obscureText: !_keyVisible,
                  style: TextStyle(color: LunacColors.text, fontSize: 12),
                  cursorColor: LunacColors.accent,
                  textAlignVertical: TextAlignVertical.center,
                  decoration: _editorDecoration(hint: 'sk-...'),
                ),
              ),
              Container(width: 1, height: _kAiRowHeight, color: LunacColors.border),
              SizedBox(
                width: 28,
                height: _kAiRowHeight,
                child: Tooltip(
                  message: _keyVisible ? '隐藏' : '显示',
                  child: InkWell(
                    onTap: () => setState(() => _keyVisible = !_keyVisible),
                    child: Center(
                      child: Icon(
                        _keyVisible ? Icons.visibility_off : Icons.visibility,
                        size: 15,
                        color: LunacColors.textMuted,
                      ),
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
      _field(
        '思考力度',
        Wrap(
          spacing: 6,
          runSpacing: 5,
          children: [
            for (final option in const [
              ('off', '关闭'),
              ('low', '低'),
              ('medium', '中'),
              ('high', '高'),
            ])
              InkWell(
                key: ValueKey('model-editor-effort-${option.$1}'),
                borderRadius: BorderRadius.circular(999),
                onTap: () => setState(() => _effort = option.$1),
                child: Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 4,
                  ),
                  decoration: BoxDecoration(
                    color: _effort == option.$1
                        ? LunacColors.accent.withValues(alpha: 0.18)
                        : LunacColors.surface,
                    border: Border.all(
                      color: _effort == option.$1
                          ? LunacColors.accent
                          : LunacColors.border,
                    ),
                    borderRadius: BorderRadius.circular(999),
                  ),
                  child: Text(
                    option.$2,
                    style: TextStyle(
                      color: _effort == option.$1
                          ? LunacColors.text
                          : LunacColors.textDim,
                      fontSize: 11,
                    ),
                  ),
                ),
              ),
          ],
        ),
      ),
      if (_message != null)
        Padding(
          padding: const EdgeInsets.only(top: 6),
          child: Text(
            _message!,
            key: const ValueKey('model-editor-message'),
            style: TextStyle(
              color: _messageError ? LunacColors.danger : LunacColors.textMuted,
              fontSize: 11,
            ),
          ),
        ),
    ];
    return AlertDialog(
      key: const ValueKey('model-editor-dialog'),
      backgroundColor: LunacColors.surface,
      title: Text(
        widget.initial == null ? '新增模型' : '编辑模型',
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
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('取消'),
        ),
        TextButton(
          key: const ValueKey('model-editor-test'),
          onPressed: _testing ? null : _testConnection,
          child: Text(_testing ? '测试中...' : '测试连通'),
        ),
        TextButton(
          key: const ValueKey('model-editor-save'),
          onPressed: _save,
          child: const Text('保存'),
        ),
      ],
    );
  }

  Widget _field(String label, Widget body) => Padding(
    padding: const EdgeInsets.only(bottom: 7),
    child: Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(
          width: 62,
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

  Widget _textField(TextEditingController controller, {String? hint}) =>
      Container(
        height: _kAiRowHeight,
        decoration: _editorBoxDecoration(),
        child: TextField(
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

extension _AiSettingsMcpPane on _AiSettingsPanelState {
  /// 「MCP 服务器」卡（v1 `#sp-ai` 的第三组）：远端 MCP 服务器配置的唯一入口。
  ///
  /// 为什么只给「打开配置文件」：agent 的 `config\mcp.json` 是 `{ "servers": [...] }`，
  /// 字段里既有 URL 也有静态头 / OAuth 选择，写错一个就让**整份**配置被忽略
  /// （`core-agent/mcp.rs::parse_config`）。与其做半吊子表单，不如把文件交到编辑器里。
  /// 项目级 `.mcp.json` 不在这里管 —— 它跟着工作区走，首次连接由对话里的信任卡把关。
  Widget _buildMcpRows() {
    final rows = <Widget>[
      Row(
        children: [
          _label('远端服务器'),
          const SizedBox(width: 8),
          Expanded(child: _pathText(_dataPath(r'config\mcp.json'))),
          const SizedBox(width: 8),
          _settingsButton('打开配置', _openMcpConfig),
        ],
      ),
      _hint('项目级 .mcp.json 随工作区；改完需重启 AI。'),
    ];
    if (_mcpMessage != null) {
      rows.add(
        Text(
          _mcpMessage!,
          style: TextStyle(
            color: _mcpMessageError ? LunacColors.danger : LunacColors.textDim,
            fontSize: 11,
          ),
        ),
      );
    }
    return _AiSettingsCard(
      key: const ValueKey('ai-mcp-card'),
      title: 'MCP 服务器',
      expanded: _mcpCardExpanded,
      onToggle: () => _rebuild(() => _mcpCardExpanded = !_mcpCardExpanded),
      children: rows,
    );
  }

  /// 打开（必要时先建）远端 MCP 配置文件；没有默认编辑器时如实给出路径。
  void _openMcpConfig() {
    final result = ensureMcpConfigFile();
    if (result.path.isEmpty) {
      _rebuild(() {
        _mcpMessage = result.error;
        _mcpMessageError = true;
      });
      return;
    }
    final opened = openPath(result.path);
    _rebuild(() {
      _mcpMessage = opened
          ? '已打开：${result.path}（改完后需重启 AI 生效）'
          : '配置文件在：${result.path}（系统没给出默认编辑器，请手动打开）';
      _mcpMessageError = !opened;
    });
  }
}

extension _AiSettingsCostPane on _AiSettingsPanelState {
  /// 打开 `config/pricing.json`（缺文件时后端先落一份预置骨架再交给系统默认程序）。
  void _openPricing() {
    final path = ensurePricingFile();
    if (path == null) {
      _rebuild(() {
        _costError = true;
        _costMessage = '定价表不可用（未加载 rust 桥接）';
      });
      return;
    }
    openPath(path);
    _rebuild(() {
      _pricing = readPricingState();
      _costError = false;
      _costMessage = '已打开 $path';
    });
  }

  /// 「更新价格」：把抓取任务交给常驻 agent（v1 `__lunac_agent_task` 同口径）。
  ///
  /// 只读档位下 agent 连 Write 都过不去 —— 与其发一条注定失败的提示词，不如在这里说清楚。
  /// 结果只写进候选文件，用户回到这里点「确认写入」才覆盖正式表。
  void _updatePrices() {
    final prefs = readChatSettings();
    if (prefs.profile == 'safe') {
      _rebuild(() {
        _costError = true;
        _costMessage = '当前安全档位是「只读」：agent 不能写文件，「更新价格」只在「项目」或「完整」档位下可用。';
      });
      return;
    }
    final state = readPricingState();
    final wanted = <String>{
      for (final day in readUsageRange())
        for (final model in day.models)
          if (model.model.isNotEmpty) model.model,
    };
    final current = activeAiModel(_aiConfig).model.trim();
    if (current.isNotEmpty) {
      wanted.add(current);
    }
    if (wanted.isEmpty) {
      _rebuild(() {
        _costError = false;
        _costMessage = '近 $costRangeDays 天没有用量记录。';
      });
      return;
    }
    final prompt = _costFetchPrompt(wanted, state.pendingPath);
    final reason = startAgent();
    if (reason != null ||
        !sendAgentLine(jsonEncode(userMessagePayload(prompt)))) {
      _rebuild(() {
        _costError = true;
        _costMessage = '操作失败：${reason ?? 'agent 未就绪'}';
      });
      return;
    }
    _rebuild(() {
      _pricing = state;
      _costError = false;
      _costMessage = '已把抓取任务交给 agent：抓完回到这里点「确认写入」。';
    });
  }

  /// 确认候选价格（先校验后覆盖；不合法一个字都不写）。
  void _confirmPricing() {
    final error = commitPricingPending(localDateKey(DateTime.now()));
    _rebuild(() {
      _pricing = readPricingState();
      _costError = error != null;
      _costMessage = error ?? '已写入 pricing.json';
    });
  }

  void _discardPricing() {
    final error = discardPricingPending();
    _rebuild(() {
      _pricing = readPricingState();
      _costError = error != null;
      _costMessage = error ?? '已放弃候选价格';
    });
  }

  /// v1 `settings.cost_fetch_prompt` 的中文原文（只替换模型列表与候选文件路径）。
  static String _costFetchPrompt(Set<String> models, String path) {
    final list = models.map((model) => '- $model').join('\n');
    return '帮我更新本地模型价格表。单价单位是「元 / 百万 token」，四类分别计价：'
        'input（未命中缓存的输入）/ cache_read（命中缓存）/ cache_write（缓存写入）/ output（输出）。\n\n'
        '请先用 WebSearch / WebFetch 查这些模型在**官方定价页**的最新单价：\n'
        '$list\n\n'
        '再用 Write 把结果写到这个文件：\n$path\n\n'
        '格式（可以先 Read 现有的 config\\pricing.json 当样板）：\n'
        '```json\n'
        '{\n'
        '  "models": {\n'
        '    "<模型名>": { "input": 0, "cache_read": 0, "cache_write": 0, "output": 0, '
        '"source_url": "<官方定价页 URL>", "updated_at": "YYYY-MM-DD" }\n'
        '  }\n'
        '}\n'
        '```\n\n'
        '要求：① **不要改 config\\pricing.json** —— 确认由我在设置面板里做；'
        '② 沿用旧值的模型保持原来的 source_url / updated_at；③ 查不到的如实说明，不要编数字。\n\n'
        '若官方定价页有**峰谷 / 分时价**，照现有 config\\pricing.json 里 `time_windows` 的写法补上：'
        '基础四类价填**谷时（缺省）价**，`time_windows` 里填各时段生效的价（含 days / from / to）。';
  }

  /// 「用量与成本」仪表盘（CMD-125B1）：顶栏 + 4 张 KPI 卡 + 6 列明细表。
  ///
  /// 三段读的是**同一份**裁剪后的数据（`scopedUsageData`）：顶栏的状态、KPI 卡的数字
  /// 与表格的行必须看同一段时间同一个模型，否则会出现「表格里没有的量却算进了总计」。
  List<Widget> _buildCostRows() {
    final all = loadUsageCost();
    final models = usageModels(all);
    final model = models.contains(_costModel) ? _costModel : '';
    final scoped = scopedUsageData(all, _costRange, model: model.isEmpty ? null : model);
    final totals = sumUsageCost(scoped);
    final rows = costRows(scoped, _costRange);
    final hasPrices = all.hasPrices;
    final preview = _pricing.hasPending
        ? pricingPreviewRows(_pricing.text, _pricing.pendingText)
        : const <({String model, String change})>[];
    return [
      _buildCostToolbar(models, hasPrices, model),
      if (_costMessage != null)
        Padding(
          padding: const EdgeInsets.only(top: 4),
          child: Text(
            _costMessage!,
            key: const ValueKey('ai-cost-message'),
            style: TextStyle(
              color: _costError ? LunacColors.danger : LunacColors.textMuted,
              fontSize: 11,
            ),
          ),
        ),
      const SizedBox(height: 10),
      _buildCostKpis(totals, hasPrices),
      const SizedBox(height: 12),
      _buildCostTable(rows, totals, hasPrices),
      if (_pricing.hasPending) ..._buildPendingPricing(preview),
      Row(
        key: const ValueKey('ai-cost-path'),
        children: [
          _label('价格表'),
          const SizedBox(width: 8),
          Expanded(child: _pathText(_dataPath(r'config\pricing.json'))),
        ],
      ),
    ];
  }

  // ── a) 顶栏：模型筛选 / 价格表状态 / 两个按钮 / 时间范围 ─────────────

  Widget _buildCostToolbar(List<String> models, bool hasPrices, String model) {
    final scopedModels = _pricing.hasPending ? '待确认' : '';
    final status = hasPrices
        ? '价格表已就绪 ${_pricingModelCount()} 个模型'
        : '价格表为空（未定价）';
    return Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        _costModelFilter(models, model),
        _statusPill(
          key: const ValueKey('ai-cost-pricing-status'),
          text: scopedModels.isEmpty ? status : '$status · 新价格$scopedModels',
          ok: hasPrices,
        ),
        _settingsButton(
          '打开 pricing.json',
          _openPricing,
          key: const ValueKey('ai-cost-open-pricing'),
        ),
        _settingsButton(
          _costBusy ? '正在更新…' : '更新价格（静默）',
          _costBusy ? null : _runSilentPricing,
          key: const ValueKey('ai-cost-silent-update'),
        ),
        // 旧的「交给 agent 抓官方定价页」路径保留：它写的是**候选文件**，只读档位下
        // 会被明确拒绝；静默更新则直接覆盖正式表。两条路并存，用户自己选。
        _settingsButton(
          '更新价格（让 agent 抓官方定价页）',
          _costBusy ? null : _updatePrices,
          key: const ValueKey('ai-cost-agent-update'),
        ),
        if (_costBusy)
          Row(
            key: const ValueKey('ai-cost-busy'),
            mainAxisSize: MainAxisSize.min,
            children: [
              const SizedBox(
                width: 11,
                height: 11,
                child: CircularProgressIndicator(strokeWidth: 1.6),
              ),
              const SizedBox(width: 6),
              Text(
                '正在静默抓取官方定价页…',
                style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
              ),
            ],
          ),
        _costRangeSelector(),
      ],
    );
  }

  int _pricingModelCount() => parsePricing(_pricing.text)?.models.length ?? 0;

  /// 模型筛选：候选来自**未裁剪**的那份，否则「选了某天 → 别的模型消失 → 切不回去」。
  Widget _costModelFilter(List<String> models, String model) {
    return Container(
      key: const ValueKey('ai-cost-model-filter'),
      height: 28,
      padding: const EdgeInsets.symmetric(horizontal: 8),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(6),
      ),
      child: DropdownButtonHideUnderline(
        child: DropdownButton<String>(
          value: model,
          isDense: true,
          dropdownColor: LunacColors.surfaceHover,
          borderRadius: BorderRadius.circular(6),
          icon: Icon(Icons.expand_more, size: 15, color: LunacColors.textMuted),
          style: TextStyle(color: LunacColors.text, fontSize: 11.5),
          onChanged: (value) => _rebuild(() => _costModel = value ?? ''),
          items: [
            DropdownMenuItem(
              value: '',
              child: Text('全部模型', style: _costDropStyle(false)),
            ),
            for (final item in models)
              DropdownMenuItem(
                value: item,
                child: Text(
                  modelLabel(item),
                  style: _costDropStyle(false),
                ),
              ),
          ],
        ),
      ),
    );
  }

  TextStyle _costDropStyle(bool selected) => TextStyle(
    color: selected ? LunacColors.text : LunacColors.textDim,
    fontSize: 11.5,
  );

  /// 时间范围：今天 / 近 7 天 / 近 30 天（同一时刻只选一档）。
  Widget _costRangeSelector() {
    const options = <({UsageRange range, String label})>[
      (range: UsageRange.today(), label: '今天'),
      (range: UsageRange(kind: UsageRangeKind.days, days: 7), label: '近 7 天'),
      (range: UsageRange(kind: UsageRangeKind.days, days: 30), label: '近 30 天'),
    ];
    return Wrap(
      key: const ValueKey('ai-cost-range'),
      spacing: 4,
      runSpacing: 4,
      children: [
        for (final option in options)
          _costChip(
            key: ValueKey('ai-cost-range-${option.range.value}'),
            label: option.label,
            selected: option.range.value == _costRange.value,
            onTap: () => _rebuild(() {
              _costRange = option.range;
              _costMessage = null;
            }),
          ),
      ],
    );
  }

  // ── b) 4 张 KPI 摘要卡 ──────────────────────────────────────────

  Widget _buildCostKpis(UsageTotals totals, bool hasPrices) {
    final hitTotal = totals.hit + totals.miss;
    final rate = hitTotal <= 0 ? '—' : '${(totals.hit / hitTotal * 100).toStringAsFixed(1)}%';
    final cost = !hasPrices
        ? '未定价'
        : '${totals.exact ? '' : '≥ '}¥${fmtMoney(totals.amount)}';
    return Wrap(
      key: const ValueKey('ai-cost-kpis'),
      spacing: 8,
      runSpacing: 8,
      children: [
        _costKpiCard(
          key: const ValueKey('ai-cost-kpi-hit-rate'),
          label: '缓存命中率',
          value: rate,
          sub: '${fmtTokenCount(totals.hit)} / ${fmtTokenCount(totals.miss)}',
          accent: true,
        ),
        _costKpiCard(
          key: const ValueKey('ai-cost-kpi-requests'),
          label: '请求次数',
          value: '${totals.requests}',
          sub: '次提问',
        ),
        _costKpiCard(
          key: const ValueKey('ai-cost-kpi-output'),
          label: '总输出',
          value: fmtTokenCount(totals.output),
          sub: 'token',
        ),
        _costKpiCard(
          key: const ValueKey('ai-cost-kpi-cost'),
          label: '估算成本',
          value: cost,
          sub: totals.unpriced.isEmpty
              ? '按 pricing.json 计算'
              : '未定价：${unpricedLabels(totals.unpriced).join('、')}',
          warning: !hasPrices || totals.unpriced.isNotEmpty,
        ),
      ],
    );
  }

  Widget _costKpiCard({
    required Key key,
    required String label,
    required String value,
    required String sub,
    bool accent = false,
    bool warning = false,
  }) {
    final valueColor = accent
        ? LunacColors.accent
        : (warning ? LunacColors.warning : LunacColors.text);
    return Container(
      key: key,
      width: 168,
      padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
      decoration: BoxDecoration(
        color: LunacColors.surfaceRaised,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(6),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
          ),
          const SizedBox(height: 3),
          Text(
            value,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              color: valueColor,
              fontSize: 16,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 2),
          Text(
            sub,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(color: LunacColors.textDim, fontSize: 10.5),
          ),
        ],
      ),
    );
  }

  // ── c) 明细表（时间 / 请求 / 命中率 / 命中·未命中 / 输出 / 输出·请求 /[金额]）──

  Widget _buildCostTable(
    List<CostRow> rows,
    UsageTotals totals,
    bool hasPrices,
  ) {
    final hitTotal = totals.hit + totals.miss;
    final totalRate = hitTotal <= 0
        ? '—'
        : '${(totals.hit / hitTotal * 100).toStringAsFixed(1)}%';
    return Container(
      key: const ValueKey('ai-cost-table'),
      decoration: BoxDecoration(
        color: LunacColors.surface,
        border: Border.all(color: LunacColors.border),
        borderRadius: BorderRadius.circular(6),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _costTableRow(
            cells: [
              ('时间', true),
              ('请求', false),
              ('命中率', false),
              ('命中 / 未命中', false),
              ('输出', false),
              ('输出 / 请求', false),
              if (hasPrices) ('金额', false),
            ],
            header: true,
          ),
          if (rows.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 12),
              child: Text(
                '这段时间没有用量记录。',
                key: const ValueKey('ai-cost-empty'),
                style: TextStyle(color: LunacColors.textMuted, fontSize: 11.5),
              ),
            )
          else
            for (final row in rows)
              _costTableRow(
                cells: _costRowCells(row, hasPrices),
                key: ValueKey('ai-cost-row-${row.label}'),
              ),
          _costTableRow(
            key: const ValueKey('ai-cost-row-total'),
            cells: [
              ('合计', true),
              ('${totals.requests}', false),
              (totalRate, false),
              ('${fmtTokenCount(totals.hit)} / ${fmtTokenCount(totals.miss)}', false),
              (fmtTokenCount(totals.output), false),
              (perRequestText(totals.output, totals.requests), false),
              if (hasPrices)
                (
                  '${totals.exact ? '' : '≥ '}¥${fmtMoney(totals.amount)}',
                  false,
                ),
            ],
            total: true,
          ),
        ],
      ),
    );
  }

  List<(String, bool)> _costRowCells(CostRow row, bool hasPrices) {
    final hitTotal = row.hit + row.miss;
    final rate = hitTotal <= 0
        ? '—'
        : '${(row.hit / hitTotal * 100).toStringAsFixed(1)}%';
    return [
      (row.label, true),
      ('${row.requests}', false),
      (rate, false),
      ('${fmtTokenCount(row.hit)} / ${fmtTokenCount(row.miss)}', false),
      (fmtTokenCount(row.output), false),
      (perRequestText(row.output, row.requests), false),
      if (hasPrices) (amountText(hasPrices, row.amount, row.exact), false),
    ];
  }

  Widget _costTableRow({
    Key? key,
    required List<(String, bool)> cells,
    bool header = false,
    bool total = false,
  }) {
    final color = header
        ? LunacColors.textMuted
        : (total ? LunacColors.text : LunacColors.textDim);
    return Container(
      key: key,
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      decoration: BoxDecoration(
        color: total ? LunacColors.surfaceRaised : Colors.transparent,
        // 合计行顶部一条高亮描边：它与上面的明细行是「汇总 ≠ 又一行数据」的分界。
        border: total
            ? Border(top: BorderSide(color: LunacColors.accent, width: 1))
            : null,
      ),
      child: Row(
        children: [
          for (var i = 0; i < cells.length; i++)
            Expanded(
              flex: i == 0 ? 14 : (cells.length > 6 && i == 3 ? 16 : 11),
              child: Text(
                cells[i].$1,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                textAlign: cells[i].$2 ? TextAlign.left : TextAlign.right,
                style: TextStyle(
                  color: color,
                  fontSize: header ? 10.5 : 11.5,
                  fontWeight: header || total ? FontWeight.w600 : FontWeight.w400,
                ),
              ),
            ),
        ],
      ),
    );
  }

  // ── 候选价格的确认（静默更新之外的交互路径，保留）──────────────────

  List<Widget> _buildPendingPricing(List<({String model, String change})> preview) {
    return [
      const SizedBox(height: 10),
      _label('待确认的新价格'),
      const SizedBox(height: 2),
      if (preview.isEmpty)
        _hint('候选价不是合法 JSON，请重抓或点「放弃」。')
      else
        for (final row in preview)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 2),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                SizedBox(
                  width: 150,
                  child: Text(
                    row.model,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(color: LunacColors.text, fontSize: 12),
                  ),
                ),
                Expanded(
                  child: Text(
                    row.change,
                    style: TextStyle(color: LunacColors.textMuted, fontSize: 12),
                  ),
                ),
              ],
            ),
          ),
      const SizedBox(height: 6),
      Row(
        children: [
          _settingsButton('确认写入', _confirmPricing),
          const SizedBox(width: 8),
          _settingsButton('放弃', _discardPricing),
        ],
      ),
    ];
  }

  /// 静默更新价格（CMD-126）：无聊天窗、零工具，只写 `config/pricing.json`。
  ///
  /// 会联网抓官方定价页 ⇒ 走隔离线程（[runSilentPricingUpdate]）；结果只落在本栏的
  /// 状态行上，**不弹任何聊天窗**，也不打断用户正在做的事。
  Future<void> _runSilentPricing() async {
    if (_costBusy) {
      return;
    }
    _rebuild(() {
      _costBusy = true;
      _costError = false;
      _costMessage = '正在静默更新价格…';
    });
    final result = await runSilentPricingUpdate();
    if (!mounted) {
      return;
    }
    _rebuild(() {
      _costBusy = false;
      _pricing = readPricingState();
      _costError = !result.ok;
      _costMessage = result.ok
          ? (result.updated > 0
                ? '已静默更新 ${result.updated} 个模型的单价'
                : '价格表已是最新，没有需要更新的模型')
          : (result.error.isEmpty ? '静默更新价格失败' : result.error);
    });
  }

  /// 状态徽标（价格表就绪 / 未定价）：小圆点 + 一行字，不占按钮位。
  Widget _statusPill({
    required Key key,
    required String text,
    required bool ok,
  }) {
    final color = ok ? LunacColors.success : LunacColors.warning;
    return Container(
      key: key,
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.12),
        border: Border.all(color: color.withValues(alpha: 0.45)),
        borderRadius: BorderRadius.circular(4),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Container(
            width: 6,
            height: 6,
            decoration: BoxDecoration(color: color, shape: BoxShape.circle),
          ),
          const SizedBox(width: 5),
          Text(text, style: TextStyle(color: color, fontSize: 10.5)),
        ],
      ),
    );
  }

  Widget _costChip({
    required Key key,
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
}
