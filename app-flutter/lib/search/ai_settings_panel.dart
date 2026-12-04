// AI 设置面板（CMD-059）：把「设置 → AI」整栏从设置面板搬进 AI 插件，
// 并在这里收口对话面板「更多设置」浮层的四页（权限 / 工作区 / 工具 / 人格）。
//
// 为什么合到一起：这两处改的其实是同一件事 —— AI 的身份（模型 / 密钥）、它能碰什么
// （工具 / 工作区 / 权限）、它怎么说（人格）、它花了多少（成本）。分散在「设置面板的
// 一栏」和「对话输入栏的一个浮层」里，用户每改一项都要先想「这项在哪儿」。
//
// 版式沿用设置面板：左侧分类抽屉 + 右侧单分类内容，分区标题是主题色浅底 +
// 左侧 3px 色条，行是扁平 `label + 控件` 的一行。
//
// 边界（docs/flutter-migration.md §一）：所有读写都走平台薄层
// （`platform/agent.dart` / `ai_provider.dart` / `skills_admin.dart` / `mcp_config.dart`
// / `usage.dart` / `curl_import.dart`），本文件只做界面与交互，不出现 FFI；
// 唯一的直接联网是「测试连通」（v1 也有这个按钮）。
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../platform/agent.dart';
import '../platform/ai_provider.dart';
import '../platform/capability_pack.dart';
import '../platform/mcp_config.dart';
import '../platform/mind_graph.dart';
import '../platform/settings.dart';
import '../platform/shell_actions.dart';
import '../platform/skills_admin.dart';
import '../platform/usage.dart';
import '../platform/usage_cost.dart';
import '../theme.dart';
import '../widgets/lunac_controls.dart';
import 'ai_settings/ai_settings_mind_pane.dart';
import 'settings/capability_pack_section.dart';

// 四个分区拆进 `ai_settings/` 的 part 文件（同一库，私有符号仍然互通）。
// 每个 part 都是 `extension ... on _AiSettingsPanelState`：字段只能留在状态类里
// （Dart 的 extension 不许声明字段），方法落在 extension 里。
//   · `ai_settings_model_pane.dart`   模型 / 用量与成本 / 工具 (MCP)；
//   · `ai_settings_skills_pane.dart`  能力与技能（能力包 + `skills/<key>/SKILL.md`）；
//   · `ai_settings_chat_pane.dart`    权限 / 工作区 / 工具 / 人格（原「更多设置」）；
//   · `ai_settings_widgets.dart`      下拉、开关、次级按钮等小组件。
//
// 「认知与演进」栏（CMD-114）是独立库 `ai_settings/ai_settings_mind_pane.dart`：
// 它自带状态（`MindGraphClient` 注入），不需要借 `_AiSettingsPanelState` 的字段。
part 'ai_settings/ai_settings_model_pane.dart';
part 'ai_settings/ai_settings_skills_pane.dart';
part 'ai_settings/ai_settings_chat_pane.dart';
part 'ai_settings/ai_settings_widgets.dart';

/// AI 设置面板的分类（CMD-080）：模型 / 工具 / 能力与技能 / 人格 / 用量与成本。
///
/// 原来的「权限」「工作区」两栏已移除：审批方式现在就在输入卡右下角切换，
/// 工作区跟预览区走；这里只留「AI 是谁、能碰什么、怎么说、花了多少」。
///
/// CMD-114 追加「认知与演进」：认知图谱体量 / 向量覆盖率 / 人类主权提案审批 /
/// 自举演进开关。它是唯一一栏「AI 记得什么、进化到什么程度」，与其余五栏并列。
///
/// CMD-120B：`skills` 栏改名「能力与技能」并把能力包（CapabilityPack）并进来 ——
/// 「装一个能力包」和「写一个技能」加的都是 AI 的能力，两个入口分居设置面板与
/// AI 设置两处，用户每加一项都要先想「这项在哪儿」。栏 id 仍是 `skills`。
const List<({String id, String label})> _aiSettingsCategories = [
  (id: 'model', label: '模型'),
  (id: 'tools', label: '工具'),
  (id: 'skills', label: '能力与技能'),
  (id: 'persona', label: '人格'),
  (id: 'cost', label: '用量与成本'),
  (id: 'mind', label: '认知与演进'),
];

/// AI 设置面板：AI 插件「更多设置」按钮 / `_startError` 空态里的「AI 设置」打开。
///
/// 在对话面板里挂成 `Positioned.fill` 整面浮层；Esc / 左上角「返回」关闭。
class AiSettingsPanel extends StatefulWidget {
  const AiSettingsPanel({
    super.key,
    required this.onClose,
    this.title = 'AI 设置',
    this.initialTab = 'model',
    this.debugSkills,
    this.debugAiConfig,
    this.debugPersonas,
    this.debugMindClient,
    this.capabilityPackClient,
    this.onSettingsChanged,
    this.onRequestAgentRestart,
  });

