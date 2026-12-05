part of '../ai_settings_panel.dart';

// 「能力与技能」栏：能力包（`CapabilityPackSection`）+ `skills/<key>/SKILL.md`
// 的列出 / 新建 / 编辑 / 查看 / 隐藏 / 恢复。
//
// CMD-120B：原「设置 → 插件」里的能力包段整段搬到这里（同一组件、零改动），
// 两者中间只隔一条 hairline —— 上面是「装来的能力」，下面是「自己写的技能」。
//
// CMD-059：整段从 `settings_panel.dart` 原样搬来，`skills-*` / `skill-*` 的
// ValueKey 与三档来源（内置 / 用户 / 插件）的行为一字未改。唯一的语义变化
// 是**重启**：原来这里自己 `stopAgent()` + `startAgent()`，现在改成回调
// 对话面板 —— 只有它知道手上有没有跑着的回合（CMD-053）。

extension _AiSettingsSkillsPane on _AiSettingsPanelState {
    void _refreshSkills() {
      final snapshot = widget.debugSkills ?? listSkills();
      if (!mounted) {
        return;
      }
      _rebuild(() {
        _skills = snapshot;
        _skillsLoaded = true;
      });
    }

    Future<void> _createSkill() async {
      const template =
          '---\nname: 新技能\ndescription: 一句话说明什么时候该用这个技能\n---\n\n'
          '（正文：给模型的操作步骤 / 约束。需要长资料时放到同目录的其它文件里，'
          '正文用相对路径引用。）\n';
      await _showSkillEditor(key: '', content: template, keyEditable: true);
    }

    Future<void> _editSkill(SkillEntry skill) async {
      final read = readSkill(skill.key);
      if (!read.ok) {
        _rebuild(() {
          _skillMessageError = true;
          _skillMessage = read.error.isEmpty ? '读不了 ${skill.key}' : read.error;
        });
        return;
      }
      await _showSkillEditor(
        key: skill.key,
        content: read.content,
        keyEditable: false,
      );
    }

