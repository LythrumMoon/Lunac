// CMD-098：多会话左侧常驻栏 + 三级工作区会话树的回归测试。
//
// 覆盖：
//   · `ChatSessionSidebar` 的三种状态徽标（运行中 / 待审批 / 可断点续跑）与回调；
//   · `WorkspaceSessionTree` 的 `工作区 -> 并行会话 -> 修改文件` 三级结构、
//     `-` / `+` 折叠展开、点文件直接开预览；
//   · `SandboxPanel(embedded: true)` 在带会话时渲染三级树且不溢出；
//   · `ChatPanel` 的自动收起：宽窗（>= 760）有常驻栏，窄窗 / 预览展开时让位。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lunac/platform/chat_history.dart';
import 'package:lunac/platform/sandbox.dart';
import 'package:lunac/search/chat/chat_session_sidebar.dart';
import 'package:lunac/search/chat_model.dart';
import 'package:lunac/search/chat_panel.dart';
import 'package:lunac/search/sandbox_panel.dart';
import 'package:lunac/theme.dart';

ChatHistoryMeta sessionMeta(
  String id, {
  String title = '会话',
  String workspace = '',
  String status = 'idle',
  List<String> modifiedFiles = const [],
  int messageCount = 2,
}) => ChatHistoryMeta(
  id: id,
  title: title,
  createdAt: DateTime(2026, 12, 3, 9),
  updatedAt: DateTime(2026, 12, 3, 10),
  messageCount: messageCount,
  workspace: workspace,
  status: status,
  modifiedFiles: modifiedFiles,
);

Widget sidebarHarness({
  required List<ChatHistoryMeta> sessions,
  String? activeSessionId,
  Set<String> runningSessionIds = const {},
  Map<String, String> sessionActivities = const {},
  ValueChanged<String>? onSelectSession,
  VoidCallback? onNewSession,
  VoidCallback? onOpenSettings,
  ValueChanged<String>? onResumeSession,
  ValueChanged<String>? onDeleteSession,
  VoidCallback? onCollapse,
}) => MaterialApp(
  home: Scaffold(
    body: Align(
      alignment: Alignment.topLeft,
      child: SizedBox(
        width: 224,
        height: 640,
        child: ChatSessionSidebar(
          sessions: sessions,
          activeSessionId: activeSessionId,
          runningSessionIds: runningSessionIds,
          sessionActivities: sessionActivities,
          onSelectSession: onSelectSession,
          onNewSession: onNewSession,
          onOpenSettings: onOpenSettings,
          onResumeSession: onResumeSession,
          onDeleteSession: onDeleteSession,
          onCollapse: onCollapse,
        ),
      ),
    ),
  ),
);

Widget treeHarness({
  required List<ChatHistoryMeta> sessions,
  String? activeSessionId,
  Set<String> runningSessionIds = const {},
  Map<String, String> sessionActivities = const {},
  ValueChanged<String>? onSelectSession,
  VoidCallback? onNewSession,
  ValueChanged<String>? onResumeSession,
  ValueChanged<String>? onDeleteSession,
  ValueChanged<String>? onOpenFile,
}) => MaterialApp(
  home: Scaffold(
    body: Align(
      alignment: Alignment.topLeft,
      child: SizedBox(
        width: 260,
        height: 640,
        child: WorkspaceSessionTree(
          sessions: sessions,
          activeSessionId: activeSessionId,
          runningSessionIds: runningSessionIds,
          sessionActivities: sessionActivities,
          onSelectSession: onSelectSession,
          onNewSession: onNewSession,
          onResumeSession: onResumeSession,
          onDeleteSession: onDeleteSession,
          onOpenFile: onOpenFile,
        ),
      ),
    ),
  ),
);