  /// 关闭面板（Esc / 返回按钮）。
  final VoidCallback onClose;

  /// 头部标题（独立窗里用窗口标题，内嵌时是「AI 设置」）。
  final String title;

  /// 首屏落在哪一栏；越界的 id 回落到「模型」。
  ///
  /// 「AI 未配置」空态里的「AI 设置」把用户直接送到「模型」，
  /// 这正是他们此刻唯一要做的那件事。
  final String initialTab;

  /// 技能快照的注入口（widget test 用；null ⇒ 走 `listSkills()` 真实现）。
  @visibleForTesting
  final SkillsSnapshot? debugSkills;

  /// `ai.json` 快照的注入口（widget test 用；null ⇒ 走 `readAiConfig()` 真实现）。
  @visibleForTesting
  final Map<String, dynamic>? debugAiConfig;

  /// 人格库快照的注入口（widget test 用；null ⇒ 走 `readPersonas()` 真实现）。
  @visibleForTesting
  final PersonaStore? debugPersonas;

  /// 认知图谱客户端的注入口（widget test 用；null ⇒ 走原生桥真实现）。
  @visibleForTesting
  final MindGraphClient? debugMindClient;

  /// 「能力包」段的数据来源（CMD-120B；测试注入，生产走原生桥）。
  ///
  /// null ⇒ [CapabilityPackSection] 自己用 `NativeCapabilityPackClient`；
  /// 桥接未加载时客户端自身保证「空列表 + 失败回执」，不抛异常。
  final CapabilityPackClient? capabilityPackClient;

  /// 任何会影响对话的设置被保存之后的通知（对话面板据此重读配置）。
  final VoidCallback? onSettingsChanged;

  /// 请求对话面板重启 agent（技能 / 人格 / 工具改动之后）。
  ///
  /// 为什么不在本面板自己 `stopAgent()` + `startAgent()`：只有对话面板知道手上
  /// 有没有跑着的回合（CMD-053 的三条硬约束都收在它的 `_restartAgent()` 里）。
  /// null = 没有对话面板在跑（例如从设置面板独立打开），此时不重启。
  final void Function({bool immediate, String? notice})? onRequestAgentRestart;

  @override
  State<AiSettingsPanel> createState() => _AiSettingsPanelState();
}

/// 「模型」栏四个控件的统一行高（用户 2026-11-25：精确 30px）。
///
/// 常量放在库级而不是状态类里：`ai_settings/*.dart` 的 extension 引用状态类的
/// 静态成员必须写全名（`_AiSettingsPanelState._aiRowHeight`），库级 const 更干净。
const double _kAiRowHeight = 30;

class _AiSettingsPanelState extends State<AiSettingsPanel> {
  late String _category = _initialCategory();

  /// 数据根目录（纯 Dart 测试里为 null，路径行退回相对路径）。
  final String? _dataDir = dataDirectory();

  // ── AI 模型（v1 config/ai.json 的多模型存储，CMD-078 / CMD-080）──
  /// 当前 `ai.json` 的快照（`savedModels` / `activeModelId`）。
  ///
  /// `debugAiConfig` 只给 widget test 注入：测试进程没有原生桥，`readAiConfig()`
  /// 永远是空 Map，多模型列表就无从断言。
  late Map<String, dynamic> _aiConfig = Map<String, dynamic>.from(
    widget.debugAiConfig ?? readAiConfig(),
  );

  /// 「模型」栏的保存结果提示（成功 / 失败）。
  String? _modelMessage;
  bool _modelError = false;

  // ── 技能（v1「设置 · AI · 技能」组）：`skills/<key>/SKILL.md` ──
  SkillsSnapshot _skills = const SkillsSnapshot();
  bool _skillsLoaded = false;

  /// 技能卡是否展开（默认展开：进这一栏就是为了看技能）。
  bool _skillsExpanded = true;
  String? _skillMessage;
  bool _skillMessageError = false;

  // ── 工具 (MCP)（v1 `#sp-ai` 第三组）：远端服务器配置文件的唯一入口 ──
  String? _mcpMessage;
  bool _mcpMessageError = false;

  // ── 用量与成本（v1 `buildUsageCostSection`：打开价表 / 更新价格 / 候选确认）──
  PricingState _pricing = readPricingState();
  String? _costMessage;
  bool _costError = false;