  /// 内置技能的「查看」：只读对话框，没有保存按钮。
  ///
  /// 内置正文编在二进制里（Rust 侧拒绝写入），所以这里不给编辑入口 ——
  /// 摆一个点了必然失败的保存按钮不如干脆只读。
    Future<void> _viewSkill(SkillEntry skill) async {
      final read = readSkill(skill.key);
      if (!read.ok) {
        _rebuild(() {
          _skillMessageError = true;
          _skillMessage = read.error.isEmpty ? '读不了 ${skill.key}' : read.error;
        });
        return;
      }
      if (!mounted) {
        return;
      }
      await showDialog<void>(
        context: context,
        builder: (ctx) => AlertDialog(
          backgroundColor: LunacColors.background,
          title: Text(
            '内置技能：${skill.title}',
            style: TextStyle(color: LunacColors.text, fontSize: 13.5),
          ),
          content: SizedBox(
            width: 520,
            height: 380,
            child: SingleChildScrollView(
              child: SelectableText(
                read.content,
                style: TextStyle(
                  color: LunacColors.textDim,
                  fontSize: 11.5,
                  height: 1.5,
                ),
              ),
            ),
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.of(ctx).pop(),
              child: const Text('关闭'),
            ),
          ],
        ),
      );
    }

    Future<void> _showSkillEditor({
      required String key,
      required String content,
      required bool keyEditable,
    }) async {
      final keyController = TextEditingController(text: key);
      final contentController = TextEditingController(text: content);
  // 检查结果（局部状态）：只在对话框里显示，不落盘、不进 `_skillMessage` ——
  // 用户可能改了正文再检查，面板那条消息会被下一次保存覆盖。
      SkillScan? scan;
      final saved = await showDialog<bool>(
        context: context,
        builder: (ctx) => StatefulBuilder(
          builder: (ctx, setDialogState) => AlertDialog(
            backgroundColor: LunacColors.background,
            title: Text(
              keyEditable ? '新建技能' : '编辑技能：$key',
              style: TextStyle(color: LunacColors.text, fontSize: 13.5),
            ),
            content: SizedBox(
              width: 520,
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  TextField(
                    controller: keyController,
                    enabled: keyEditable,
                    style: TextStyle(color: LunacColors.text, fontSize: 12.5),
                    decoration: lunacInputDecoration(
                      labelText: 'key（目录名）',
                      hintText: '只允许字母 / 数字 / _ / -，例如 code-review',
                    ),
                  ),
                  const SizedBox(height: 10),
                  TextField(
                    controller: contentController,
                    minLines: 12,
                    maxLines: 18,
                    style: TextStyle(
                      color: LunacColors.text,
                      fontSize: 12,
                      fontFamily: 'Consolas',
                      fontFamilyFallback: const ['Courier New', 'monospace'],
                    ),
                    decoration: lunacInputDecoration(labelText: 'SKILL.md'),
                  ),
                  if (scan != null)
                    Padding(
                      padding: const EdgeInsets.only(top: 8),
                      child: Text(
                        '安全检查：${scan!.label}'
                        '${scan!.findings.isEmpty ? '' : ' —— ${scan!.summary}'}',
                        style: TextStyle(
                          color: scan!.danger
                              ? LunacColors.danger
                              : LunacColors.textMuted,
                          fontSize: 11,
                          height: 1.4,
                        ),
                      ),
                    ),
                ],
              ),
            ),
            actions: [
              TextButton(
                onPressed: () => setDialogState(() {
                  scan = scanSkill(contentController.text);
                }),
                child: const Text('检查'),
              ),
              TextButton(
                onPressed: () => Navigator.of(ctx).pop(false),
                child: const Text('取消'),
              ),
              TextButton(
                onPressed: () => Navigator.of(ctx).pop(true),
                child: const Text('保存'),
              ),
            ],
          ),
        ),
      );
      final result = saved == true
          ? saveSkill(
              key: keyController.text.trim(),
              content: contentController.text,
            )
          : null;
      keyController.dispose();
      contentController.dispose();
      if (result == null || !mounted) {
        return;
      }
      _rebuild(() {
        _skillMessageError = !result.ok;
        _skillMessage = result.ok ? '已保存 ${result.key}' : result.error;
      });
      if (result.ok) {
        _refreshSkills();
  // 新建 / 编辑保存后自动让 agent 重读清单，不再要求用户点「重启 AI」。
        _autoRestartAgentForSkills();
      }
    }

    Future<void> _deleteSkill(SkillEntry skill) async {
  // 内置技能删不掉（正文编在二进制里）：说清楚「只是隐藏 + 可恢复」，
  // 不能写成「此操作不可撤销」——那是骗用户。
      final confirmed = await showDialog<bool>(
        context: context,
        builder: (ctx) => AlertDialog(
          backgroundColor: LunacColors.background,
          title: Text(
            skill.builtin ? '隐藏内置技能「${skill.title}」' : '删除技能「${skill.title}」',
            style: TextStyle(color: LunacColors.text, fontSize: 13.5),
          ),
          content: Text(
            skill.builtin
                ? '内置技能随程序分发，删不掉；这里只会把它从技能列表和 AI 的清单里'
                      '隐藏起来（plugin-data/ai/extensions/.hidden-skills.json）。'
                      '随时可以点技能卡标题行的「恢复」还原。'
                : '整个目录 plugin-data/ai/extensions/${skill.key} 会被删掉（含里面的资源文件）。此操作不可撤销。',
            style: TextStyle(
              color: LunacColors.textDim,
              fontSize: 12,
              height: 1.5,
            ),
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.of(ctx).pop(false),
              child: const Text('取消'),
            ),
            TextButton(
              onPressed: () => Navigator.of(ctx).pop(true),
              child: Text(
                skill.builtin ? '隐藏' : '删除',
                style: TextStyle(color: LunacColors.danger),
              ),
            ),
          ],
        ),
      );
      if (confirmed != true) {
        return;
      }
      final result = deleteSkill(skill.key);
      if (!mounted) {
        return;
      }
      _rebuild(() {
        _skillMessageError = !result.ok;
        _skillMessage = result.ok
            ? (result.hidden ? '已隐藏 ${skill.key}（可恢复）' : '已删除 ${skill.key}')
            : result.error;
      });
      if (result.ok) {
        _refreshSkills();
        _autoRestartAgentForSkills();
      }
    }

  /// 「恢复默认技能」：清空隐藏清单，被藏起来的内置技能全部回到列表。
    Future<void> _restoreBuiltinSkills() async {
      final result = restoreBuiltinSkills();
      if (!mounted) {
        return;
      }
      _rebuild(() {
        _skillMessageError = !result.ok;
        _skillMessage = result.ok
            ? (result.restored == 0
                  ? '本来就没有隐藏的技能'
                  : '已恢复 ${result.restored} 个内置技能')
            : result.error;
      });
      if (result.ok) {
        _refreshSkills();
        _autoRestartAgentForSkills();
      }
    }

  /// 技能清单是 agent 进程启动时读一次的，所以改完必须让它重读。
  ///
  /// 自动做、不再给「重启 AI」按钮：静默重启（`stopAgent()` + `startAgent()`），
  /// 测试里没有原生桥时 `startAgent()` 回一句可读原因，这里只是把它如实写进
  /// `_skillMessage`，不抛异常、不弹窗。
    void _autoRestartAgentForSkills() {
      if (!agentRunning) {
        return;
      }
      stopAgent();
      final reason = startAgent();
      if (!mounted) {
        return;
      }
      _rebuild(() {
        _skillMessageError = reason != null;
        _skillMessage = reason == null
            ? 'AI 已重启：技能清单已重读（正在进行的回合已结束）'
            : 'AI 重启失败：$reason';
      });
    }

    Widget _skillsCard() {
      return Container(
        decoration: BoxDecoration(
          border: Border.all(color: LunacColors.border),
          borderRadius: BorderRadius.circular(4),
        ),
        clipBehavior: Clip.antiAlias,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _skillsHeader(),
            if (_skillsExpanded) ...[
              const Divider(height: 1, thickness: 1),
              Padding(
                padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: _buildSkillRows(),
                ),
              ),
            ],
  // 卡片底部：「恢复默认技能」只在内置技能被隐藏过时出现（收起状态也看得见，
  // 否则用户藏完了合上卡片就找不到撤回入口）。
            if (_skills.hiddenBuiltinCount > 0) ...[
              const Divider(height: 1, thickness: 1),
              Padding(
                padding: const EdgeInsets.fromLTRB(10, 6, 10, 8),
                child: Row(
                  children: [
                    Expanded(
                      child: Text(
                        '已隐藏 ${_skills.hiddenBuiltinCount} 个内置技能',
                        style: TextStyle(
                          color: LunacColors.textMuted,
                          fontSize: 11,
                        ),
                      ),
                    ),
                    _settingsButton(
                      '恢复默认技能 (${_skills.hiddenBuiltinCount})',
                      _restoreBuiltinSkills,
                      key: const ValueKey('skills-restore'),
                    ),
                  ],
                ),
              ),
            ],
          ],
        ),
      );
    }

  /// 卡片标题行：整行 `InkWell` 都切换收起 / 展开，右侧按钮自己吃掉点击不跟着折叠。
  ///
  /// 配色沿用 `_section` 的标题条（accent 淡底 + 左侧 3px 竖条），这样它夹在
  /// 「AI 模型」「工具 (MCP)」之间仍然是一组的观感，只是多了收起能力。
    Widget _skillsHeader() {
      final count = _skillsLoaded ? _skills.entries.length : null;
      return Material(
        color: LunacColors.accent.withValues(alpha: 0.14),
        child: InkWell(
          key: const ValueKey('skills-header'),
          onTap: () => _rebuild(() => _skillsExpanded = !_skillsExpanded),
          child: Container(
            decoration: BoxDecoration(
              border: Border(
                left: BorderSide(width: 3, color: LunacColors.accent),
              ),
            ),
            padding: const EdgeInsets.fromLTRB(7, 2, 4, 2),
            child: Row(
              children: [
                Text(
                  '技能',
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 13.5,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                if (count != null) ...[
                  const SizedBox(width: 6),
                  Text(
                    '$count',
                    style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
                  ),
                ],
  // 有内置技能被「删除」（= 隐藏）过：条数在卡片底部报，恢复按钮也在那儿
  // （spec CMD-052A：标题行不再塞按钮，免得挤掉刷新 / 新建两个图标）。
                const Spacer(),
                if (_skillsExpanded) ...[
                  _skillIconButton(
                    key: const ValueKey('skills-refresh'),
                    icon: Icons.refresh,
                    tooltip: '刷新技能',
                    onTap: _refreshSkills,
                  ),
                  _skillIconButton(
                    key: const ValueKey('skills-create'),
                    icon: Icons.add,
                    tooltip: '新建技能',
                    onTap: _createSkill,
                  ),
                  _skillIconButton(
                    key: const ValueKey('skills-collapse'),
                    icon: Icons.keyboard_arrow_up,
                    tooltip: '收起',
                    onTap: () => _rebuild(() => _skillsExpanded = false),
                  ),
                ] else
                  _skillIconButton(
                    key: const ValueKey('skills-expand'),
                    icon: Icons.keyboard_arrow_down,
                    tooltip: '展开',
                    onTap: () => _rebuild(() => _skillsExpanded = true),
                  ),
              ],
            ),
          ),
        ),
      );
    }

  /// 标题行右侧的纯图标按钮（24px 命中区，没有文字标签）。
    Widget _skillIconButton({
      required Key key,
      required IconData icon,
      required String tooltip,
      required VoidCallback onTap,
    }) {
      return IconButton(
        key: key,
        icon: Icon(icon, size: 18),
        tooltip: tooltip,
        color: LunacColors.textDim,
        visualDensity: VisualDensity.compact,
        padding: EdgeInsets.zero,
        constraints: const BoxConstraints.tightFor(width: 28, height: 28),
        onPressed: onTap,
      );
    }

    List<Widget> _buildSkillRows() {
      final rows = <Widget>[_pathText(_dataPath(r'plugin-data\ai\extensions'))];
      if (_skills.error.isNotEmpty) {
        rows.add(_hint(_skills.error));
      }
      if (!_skillsLoaded) {
        rows.add(_hint('正在读取…'));
        return rows;
      }
      if (_skills.entries.isEmpty) {
        rows.add(_hint('还没有技能。'));
      }
  // 行与行之间加一条 hairline：描述只有一行，没有分隔会糊成一片。
      for (var i = 0; i < _skills.entries.length; i++) {
        if (i > 0) {
          rows.add(const Divider(height: 1, thickness: 1));
        }
        rows.add(_buildSkillRow(_skills.entries[i]));
      }
      if (_skillMessage != null) {
        rows.add(
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text(
              _skillMessage!,
              style: TextStyle(
                color: _skillMessageError
                    ? LunacColors.danger
                    : LunacColors.textDim,
                fontSize: 11,
              ),
            ),
          ),
        );
      }
      return rows;
    }

    Widget _buildSkillRow(SkillEntry skill) {
  // 插件自带的技能（`status == 'plugin'`）：只读、跟着插件走，不给删除 ——
  // 删了下次插件加载又回来，那是骗人。
      final isPlugin = skill.status == 'plugin';
      final description = skill.description.isNotEmpty
          ? skill.description
          : skill.key;
      return Padding(
        padding: const EdgeInsets.symmetric(vertical: 6),
        child: Row(
          key: ValueKey('skill-row-${skill.key}'),
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Padding(
              padding: const EdgeInsets.only(top: 1),
              child: Icon(
                Icons.auto_awesome_outlined,
                size: 13,
                color: skill.valid ? LunacColors.textMuted : LunacColors.danger,
              ),
            ),
            const SizedBox(width: 6),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
  // 标题单行 + 徽章：标题自己 Flexible，超长只出省略号，
  // 不会把右侧按钮挤出去（用户报障的就是这个宽度溢出）。
                  Row(
                    children: [
                      Flexible(
                        child: Text(
                          skill.title,
                          key: ValueKey('skill-title-${skill.key}'),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: skill.valid
                                ? LunacColors.text
                                : LunacColors.danger,
                            fontSize: 12.5,
                          ),
                        ),
                      ),
                      if (skill.fork) ...[
                        const SizedBox(width: 6),
                        _skillBadge('子代理', LunacColors.accent),
                      ],
                      if (isPlugin) ...[
                        const SizedBox(width: 6),
                        _skillBadge('插件', LunacColors.accent),
                      ],
                      if (!skill.valid) ...[
                        const SizedBox(width: 6),
                        _skillBadge('读不了', LunacColors.danger),
                      ],
                      if (skill.builtin) ...[
                        const SizedBox(width: 6),
                        _skillBadge('内置', LunacColors.textMuted),
                      ],
                    ],
                  ),
                  const SizedBox(height: 1),
  // 一行描述（`title == key` 时不再重复拼 `${key} · `）；
  // 全文挂在 Tooltip 上，长描述不靠截断也能看全。
                  Tooltip(
                    message: skill.description.isEmpty
                        ? skill.key
                        : skill.description,
                    child: Text(
                      description,
                      key: ValueKey('skill-desc-${skill.key}'),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 11,
                      ),
                    ),
                  ),
                ],
              ),
            ),
            const SizedBox(width: 6),
  // 用户技能：编辑 + 删除；内置技能：查看（只读）+ 删除（= 隐藏）。
            if (!isPlugin) ...[
              if (skill.builtin)
                _settingsButton('查看', () => _viewSkill(skill))
              else
                _settingsButton('编辑', () => _editSkill(skill)),
              const SizedBox(width: 4),
              _settingsButton(
                '删除',
                () => _deleteSkill(skill),
                key: ValueKey('skill-delete-${skill.key}'),
              ),
            ],
          ],
        ),
      );
    }

    Widget _skillBadge(String text, Color color) {
      return Container(
        padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1),
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.16),
          borderRadius: BorderRadius.circular(4),
        ),
        child: Text(text, style: TextStyle(color: color, fontSize: 9.5)),
      );
    }

  /// 「能力与技能」栏的一整屏：能力包段 + 技能卡（卡片自带收起 / 展开与恢复默认）。
  ///
  /// 路径行由卡片自己画（`_skillsHeader` 展开后的第一行就是
  /// `plugin-data\ai\extensions`），这里不再重复一遍 —— 重复会让同一路径在一屏里
  /// 出现两次，「只有一个路径行」这种断言也就没法表达。
    List<Widget> _buildSkillsRows() {
      return [
        CapabilityPackSection(
          key: const ValueKey('ai-settings-capability-pack'),
          client: widget.capabilityPackClient,
        ),
        const Divider(height: 18, thickness: 1),
        _skillsCard(),
        if (_skillMessage != null)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text(
              _skillMessage!,
              style: TextStyle(
                color: _skillMessageError
                    ? LunacColors.danger
                    : LunacColors.textMuted,
                fontSize: 11,
              ),
            ),
          ),
      ];
    }

}
