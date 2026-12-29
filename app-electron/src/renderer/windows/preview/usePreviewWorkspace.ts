/**
 * Preview workspace state: the tab strip model, the embedded terminal drawer,
 * the URL / Computer-Use / 上下文 / 并行 / Review openers and the tab-closing
 * operations. Everything `PreviewPanel` renders is produced here.
 */

import {
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";

import {
  buildUniversalSearchItems,
  useUniversalSearchShortcut,
  type ChangeReviewFile,
  type UniversalSearchSideChat,
} from "../../components/UniversalSearch";
import {
  COMPUTER_USE_TAB,
  CONTEXT_TAB,
  REVIEW_TAB,
  SIDE_CHAT_TAB,
  reorderPreviewTabs,
  sideChatTabId,
  syncSideChatTabs,
  tabTitleFromPath,
  withComputerUseTab,
  withContextTab,
  withReviewTab,
  withSideChatSessionTab,
  type PreviewTab,
} from "./TabBar";
import { isPreviewImagePath } from "./ImagePreview";
import { type WorkspaceProject } from "./WorkspaceTree";
import type { WorkspaceFileEntry } from "./WorkspacePathBar";
import { urlTabTitle } from "./UrlPreview";
import { copyTextToClipboard, postDaemon } from "./previewBridge";
import {
  WORKSPACE_TAB,
  WORKTREE_TAB,
  type PreviewMenuGroup,
  type PreviewSideChatBinding,
  type PreviewTabState,
  type PreviewTerminalTab,
} from "./previewTypes";
import {
  isPathInsideRoot,
  loadStored,
  nextTerminalTab,
  noSideChatSessionSnapshot,
  noopSubscribe,
  previewFileTabId,
  reviewTexts,
  revealDirectoryOf,
  saveStored,
  sideChatRunningSnapshot,
  sideChatSessionsSnapshot,
  visiblePreviewTabs,
  withWorktreeTab,
} from "./previewModel";
import type { ReviewTurnGroup } from "./ReviewTab";
import type { SubagentWorktreeItem } from "../../api/daemonClient";

/** Host inputs the workspace state depends on. */
export interface PreviewWorkspaceContext {
  activeWorkspace: string;
  defaultSidebarVisible: boolean;
  initialTabs?: PreviewTab[];
  initialActiveTabId?: string;
  projectRoot: string;
  storageKey: string | null;
  visible: boolean;
  searchShortcut: boolean;
  projects: WorkspaceProject[];
  searchHunks?: readonly ChangeReviewFile[];
  reviewGroups?: readonly ReviewTurnGroup[];
  sideChat?: PreviewSideChatBinding;
  worktrees: readonly SubagentWorktreeItem[];
  onOpenFile?: (path: string) => void;
  onOpenSearch?: () => void;
  onOpenTerminal?: () => void;
  onCloseTerminal?: (terminalId: string) => void;
  onRefreshWorktrees?: () => void;
}

export function usePreviewWorkspace(context: PreviewWorkspaceContext) {
  const {
    activeWorkspace,
    defaultSidebarVisible,
    initialTabs,
    initialActiveTabId,
    projectRoot,
    storageKey,
    visible,
    searchShortcut,
    projects,
    searchHunks,
    reviewGroups,
    sideChat,
    worktrees,
    onOpenFile,
    onOpenSearch,
    onOpenTerminal,
    onCloseTerminal,
    onRefreshWorktrees,
  } = context;

  const bootstrap = useRef<PreviewTabState | null>(null);
  if (bootstrap.current === null) {
    const stored = initialTabs ? null : storageKey ? loadStored(storageKey) : null;
    const base: PreviewTabState = initialTabs
      ? {
          tabs: initialTabs.some((tab) => tab.kind === "workspace")
            ? initialTabs.map((tab) => ({ ...tab }))
            : [{ ...WORKSPACE_TAB }, ...initialTabs.map((tab) => ({ ...tab }))],
          active: initialActiveTabId ?? WORKSPACE_TAB.id,
        }
      : stored ?? { tabs: [{ ...WORKSPACE_TAB }], active: WORKSPACE_TAB.id };
    // 侧对话 Slice 2：每条侧对话会话在标签条里占自己的标签（标题 = 总结标题）。
    // 旧版落盘的裸 `side-chat` 占位不自动展开；第一次打开会话时升级它。
    // 工作区 is only the empty-strip placeholder, so it never survives next to
    // real tabs.
    bootstrap.current = { tabs: visiblePreviewTabs(base.tabs), active: base.active };
    if (!bootstrap.current.tabs.some((tab) => tab.id === bootstrap.current!.active)) {
      bootstrap.current.active = bootstrap.current.tabs[0]?.id ?? WORKSPACE_TAB.id;
    }
  }

  const [tabs, setTabs] = useState<PreviewTab[]>(bootstrap.current.tabs);
  const [activeId, setActiveId] = useState(bootstrap.current.active);
  /** Which top-left group dropdown is open. One at a time, click again closes. */
  const [openMenu, setOpenMenu] = useState<PreviewMenuGroup | null>(null);
  const menuGroupRef = useRef<HTMLDivElement>(null);
  const [sidebarVisible, setSidebarVisible] = useState(defaultSidebarVisible);
  const [searchOpen, setSearchOpen] = useState(false);
  const [terminalOpen, setTerminalOpen] = useState(false);
  const [terminalTabs, setTerminalTabs] = useState<PreviewTerminalTab[]>([
    { id: "terminal-1", label: "终端 1" },
  ]);
  const [activeTerminalId, setActiveTerminalId] = useState("terminal-1");
  const [sideChatPending, setSideChatPending] = useState<string | null>(null);
  const [treeReloadToken, setTreeReloadToken] = useState(0);
  /**
   * 新建文件：内联输入条取代 `window.prompt`（Electron 渲染进程里它直接抛错）。
   * `parent` 是目标目录，空串表示工作区根。
   */
  const [newFilePrompt, setNewFilePrompt] = useState<{ parent: string } | null>(null);
  const [newFileName, setNewFileName] = useState("");
  /** 惰性工作区文件索引：整个会话只扫一次，`treeReloadToken` 变化后重扫。 */
  const workspaceFilesRef = useRef<{ root: string; token: number; files: WorkspaceFileEntry[] } | null>(
    null,
  );
  /** Local accept/reject results per reviewed file, keyed by absolute path. */
  const [reviewEdits, setReviewEdits] = useState<Record<string, string>>({});

  const workspaceRoot = (activeWorkspace || projectRoot || "").trim();

  const openSearch = () => {
    if (onOpenSearch) {
      onOpenSearch();
    } else {
      setSearchOpen(true);
    }
  };
  useUniversalSearchShortcut(openSearch, searchShortcut && visible);

  const sideChatStore = sideChat?.controller;
  /**
   * Side-chat sessions are indexed by universal search (Batch 13), so the panel
   * re-renders whenever the list gains, renames or switches a session.
   */
  const sideChatSessions = useSyncExternalStore<readonly UniversalSearchSideChat[]>(
    sideChatStore ? sideChatStore.subscribe : noopSubscribe,
    sideChatStore
      ? () => sideChatStore.getSnapshot().sessions
      : sideChatSessionsSnapshot,
  );

  const searchItems = useMemo(
    () =>
      buildUniversalSearchItems({
        sideChats: sideChatSessions,
        sessions: projects.flatMap((project) =>
          project.sessions.map((session) => ({
            id: session.id,
            title: session.title,
            workspace: project.workspace,
          })),
        ),
        files: projects.flatMap((project) =>
          project.sessions.flatMap((session) =>
            session.files.map((file) => ({ path: file.path })),
          ),
        ),
        hunks: searchHunks,
      }),
    [projects, searchHunks, sideChatSessions],
  );

  /**
   * 悬浮文件树按钮的徽章数据：优先统计 Review 的按轮次分组（同一路径去重，
   * 后出现的 status 覆盖先前的），`reviewGroups` 为空时退回 `projects` 里
   * 各会话的 `files`。`deleted` / `removed` / `D` 计入删除，其余变更计入更改。
   */
  const { modifiedCount, deletedCount } = useMemo(() => {
    const byPath = new Map<string, string>();
    const isDeletedStatus = (status?: string) => {
      const normalized = (status ?? "").trim().toLowerCase();
      return normalized === "deleted" || normalized === "removed" || normalized === "d";
    };
    const record = (path: string, status?: string) => {
      const key = path.trim();
      if (key) {
        byPath.set(key, status ?? "");
      }
    };

    for (const group of reviewGroups ?? []) {
      for (const file of group.files ?? []) {
        record(file.path, file.status);
      }
    }
    if (byPath.size === 0) {
      for (const project of projects) {
        for (const session of project.sessions ?? []) {
          for (const file of session.files ?? []) {
            record(file.path, file.status);
          }
        }
      }
    }

    let modified = 0;
    let deleted = 0;
    for (const status of byPath.values()) {
      if (isDeletedStatus(status)) {
        deleted += 1;
      } else {
        modified += 1;
      }
    }
    return { modifiedCount: modified, deletedCount: deleted };
  }, [reviewGroups, projects]);

  useEffect(() => {
    if (storageKey) {
      saveStored(storageKey, { tabs, active: activeId });
    }
  }, [activeId, storageKey, tabs]);

  /**
   * 后台保活: Computer Use / URL tabs keep their tool mounted while the user
   * looks at another tab (`display:none` instead of unmounting), so switching to
   * 侧对话 or a file never kills a running session. These two hooks sit before
   * the `visible` early return so they always run in the same order.
   */
  const cacheableToolTabs = useMemo(
    () => tabs.filter((tab) => tab.kind === "computer-use" || tab.kind === "url"),
    [tabs],
  );

  /** Whether a Computer Use session is live on the desktop right now. */
  const [computerUseBusy, setComputerUseBusy] = useState(false);
  /** The side chat runs off its own controller, so subscribe for its turn flag. */
  const sideChatRunning = useSyncExternalStore(
    sideChatStore ? sideChatStore.subscribe : noopSubscribe,
    sideChatStore ? () => sideChatStore.getSnapshot().running : sideChatRunningSnapshot,
  );
  /** Active side-chat session id: the strip keys its tabs and running flag on it. */
  const sideChatActiveSession = useSyncExternalStore(
    sideChatStore ? sideChatStore.subscribe : noopSubscribe,
    sideChatStore ? () => sideChatStore.getSnapshot().activeSessionId : noSideChatSessionSnapshot,
  );

  /** Keep every side-chat tab's title in step with its session summary. */
  useEffect(() => {
    if (!sideChatStore) {
      return;
    }
    setTabs((current) => {
      const next = syncSideChatTabs(current, sideChatSessions);
      if (next.length === current.length && next.every((tab, i) => tab === current[i])) {
        return current;
      }
      return next.length > 0 ? next : current;
    });
  }, [sideChatStore, sideChatSessions]);


  const terminalVisible = terminalOpen && terminalTabs.length > 0;
  const activeTab = tabs.find((tab) => tab.id === activeId) ?? tabs[0] ?? { ...WORKSPACE_TAB };

  /**
   * F3：`上下文` / `Review` 这类非文件标签是要**读**的版面（环形占用率、
   * 分类网格、差异行）。浮动文件树开着会正好压在它们上面，所以切到这些
   * 标签时自动收起抽屉 —— 只收起一次（`lastAutoHiddenRef` 记住已经收过哪
   * 个标签），用户若再次手动展开，停留在这个标签期间不会再被抢走。
   */
  const autoHideTreeFor = useMemo<ReadonlySet<string>>(
    () => new Set(["context", "review"]),
    [],
  );
  const lastAutoHiddenRef = useRef<string>("");
  const activeTabKind = activeTab.kind;
  const activeTabId = activeTab.id;
  useEffect(() => {
    if (!autoHideTreeFor.has(activeTabKind)) {
      // 离开这个标签就清掉记忆，下次再进来仍会重新收一次。
      lastAutoHiddenRef.current = "";
      return;
    }
    if (lastAutoHiddenRef.current === activeTabId) {
      return;
    }
    lastAutoHiddenRef.current = activeTabId;
    setSidebarVisible(false);
  }, [activeTabKind, activeTabId, autoHideTreeFor]);
  const sideChatOpen = Boolean(sideChat) && activeTab.kind === "side-chat";
  /** 标签页上这条侧对话标签对应的会话 id（`target` 里存的就是它）。 */
  const sideChatTabSessionId = sideChatOpen ? activeTab.target ?? "" : "";
  const computerUseActive = activeTab.kind === "computer-use";
  /**
   * Tabs whose work continues in the background. The strip only shows the
   * breathing indicator on tabs that are not currently on screen, so the active
   * tab's own status row never gets a duplicate marker.
   */
  const runningTabIds = [
    ...cacheableToolTabs
      .filter((tab) => tab.kind === "computer-use" && computerUseBusy)
      .map((tab) => tab.id),
    ...(sideChatRunning && sideChatActiveSession
      ? [sideChatTabId(sideChatActiveSession)]
      : []),
  ];
  /** The active tab is one of the cached tools: its body lives in the cache. */
  const activeCachedTool = cacheableToolTabs.some((tab) => tab.id === activeTab.id);
  const worktreeActive =
    activeTab.id === WORKTREE_TAB.id ||
    (activeTab.kind === "app" && activeTab.target === WORKTREE_TAB.target);
  const worktreeRunningCount = worktrees.filter(
    (item) => item.workspaceMode === "worktree" && item.mergeStatus === "running",
  ).length;
  const worktreeConflictCount = worktrees.filter(
    (item) => item.mergeStatus === "conflict" || item.conflicts.length > 0,
  ).length;
  const worktreeBadgeCount = worktreeRunningCount + worktreeConflictCount;
  /**
   * Images never reach Monaco: a `.png` or a ShareX `.bmp` screenshot would
   * only render binary gibberish. Workspace files and out-of-workspace
   * attachments both land on the same native viewer.
   */
  const activeImagePath =
    activeTab.kind === "file" && isPreviewImagePath(activeTab.target ?? "")
      ? (activeTab.target ?? "")
      : "";

  /** Modified-file review data for one tab, or null when it is not changed. */
  const reviewFor = (tab: PreviewTab) => {
    if (tab.kind !== "file" || !tab.target) {
      return null;
    }
    const target = tab.target.replace(/\\/g, "/").toLowerCase();
    const entry = searchHunks?.find(
      (file) => file.path.replace(/\\/g, "/").toLowerCase() === target,
    );
    if (!entry || !entry.lines || entry.lines.length === 0) {
      return null;
    }
    return reviewTexts(entry.lines);
  };
  const activeReview = reviewFor(activeTab);
  const activeReviewPath = activeTab.target ?? "";
  const activeReviewText = activeReview
    ? (reviewEdits[activeReviewPath] ?? activeReview.modified)
    : "";

  const openFile = (path: string, title?: string) => {
    const id = previewFileTabId(path);
    setTabs((current) => {
      if (current.some((tab) => tab.id === id)) {
        return visiblePreviewTabs(current);
      }
      return visiblePreviewTabs([
        ...current,
        { id, title: title ?? tabTitleFromPath(path), kind: "file", target: path },
      ]);
    });
    setActiveId(id);
    // An out-of-workspace attachment never touches the workspace tree: its tab
    // is standalone, so the tree is neither reloaded nor re-rooted.
    if (!projectRoot || isPathInsideRoot(path, projectRoot)) {
      onOpenFile?.(path);
    }
  };

  const openSideChat = (request?: { text?: string; nonce?: number; sessionId?: string }) => {
    const text = request?.text?.trim();
    if (text) {
      setSideChatPending(text);
    }
    const store = sideChat?.controller;
    if (request?.sessionId) {
      store?.selectSession(request.sessionId);
    }
    const sessionId = request?.sessionId || store?.getSnapshot().activeSessionId || "";
    if (!sessionId) {
      return;
    }
    const session = store?.getSnapshot().sessions.find((item) => item.id === sessionId) ?? {
      id: sessionId,
      title: SIDE_CHAT_TAB.title,
    };
    setTabs((current) =>
      visiblePreviewTabs(withSideChatSessionTab(current, session)),
    );
    setActiveId(sideChatTabId(sessionId));
  };

  /**
   * Computer Use always lives in its own dedicated tab: the same tab is reused
   * when it is already open, never duplicated.
   */
  const openComputerUse = () => {
    setTabs((current) => visiblePreviewTabs(withComputerUseTab(current)));
    setActiveId(COMPUTER_USE_TAB.id);
  };

  /**
   * The composer's right hover capsule asks for the 上下文 tab. The same tab is
   * reused, so repeated requests simply focus it again.
   */
  const openContextTab = () => {
    setTabs((current) => visiblePreviewTabs(withContextTab(current)));
    setActiveId(CONTEXT_TAB.id);
  };

  /**
   * The 并行 tab shows the current session's subagent worktrees. Opening it
   * also refreshes the daemon snapshot so the counters are never stale.
   */
  const openWorktreeTab = () => {
    setTabs((current) => visiblePreviewTabs(withWorktreeTab(current)));
    setActiveId(WORKTREE_TAB.id);
    onRefreshWorktrees?.();
  };

  /**
   * 修复 2.1-B：`Review` 卡片按钮要求聚焦 Review 标签页，同一个标签页复用。
   */
  const openReviewTab = () => {
    setTabs((current) => visiblePreviewTabs(withReviewTab(current)));
    setActiveId(REVIEW_TAB.id);
  };


  const ensureTerminalTab = (): PreviewTerminalTab => {
    if (terminalTabs.length > 0) {
      return terminalTabs.find((terminal) => terminal.id === activeTerminalId) ?? terminalTabs[0];
    }
    const created = nextTerminalTab(terminalTabs);
    setTerminalTabs([created]);
    setActiveTerminalId(created.id);
    return created;
  };

  const openTerminal = () => {
    const tab = ensureTerminalTab();
    setActiveTerminalId(tab.id);
    setTerminalOpen(true);
    onOpenTerminal?.();
  };

  const openUrlTab = (url: string) => {
    const id = `url:${url}`;
    setTabs((current) =>
      visiblePreviewTabs(
        current.some((tab) => tab.id === id)
          ? current
          : [...current, { id, title: `预览 ${urlTabTitle(url)}`, kind: "url", target: url }],
      ),
    );
    setActiveId(id);
  };

  /** 地址栏跳转：把 URL 标签页原地改成新地址，不留一串重复标签。 */
  const navigateUrlTab = (tabId: string, url: string) => {
    setTabs((current) =>
      current.map((tab) =>
        tab.id === tabId && tab.kind === "url" ? { ...tab, target: url } : tab,
      ),
    );
  };

  const toggleTerminal = () => {
    if (terminalOpen) {
      setTerminalOpen(false);
      return;
    }
    openTerminal();
  };

  const addTerminal = () => {
    const created = nextTerminalTab(terminalTabs);
    setTerminalTabs((current) => [...current, created]);
    setActiveTerminalId(created.id);
    setTerminalOpen(true);
  };

  const closeTerminal = (id: string) => {
    const index = terminalTabs.findIndex((terminal) => terminal.id === id);
    const next = terminalTabs.filter((terminal) => terminal.id !== id);
    if (next.length === 0) {
      setTerminalOpen(false);
      setActiveTerminalId("");
    } else if (activeTerminalId === id) {
      const fallback = next[Math.max(0, index - 1)] ?? next[0];
      setActiveTerminalId(fallback.id);
    }
    setTerminalTabs(next);
    onCloseTerminal?.(id);
  };

  const closeTab = (id: string) => {
    const tab = tabs.find((entry) => entry.id === id);
    if (!tab || tab.kind === "workspace") {
      return;
    }
    const index = tabs.findIndex((entry) => entry.id === id);
    const next = visiblePreviewTabs(tabs.filter((entry) => entry.id !== id));
    setTabs(next);
    if (activeId === id) {
      setActiveId(next[Math.min(Math.max(0, index - 1), next.length - 1)]?.id ?? WORKSPACE_TAB.id);
    }
  };

  /** Keep `keep` and drop every other real tab; 工作区 returns when empty. */
  const closeOthers = (id: string) => {
    setTabs((current) => {
      const kept = current.filter((entry) => entry.id === id);
      const next = visiblePreviewTabs(kept);
      if (!next.some((entry) => entry.id === activeId)) {
        setActiveId(next[0]?.id ?? WORKSPACE_TAB.id);
      }
      return next;
    });
  };

  const closeToRight = (id: string) => {
    setTabs((current) => {
      const index = current.findIndex((entry) => entry.id === id);
      const next = visiblePreviewTabs(index < 0 ? current : current.slice(0, index + 1));
      if (!next.some((entry) => entry.id === activeId)) {
        setActiveId(next[0]?.id ?? WORKSPACE_TAB.id);
      }
      return next;
    });
  };

  const closeAll = () => {
    const next = visiblePreviewTabs([]);
    setTabs(next);
    setActiveId(next[0]?.id ?? WORKSPACE_TAB.id);
  };

  const tabPath = (id: string): string => {
    const tab = tabs.find((entry) => entry.id === id);
    return tab?.target || tab?.title || "";
  };

  const copyTabPath = (id: string) => {
    void copyTextToClipboard(tabPath(id));
  };

  const revealTab = (id: string) => {
    const target = tabPath(id);
    if (!target) {
      return;
    }
    void postDaemon("/api/core/fs/reveal", { path: target }).catch(() => {});
  };

  /** `打开文件目录`: reveal the containing folder of this tab's file. */
  const openTabDirectory = (id: string) => {
    const target = tabPath(id);
    if (!target) {
      return;
    }
    void postDaemon("/api/core/fs/reveal", { path: revealDirectoryOf(target) }).catch(() => {});
  };

  const reorder = (from: number, to: number) => {
    setTabs((current) => visiblePreviewTabs(reorderPreviewTabs(current, from, to)));
  };

  return {
    tabs,
    setTabs,
    activeId,
    setActiveId,
    openMenu,
    setOpenMenu,
    menuGroupRef,
    sidebarVisible,
    setSidebarVisible,
    searchOpen,
    setSearchOpen,
    terminalOpen,
    setTerminalOpen,
    terminalTabs,
    setTerminalTabs,
    activeTerminalId,
    setActiveTerminalId,
    sideChatPending,
    setSideChatPending,
    treeReloadToken,
    setTreeReloadToken,
    newFilePrompt,
    setNewFilePrompt,
    newFileName,
    setNewFileName,
    workspaceFilesRef,
    reviewEdits,
    setReviewEdits,
    workspaceRoot,
    searchItems,
    modifiedCount,
    deletedCount,
    cacheableToolTabs,
    computerUseBusy,
    setComputerUseBusy,
    terminalVisible,
    activeTab,
    activeCachedTool,
    worktreeActive,
    worktreeRunningCount,
    worktreeConflictCount,
    worktreeBadgeCount,
    activeImagePath,
    activeReview,
    activeReviewPath,
    activeReviewText,
    sideChatOpen,
    sideChatTabSessionId,
    computerUseActive,
    runningTabIds,
    openFile,
    openSideChat,
    openComputerUse,
    openContextTab,
    openWorktreeTab,
    openReviewTab,
    openTerminal,
    openUrlTab,
    navigateUrlTab,
    toggleTerminal,
    addTerminal,
    closeTerminal,
    closeTab,
    closeOthers,
    closeToRight,
    closeAll,
    copyTabPath,
    revealTab,
    openTabDirectory,
    reorder,
  };
}