  /// 「用量与成本」仪表盘的时间范围（今天 / 近 7 天 / 近 30 天，CMD-125B1）。
  UsageRange _costRange = const UsageRange.today();

  /// 模型筛选（空串 = 全部模型）。
  String _costModel = '';

  /// 静默更新价格进行中（期间按钮禁用、状态行给内联进度）。
  bool _costBusy = false;

  // ── 权限 / 工作区 / 工具 / 人格（原对话面板「更多设置」的四页）──
  ChatSettings _settings = readChatSettings();

  /// 工具页里被勾掉的工具（保存前只在内存里）。
  final Set<String> _toolsOff = {};

  /// 「工具黑名单」卡片里手写工具名的输入框（CMD-125B2）。
  final TextEditingController _blacklistInput = TextEditingController();

  /// 黑名单是否已经从配置回填过一次（之后的重读不再覆盖用户的当场勾选）。
  bool _toolsOffLoaded = false;

  // ── 「工具」栏三块卡片的收起状态（CMD-125B2；默认全展开：进这一栏就是来看工具的）──
  bool _toolsCardExpanded = true;
  bool _blacklistCardExpanded = true;
  bool _mcpCardExpanded = true;

  /// 人格库快照（`config/personas.json`，CMD-081 列表式「人格」栏）。
  late PersonaStore _personaStore = widget.debugPersonas ?? readPersonas();

  /// 「人格」栏的保存 / 激活结果提示。
  String? _personaMessage;
  bool _personaError = false;

  /// 本页要写回给对话面板的任何提示（保存成功 / 失败）。
  String? _message;
  bool _messageError = false;

  /// 本库内 `ai_settings/*.dart` 的 extension 用的重建入口。
  ///
  /// `setState` 是 `State` 的 `@protected` 成员：extension 里直接调会被
  /// `invalid_use_of_protected_member` 拦下（`flutter analyze` 不是 0 issue）。
  /// 所以收口成这一个公开给同库的转发点，part 里统一写 `_rebuild(...)`。
  void _rebuild(VoidCallback fn) => setState(fn);

  @override
  void initState() {
    super.initState();
    _reloadSettings();
    // 「技能」首屏就直接读一次：整页打开时它是最常见的入口之一，
    // 让人先看到「正在读取…」再补一次点击没有意义。之后靠卡片上的「刷新」。
    if (_category == 'skills') {
      _refreshSkills();
    }
  }

  String _initialCategory() {
    for (final item in _aiSettingsCategories) {
      if (item.id == widget.initialTab) {
        return item.id;
      }
    }
    return _aiSettingsCategories.first.id;
  }

  @override
  void dispose() {
    _blacklistInput.dispose();
    super.dispose();
  }

  /// 把「工具 / 人格」重读一遍（保存成功后立刻回填界面）。
  void _reloadSettings() {
    _settings = readChatSettings();
    if (!_toolsOffLoaded) {
      _toolsOff
        ..clear()
        ..addAll(_settings.toolBlacklist);
      _toolsOffLoaded = true;
    }
  }