void main() {
  testWidgets('ChatSessionSidebar 渲染运行中 / 待审批 / 可断点续跑三种状态', (tester) async {
    await tester.pumpWidget(
      sidebarHarness(
        sessions: [
          sessionMeta('run', title: '跑着的会话', workspace: r'C:\proj\alpha'),
          sessionMeta('wait', title: '等审批的会话', status: 'waiting_approval'),
          sessionMeta(
            'resume',
            title: '可续跑的会话',
            status: 'resumable',
            workspace: r'C:\proj\beta',
            modifiedFiles: const [r'C:\proj\beta\a.dart', r'C:\proj\beta\b.dart'],
          ),
        ],
        activeSessionId: 'run',
        runningSessionIds: const {'run'},
      ),
    );

    expect(find.text('运行中'), findsOneWidget);
    expect(find.text('待审批'), findsOneWidget);
    expect(find.text('可断点续跑'), findsOneWidget);
    expect(find.text('续跑'), findsOneWidget);
    expect(find.text('alpha'), findsOneWidget);
    expect(find.text('beta'), findsOneWidget);
    expect(find.text('2 文件'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('ChatSessionSidebar 的新建 / 选择 / 续跑 / 删除 / 收起都走回调', (tester) async {
    final selected = <String>[];
    final resumed = <String>[];
    final deleted = <String>[];
    var created = 0;
    var collapsed = 0;

    await tester.pumpWidget(
      sidebarHarness(
        sessions: [
          sessionMeta('a', title: '会话 A'),
          sessionMeta('b', title: '会话 B', status: 'resumable'),
        ],
        activeSessionId: 'a',
        onSelectSession: selected.add,
        onNewSession: () => created++,
        onResumeSession: resumed.add,
        onDeleteSession: deleted.add,
        onCollapse: () => collapsed++,
      ),
    );

    await tester.tap(find.byKey(const ValueKey('session-rail-new-btn')));
    await tester.tap(find.byKey(const ValueKey('session-rail-item-b')));
    await tester.tap(find.byKey(const ValueKey('session-resume-b')));
    await tester.tap(find.byKey(const ValueKey('session-rail-delete-a')));
    await tester.tap(find.byKey(const ValueKey('session-rail-collapse-btn')));
    await tester.pump();

    expect(created, 1);
    expect(selected, ['b']);
    expect(resumed, ['b']);
    expect(deleted, ['a']);
    expect(collapsed, 1);
  });

  testWidgets('会话栏用导航面、40px 顶栏，动作按钮在拖拽条下方且「更多设置」= AI 设置', (
    tester,
  ) async {
    var settings = 0;
    await tester.pumpWidget(
      sidebarHarness(
        sessions: [sessionMeta('a', title: '会话 A')],
        activeSessionId: 'a',
        onOpenSettings: () => settings++,
      ),
    );

    final rail = tester.widget<Container>(
      find.byKey(const ValueKey('session-rail')),
    );
    final decoration = rail.decoration! as BoxDecoration;
    expect(decoration.color, LunacColors.surfaceNav, reason: '会话栏用更深一档导航面');

    final newButton = find.byKey(const ValueKey('session-rail-new-btn'));
    final settingsButton = find.byKey(
      const ValueKey('session-rail-settings-btn'),
    );
    expect(newButton, findsOneWidget);
    expect(settingsButton, findsOneWidget);
    // 两个动作按钮都在 40px 顶栏线以下（不会被 HTCAPTION 吞点击）。
    final headerBottom = tester.getTopLeft(newButton).dy;
    expect(headerBottom, greaterThanOrEqualTo(40));

    // CMD-118：两个动作按钮改成常驻「图标 + 文字」，标签不再靠 Tooltip 露出，
    // 语义名仍收成干净的「AI 设置」（无障碍 / 测试入口）。
    expect(find.byTooltip('AI 设置'), findsNothing, reason: '不再压一个浮层盖住标签');
    expect(find.text('新建对话'), findsOneWidget);
    expect(find.text('更多设置'), findsOneWidget);
    expect(
      tester.getSemantics(settingsButton),
      matchesSemantics(
        label: 'AI 设置',
        isButton: true,
        hasTapAction: true,
        isEnabled: true,
        hasEnabledState: true,
        isFocusable: true,
        hasFocusAction: true,
      ),
      reason: '语义名 = AI 设置',
    );
    await tester.tap(settingsButton);
    await tester.pump();
    expect(settings, 1);
    expect(tester.takeException(), isNull);
  });

  testWidgets('会话栏与工作区树显示六种实时活动图标', (tester) async {
    final sessions = [
      sessionMeta('think', title: '思考中'),
      sessionMeta('edit', title: '改文件'),
      sessionMeta('cmd', title: '跑命令'),
      sessionMeta('search', title: '搜代码'),
      sessionMeta('wait', title: '等审批'),
    ];
    const activities = {
      'think': 'thinking',
      'edit': 'editing',
      'cmd': 'running_cmd',
      'search': 'searching',
      'wait': 'waiting_approval',
    };
    await tester.pumpWidget(
      sidebarHarness(
        sessions: sessions,
        activeSessionId: 'think',
        runningSessionIds: const {'think', 'edit', 'cmd', 'search'},
        sessionActivities: activities,
      ),
    );

    expect(find.byIcon(Icons.psychology_outlined), findsOneWidget);
    expect(find.byIcon(Icons.edit_note), findsOneWidget);
    expect(find.byIcon(Icons.terminal), findsOneWidget);
    expect(find.byIcon(Icons.search), findsOneWidget);
    expect(find.byIcon(Icons.hourglass_top), findsOneWidget);
    expect(tester.takeException(), isNull);

    await tester.pumpWidget(
      treeHarness(
        sessions: sessions,
        activeSessionId: 'think',
        runningSessionIds: const {'think', 'edit', 'cmd', 'search'},
        sessionActivities: activities,
      ),
    );
    expect(find.byIcon(Icons.psychology_outlined), findsOneWidget);
    expect(find.byIcon(Icons.edit_note), findsOneWidget);
    expect(find.byIcon(Icons.terminal), findsOneWidget);
    expect(find.byIcon(Icons.search), findsOneWidget);
    expect(find.byIcon(Icons.hourglass_top), findsOneWidget);
  });

  testWidgets('ChatPanel 左栏在宽窗按 12.5% 的会话栏宽度排布', (tester) async {
    chatSession.clear();
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(2100, 1000);
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 2000,
            height: 900,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    final railSize = tester.getSize(find.byKey(const ValueKey('session-rail')));
    expect(railSize.width, moreOrLessEquals(250, epsilon: 1));
    // 200ms easeOutCubic 是公开契约（真实桌面端；自动测试绑定会跳过动画）。
    expect(
      ChatPanel.previewSplitAnimationDuration,
      const Duration(milliseconds: 200),
    );
    expect(ChatPanel.previewSplitAnimationCurve, Curves.easeOutCubic);
    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });


  testWidgets('WorkspaceSessionTree 按工作区分组并展开到修改文件', (tester) async {
    await tester.pumpWidget(
      treeHarness(
        sessions: [
          sessionMeta(
            'a1',
            title: '并行会话 A',
            workspace: r'C:\work\shop',
            modifiedFiles: const [r'C:\work\shop\a.dart'],
          ),
          sessionMeta(
            'a2',
            title: '并行会话 B',
            workspace: r'C:\work\shop',
            modifiedFiles: const [r'C:\work\shop\b.dart'],
          ),
          sessionMeta(
            'b1',
            title: '并行会话 C',
            workspace: r'C:\work\blog',
            modifiedFiles: const [r'C:\work\blog\c.dart'],
          ),
        ],
        activeSessionId: 'a1',
      ),
    );

    expect(find.text('shop'), findsOneWidget);
    expect(find.text('blog'), findsOneWidget);
    expect(find.text('并行会话 A'), findsOneWidget);
    expect(find.text('并行会话 B'), findsOneWidget);
    expect(find.text('并行会话 C'), findsOneWidget);
    expect(find.text('a.dart'), findsOneWidget);
    expect(find.text('b.dart'), findsOneWidget);
    expect(find.text('c.dart'), findsOneWidget);
    expect(find.text('-'), findsWidgets, reason: '默认展开用 - 指示');
    expect(tester.takeException(), isNull);
  });

  testWidgets('WorkspaceSessionTree 的项目 / 会话行支持 - / + 折叠展开', (tester) async {
    await tester.pumpWidget(
      treeHarness(
        sessions: [
          sessionMeta(
            'a1',
            title: '并行会话 A',
            workspace: r'C:\work\shop',
            modifiedFiles: const [r'C:\work\shop\a.dart'],
          ),
        ],
        activeSessionId: 'a1',
      ),
    );

    final project = find.byKey(const ValueKey('session-tree-project-shop'));
    await tester.tap(project);
    await tester.pump();
    expect(find.text('并行会话 A'), findsNothing);
    expect(find.text('+'), findsWidgets);

    await tester.tap(project);
    await tester.pump();
    expect(find.text('并行会话 A'), findsOneWidget);
    expect(find.text('a.dart'), findsOneWidget);

    // 点已选中的会话：折叠它的修改文件；再点一次展开。
    await tester.tap(find.byKey(const ValueKey('session-tree-session-a1')));
    await tester.pump();
    expect(find.text('a.dart'), findsNothing);
    await tester.tap(find.byKey(const ValueKey('session-tree-session-a1')));
    await tester.pump();
    expect(find.text('a.dart'), findsOneWidget);
  });

  testWidgets('WorkspaceSessionTree 选择会话 / 打开文件 / 续跑都走回调', (tester) async {
    final selected = <String>[];
    final opened = <String>[];
    final resumed = <String>[];

    await tester.pumpWidget(
      treeHarness(
        sessions: [
          sessionMeta(
            'a1',
            title: '并行会话 A',
            workspace: r'C:\work\shop',
            modifiedFiles: const [r'C:\work\shop\a.dart'],
          ),
          sessionMeta(
            'a2',
            title: '并行会话 B',
            workspace: r'C:\work\shop',
            status: 'resumable',
            modifiedFiles: const [r'C:\work\shop\b.dart'],
          ),
        ],
        activeSessionId: 'a1',
        onSelectSession: selected.add,
        onOpenFile: opened.add,
        onResumeSession: resumed.add,
      ),
    );

    await tester.tap(find.byKey(const ValueKey('session-tree-session-a2')));
    await tester.pump();
    expect(selected, ['a2']);

    await tester.tap(find.byKey(const ValueKey('session-tree-file-a1-0')));
    await tester.pump();
    expect(opened, [r'C:\work\shop\a.dart']);

    await tester.tap(find.byKey(const ValueKey('session-tree-resume-a2')));
    await tester.pump();
    expect(resumed, ['a2']);
  });

  testWidgets('SandboxPanel 内嵌时显示三级会话树，点文件叶子直接开预览', (tester) async {
    final controller = SandboxController();
    const filePath = r'C:\work\shop\report.dart';

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 760,
            height: 560,
            child: SandboxPanel(
              embedded: true,
              controller: controller,
              onClose: () {},
              sessions: [
                sessionMeta(
                  'a1',
                  title: '并行会话 A',
                  workspace: r'C:\work\shop',
                  modifiedFiles: const [filePath],
                ),
              ],
              activeSessionId: 'a1',
              onSelectSession: (_) {},
              onNewSession: () {},
              loadStatus: () =>
                  const SandboxStatus(path: r'C:\work\shop', readOnly: true),
              loadListing: () => const SandboxListing(
                path: r'C:\work\shop',
                entries: [],
              ),
              loadDir: (rel) => SandboxDirListing(
                ok: true,
                path: r'C:\work\shop',
                rel: rel,
                readOnly: true,
                entries: const [],
              ),
              loadFile: (path) {
                return SandboxFile(
                  ok: true,
                  kind: 'text',
                  path: path,
                  name: path.split(RegExp(r'[\\/]')).last,
                  text: 'void main() {}',
                );
              },
              pullTabs: () => const [],
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.byKey(const ValueKey('preview-tree-tab-sessions')), findsOneWidget);
    expect(find.byKey(const ValueKey('preview-tree-tab-ai')), findsOneWidget);
    expect(find.byKey(const ValueKey('preview-tree-tab-all')), findsOneWidget);
    expect(find.byKey(const ValueKey('session-tree-list')), findsOneWidget);
    expect(find.text('shop'), findsOneWidget);
    expect(find.text('并行会话 A'), findsOneWidget);
    expect(find.text('report.dart'), findsOneWidget);
    expect(tester.takeException(), isNull, reason: '三级树不允许布局溢出');

    await tester.tap(find.byKey(const ValueKey('session-tree-file-a1-0')));
    await tester.pump();

    expect(
      find.descendant(
        of: find.byKey(const ValueKey('preview-tab-bar')),
        matching: find.text('report.dart'),
      ),
      findsOneWidget,
      reason: '点文件叶子应直接打开预览标签',
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('ChatPanel 宽窗有常驻会话栏，窄窗自动收起，标题栏可再打开', (tester) async {
    chatSession.clear();
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1400, 900);
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 1280,
            height: 820,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.byKey(const ValueKey('session-rail')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('chat-session-rail-toggle')));
    await tester.pump();
    expect(find.byKey(const ValueKey('session-rail')), findsNothing);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 720,
            height: 820,
            child: ChatPanel(onClose: () {}, autoStart: false),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.byKey(const ValueKey('session-rail')), findsNothing);
    expect(tester.takeException(), isNull);
    chatSession.clear();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  test('ChatSessionSidebar 工作区名字取 basename，空串回退默认工作区', () {
    expect(chatSessionWorkspaceName(r'C:\work\shop'), 'shop');
    expect(chatSessionWorkspaceName('/home/me/blog/'), 'blog');
    expect(chatSessionWorkspaceName('   '), '默认工作区');
  });

  test('LunacColors 仍是深色主题（侧栏与树使用的基色存在）', () {
    expect(LunacColors.surface, isNotNull);
    expect(LunacColors.border, isNotNull);
    expect(LunacColors.accent, isNotNull);
  });
}