  void _selectCategory(String id) {
    if (id == _category) {
      return;
    }
    setState(() {
      _category = id;
      _message = null;
      _modelMessage = null;
      // 技能清单只在真正打开该栏时读盘（它要扫目录，别拖慢首屏）。
      if (id == 'skills' && !_skillsLoaded) {
        _refreshSkills();
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.escape): widget.onClose,
      },
      child: Focus(
        autofocus: true,
        child: Container(
          decoration: BoxDecoration(
            color: LunacColors.background,
            border: Border.all(color: LunacColors.border),
            // CMD-063：整面浮起的一块卡片（四角同半径 + 一层投影），不再是
            // 「贴住窗口上沿、只有下沿圆角」的抽屉。
            borderRadius: BorderRadius.circular(12),
            boxShadow: [
              BoxShadow(
                color: LunacColors.shadow.withValues(alpha: 0.32),
                blurRadius: 24,
                offset: const Offset(0, 8),
              ),
            ],
          ),
          clipBehavior: Clip.antiAlias,
          child: Column(
            children: [
              // 头部只留左上角的「返回」：右上角的 × 与它同一出口，纯重复。
              LunacPanelHeader(
                title: widget.title,
                onBack: widget.onClose,
                backTooltip: '返回对话（Esc）',
              ),
              Expanded(
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    // 分类抽屉宽 128px（七项都是两到四个字，够用且不挤正文）。
                    SizedBox(width: 128, child: _buildSidebar()),
                    const VerticalDivider(width: 1, thickness: 1),
                    Expanded(child: _buildPane()),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  /// 左侧分类抽屉：当前栏是主题色浅底 + 左侧 3px 色条。
  ///
  /// 收在状态类里（而不是 part 的 extension）：`_selectCategory` 是私有方法，
  /// 跨 extension 调用自己身上别的 extension 成员要过 `this`，直接写在类里最省事。
  Widget _buildSidebar() {
    return ListView(
      padding: const EdgeInsets.symmetric(vertical: 8, horizontal: 6),
      children: [
        for (final item in _aiSettingsCategories) _buildSidebarItem(item),
      ],
    );
  }

  Widget _buildSidebarItem(({String id, String label}) item) {
    final selected = item.id == _category;
    return InkWell(
      key: ValueKey('ai-settings-category-${item.id}'),
      borderRadius: BorderRadius.circular(4),
      onTap: () => _selectCategory(item.id),
      child: Container(
        margin: const EdgeInsets.only(bottom: 2),
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
        decoration: BoxDecoration(
          color: selected
              ? LunacColors.accent.withValues(alpha: 0.12)
              : Colors.transparent,
          border: Border(
            left: BorderSide(
              color: selected ? LunacColors.accent : Colors.transparent,
              width: 3,
            ),
          ),
          borderRadius: BorderRadius.circular(4),
        ),
        child: Text(
          item.label,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
            color: selected ? LunacColors.text : LunacColors.textDim,
            fontSize: 12.5,
            fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
          ),
        ),
      ),
    );
  }

  /// 右侧内容：单栏，纵向可滚，顶部一条保存结果提示。
  Widget _buildPane() {
    final List<Widget> rows = switch (_category) {
      // MCP 从设置面板搬来后并入「工具」栏：三段都是「AI 能用什么」。
      // CMD-125B2：三块都换成可折叠卡片，标题行与「技能」卡同款。
      'tools' => _buildToolsRows(),
      'skills' => _buildSkillsRows(),
      'persona' => [_section('人格', [_buildPersonaPane()])],
      'cost' => _buildCostRows(),
      'mind' => [
        AiSettingsMindPane(
          key: const ValueKey('ai-settings-mind-pane'),
          client: widget.debugMindClient,
        ),
      ],
      _ => _buildModelRows(),
    };
    return ListView(
      key: const ValueKey('ai-settings-pane'),
      padding: const EdgeInsets.fromLTRB(18, 6, 18, 18),
      children: [
        if (_message != null) ...[
          const SizedBox(height: 8),
          Text(
            _message!,
            key: const ValueKey('ai-settings-message'),
            style: TextStyle(
              color: _messageError ? LunacColors.danger : LunacColors.textMuted,
              fontSize: 11.5,
            ),
          ),
        ],
        ...rows,
      ],
    );
  }

  // ── 分区标题（主题色浅底 + 左侧 3px 色条，与设置面板逐字同款）──────

  /// 分组：v1 `.settings-group-title`（主题色浅底 + 左侧 3px 色条），下面直接接扁平行。
  /// [title] 为 null 时只画内容。
  Widget _section(String? title, List<Widget> children) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (title != null)
          Container(
            margin: const EdgeInsets.only(top: 18, bottom: 8),
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
            decoration: BoxDecoration(
              color: LunacColors.accent.withValues(alpha: 0.14),
              border: Border(
                left: BorderSide(width: 3, color: LunacColors.accent),
              ),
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
          (child) => Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: child,
          ),
        ),
      ],
    );
  }

  Widget _label(String text) =>
      Text(text, style: TextStyle(color: LunacColors.textDim, fontSize: 12.5));

  /// 数据根目录下的具体绝对路径：`<数据根>\<rel>`。
  ///
  /// 界面上不再出现安装目录占位符 —— 用户要的是「去哪儿找」。
  /// 纯 Dart 测试里没有原生桥（`dataDirectory()` 返回 null），那时退回相对路径，
  /// 也绝不回落到占位符。
  String _dataPath(String rel) {
    final dir = _dataDir;
    return dir == null || dir.isEmpty ? rel : '$dir\\$rel';
  }

  /// 一条路径的可复制展示：单行省略 + Tooltip（长路径不撑破布局，也不丢信息）。
  Widget _pathText(String path) {
    return Tooltip(
      message: path,
      child: Text(
        path,
        key: ValueKey('ai-settings-path-$path'),
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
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

  /// v1 `.settings-btn` 的等价物（细描边 + 极浅底的小按钮）。
  Widget _settingsButton(String label, VoidCallback? onPressed, {Key? key}) =>
      _SettingsButton(key: key, label: label, onPressed: onPressed);
}
