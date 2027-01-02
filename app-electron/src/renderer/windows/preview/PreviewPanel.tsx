/**
 * Preview shell (EM-12 / BF-P2): header actions with a centered universal
 * search, a flush resizable file tree, browser-style tabs, a real Computer Use
 * session panel and an embedded multi-terminal bottom drawer.
 *
 * Slice B5 split the state into `usePreviewWorkspace` / `usePreviewNavigation`,
 * the bodies into `PreviewMenus` / `PreviewOverlays` / `PreviewTabBody` and the
 * pure helpers into `previewModel` / `previewTypes` / `previewBridge`. This file
 * is the shell that wires them together and re-exports the public surface, so
 * every existing `import … from "./PreviewPanel"` keeps resolving.
 */

import { useEffect, useRef, useState, type DragEvent } from "react";

import { UniversalSearch, type UniversalSearchItem } from "../../components/UniversalSearch";
import { TabBar, tabTitleFromPath } from "./TabBar";
import { FloatingWorkspaceDrawer } from "./FloatingWorkspaceDrawer";
import { PreviewMenuGroupView } from "./PreviewMenus";
import { PreviewModals, PreviewNewFileBar } from "./PreviewOverlays";
import { PreviewTabBody } from "./PreviewTabBody";
import { copyTextToClipboard, postDaemon } from "./previewBridge";
import { parentDirectory, visiblePreviewTabs, workstationRailTabOf } from "./previewModel";
import { handlePreviewSearchSelect } from "./previewSearchActions";
import {
  DEFAULT_PREVIEW_STORAGE_KEY,
  KNOWLEDGE_TAB,
  MEMORY_TAB,
  previewTabKind,
  withKnowledgeTab,
  withMemoryTab,
  type PreviewMenuGroup,
  type PreviewPanelProps,
} from "./previewTypes";
import { usePreviewNavigation } from "./usePreviewNavigation";
import { usePreviewWorkspace } from "./usePreviewWorkspace";

export * from "./previewTypes";
export * from "./previewModel";
export * from "./previewBridge";
export * from "./previewIcons";
export * from "./previewSearchActions";

export function PreviewPanel({
  projects = [],
  projectRoot = "",
  focusPath = "",
  activeWorkspace = "",
  navigationTarget = null,
  externalPath = "",
  externalRequestId,
  loadDirectory,
  initialTabs,
  initialActiveTabId,
  storageKey = DEFAULT_PREVIEW_STORAGE_KEY,
  visible = true,
  defaultSidebarVisible = false,
  onOpenFile,
  onOpenPicker,
  onSwitchWorkspace,
  onOpenTerminal,
  onOpenSession,
  searchHunks,
  onOpenDiff,
  onOpenSearch,
  onRunSearchCommand,
  searchShortcut = true,
  renderTab,
  renderTerminal,
  onCloseTerminal,
  sideChat,
  sideChatRequest,
  computerUse,
  context,
  contextTabRequest,
  workstationTabRequest,
  onActiveTabChange,
  knowledgeTabRequest,
  memoryTabRequest,
  onCorrectMemory,
  reviewGroups,
  reviewFiles,
  reviewReadFile,
  onOpenReviewFile,
  reviewTabRequest,
  reviewFocusRequest = null,
  externalMountRequest = null,
  autoOpen = null,
  worktrees = [],
  worktreeMetrics = null,
  worktreeLoading = false,
  worktreeError = "",
  onRefreshWorktrees,
  onResolveWorktreeConflicts,
  onOpenWorktreeDiff,
  onCompactContext,
  onTrimToolOutputs,
  onExportContext,
  className,
}: PreviewPanelProps) {
  /**
   * Tab strip, terminal drawer, search index, the 侧对话 / 计算机使用 / 上下文 /
   * 并行 / Review openers and the closing/ordering operations all live in the
   * workspace hook — the shell only renders what it hands back.
   */
  const {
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
    setTerminalOpen,
    terminalTabs,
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
    setReviewEdits,
    workspaceRoot,
    searchItems,
    modifiedCount,
    deletedCount,
    cacheableToolTabs,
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
  } = usePreviewWorkspace({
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
  });

  /**
   * Wave 5.3 navigation: typed card targets, the out-of-workspace prompt, the
   * `额外` category and the work 区文件检索 index used by the path bar.
   */
  const {
    externalItems,
    setExternalItems,
    externalPrompt,
    commandInspector,
    setCommandInspector,
    treeFocus,
    treeViewRequest,
    searchWorkspaceFiles,
    resolveBareFileName,
    openExternalDirect,
    mountExternalPrompt,
  } = usePreviewNavigation({
    loadDirectory,
    workspaceFilesRef,
    workspaceRoot,
    treeReloadToken,
    projects,
    searchHunks,
    navigationTarget,
    externalMountRequest,
    onOpenDiff,
    openFile,
    openUrlTab,
    setSidebarVisible,
  });

  /** 新建文件确认：写空文件、刷新树、顺手打开它。 */
  const createWorkspaceFile = (base: string, rawName: string) => {
    const clean = rawName.trim();
    if (!clean) {
      return;
    }
    const target = base ? `${base}/${clean}` : clean;
    void postDaemon("/api/core/fs/write", { path: target, content: "" })
      .catch(() => {})
      .then(() => {
        setTreeReloadToken((token) => token + 1);
        openFile(target);
      });
  };

  // Bug 10: an AI file write focuses that file in the workspace tab. The
  // effect keys off the path so re-renders with the same target are ignored.
  useEffect(() => {
    if (!focusPath.trim()) {
      return;
    }
    openFile(focusPath.trim());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusPath]);

  /**
   * `onOpenAttachmentFile` from the chat stream lands here: the absolute path
   * opens as its own tab even when it sits outside the current workspace, and
   * the workspace folder tree is left untouched.
   */
  useEffect(() => {
    const target = externalPath.trim();
    if (!target) {
      return;
    }
    openFile(target);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [externalPath, externalRequestId]);

  /**
   * Opens the 侧对话 tab with the caller's excerpt prefilled. The request is
   * a copy of the selection (not a counter) so two identical picks still fire.
   */
  const openSideChatRef = useRef(openSideChat);
  openSideChatRef.current = openSideChat;

  useEffect(() => {
    if (!sideChatRequest) {
      return;
    }
    openSideChatRef.current(sideChatRequest);
  }, [sideChatRequest]);

  const contextRequestRef = useRef(0);
  useEffect(() => {
    const nonce = contextTabRequest?.nonce ?? 0;
    if (nonce <= contextRequestRef.current) {
      return;
    }
    contextRequestRef.current = nonce;
    openContextTab();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [contextTabRequest?.nonce]);

  /** Wave 2 Track 2B: open / focus the 知识空间 special tab (single instance). */
  const openKnowledgeTab = () => {
    setTabs((current) => visiblePreviewTabs(withKnowledgeTab(current)));
    setActiveId(KNOWLEDGE_TAB.id);
  };

  /** Wave 2 Track 2B: open / focus the 长期记忆 special tab (single instance). */
  const openMemoryTab = () => {
    setTabs((current) => visiblePreviewTabs(withMemoryTab(current)));
    setActiveId(MEMORY_TAB.id);
  };

  const knowledgeRequestRef = useRef(0);
  useEffect(() => {
    const nonce = knowledgeTabRequest?.nonce ?? 0;
    if (nonce <= knowledgeRequestRef.current) {
      return;
    }
    knowledgeRequestRef.current = nonce;
    openKnowledgeTab();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [knowledgeTabRequest?.nonce]);

  const memoryRequestRef = useRef(0);
  useEffect(() => {
    const nonce = memoryTabRequest?.nonce ?? 0;
    if (nonce <= memoryRequestRef.current) {
      return;
    }
    memoryRequestRef.current = nonce;
    openMemoryTab();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [memoryTabRequest?.nonce]);

  /** 磁吸栏：文件预览聚焦文件类标签；上下文按钮按当前状态开关上下文标签页。 */
  const workstationRequestRef = useRef(0);
  useEffect(() => {
    const nonce = workstationTabRequest?.nonce ?? 0;
    if (!workstationTabRequest || nonce <= workstationRequestRef.current) {
      return;
    }
    workstationRequestRef.current = nonce;
    switch (workstationTabRequest.tab) {
      case "context":
        if (workstationRailTabOf(activeTab) === "context") {
          closeTab(activeTab.id);
        } else {
          openContextTab();
        }
        break;
      case "knowledge":
        openKnowledgeTab();
        break;
      case "memory":
        openMemoryTab();
        break;
      case "files": {
        const visible = visiblePreviewTabs(tabs);
        const fileTab = [...visible].reverse().find((tab) => workstationRailTabOf(tab) === "files");
        if (fileTab) {
          setActiveId(fileTab.id);
        }
        break;
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [workstationTabRequest?.nonce]);

  /** 把工作站内真正激活的标签页回报给宿主，磁吸栏高亮以此为准。 */
  const activeRailTab = workstationRailTabOf(activeTab);
  const onActiveTabChangeRef = useRef(onActiveTabChange);
  onActiveTabChangeRef.current = onActiveTabChange;
  useEffect(() => {
    onActiveTabChangeRef.current?.(activeRailTab);
  }, [activeRailTab]);

  const reviewRequestRef = useRef(0);
  useEffect(() => {
    const nonce = reviewTabRequest?.nonce ?? 0;
    if (nonce <= reviewRequestRef.current) {
      return;
    }
    reviewRequestRef.current = nonce;
    openReviewTab();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reviewTabRequest?.nonce]);

  /**
   * Clicking anywhere outside the group row folds the dropdown back up. The
   * trigger itself is inside the row, so its own click never double-fires this.
   */
  useEffect(() => {
    if (!openMenu) {
      return;
    }
    const onPointerDown = (event: Event) => {
      const row = menuGroupRef.current;
      if (row && event.target instanceof Node && row.contains(event.target)) {
        return;
      }
      setOpenMenu(null);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onEscape);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onEscape);
    };
    function onEscape(event: KeyboardEvent) {
      if (event.key === "Escape") {
        setOpenMenu(null);
      }
    }
  }, [openMenu]);

  /**
   * F4: a detached preview window handing its tab back via「收回主窗口」.
   * Re-opens the tab inside this Preview Workspace (file path or url tab).
   */
  useEffect(() => {
    return window.lunac?.onReattachPreviewTab?.((payload) => {
      if (payload.kind === "url" || payload.url) {
        if (payload.url) {
          openUrlTab(payload.url);
        }
        return;
      }
      if (payload.path) {
        openFile(payload.path, payload.title);
      }
    });
    // Only re-bind when the workspace/openers actually change identity.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectRoot, workspaceRoot, onOpenFile]);

  /**
   * 调用工具时自动拉出预览工作区: the host asks for one surface per tool call.
   * `computer-use` focuses 计算机会话, `terminal` opens the terminal drawer and
   * `files` shows the file tree with the file the tool just wrote.
   */
  const [dragOver, setDragOver] = useState(false);
  const autoOpenRef = useRef(0);
  useEffect(() => {
    // 折叠态不提前吞掉 nonce，等工作站真正展开后再消费，防止首次自动展开漏打开文件。
    if (!visible) {
      return;
    }
    const nonce = autoOpen?.nonce ?? 0;
    if (!autoOpen || nonce <= autoOpenRef.current) {
      return;
    }
    autoOpenRef.current = nonce;
    if (autoOpen.surface === "computer-use") {
      openComputerUse();
      return;
    }
    if (autoOpen.surface === "terminal") {
      openTerminal();
      return;
    }
    setSidebarVisible(true);
    if (autoOpen.path) {
      const raw = autoOpen.path.trim();
      const base = (workspaceRoot || projectRoot || "").replace(/[\\/]+$/, "");
      const isAbs = /^[a-zA-Z]:[\\/]/.test(raw) || raw.startsWith("/") || raw.startsWith("\\\\");
      const resolved = !isAbs && base ? `${base}/${raw.replace(/^[.\\/]+/, "")}` : raw;
      openFile(resolved);
      setTreeReloadToken((token) => token + 1);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoOpen?.nonce, visible]);

  if (!visible) {
    return null;
  }

  const handlePanelDragOver = (event: DragEvent<HTMLElement>) => {
    if (event.dataTransfer?.types?.includes("Files")) {
      event.preventDefault();
      event.stopPropagation();
      event.dataTransfer.dropEffect = "copy";
      if (!dragOver) setDragOver(true);
    }
  };

  const handlePanelDragLeave = (event: DragEvent<HTMLElement>) => {
    if (event.currentTarget.contains(event.relatedTarget as Node | null)) {
      return;
    }
    setDragOver(false);
  };

  const handlePanelDrop = (event: DragEvent<HTMLElement>) => {
    if (!event.dataTransfer?.files || event.dataTransfer.files.length === 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    setDragOver(false);
    const files = Array.from(event.dataTransfer.files);
    for (const file of files) {
      const bridged = (window.lunac as { getPathForFile?: (f: File) => string } | undefined)?.getPathForFile?.(file);
      const legacy = (file as File & { path?: string }).path;
      const target = (bridged || legacy || "").trim();
      if (target) {
        openFile(target, file.name);
      }
    }
  };

  const deletePath = (path: string) => {
    void postDaemon("/api/core/fs/delete", { path, paths: [path] })
      .catch(() => {})
      .then(() => setTreeReloadToken((token) => token + 1));
  };

  const revealPath = (path: string) => {
    if (!path) {
      return;
    }
    void postDaemon("/api/core/fs/reveal", { path }).catch(() => {});
  };

  const copyPath = (path: string) => {
    if (!path) {
      return;
    }
    void copyTextToClipboard(path);
  };

  const copyFile = (path: string) => {
    if (!path) {
      return;
    }
    void postDaemon("/api/core/fs/copy", {
      from: path,
      to: `${parentDirectory(path)}/${tabTitleFromPath(path)}`,
      paths: [path],
    })
      .catch(() => {})
      .then(() => setTreeReloadToken((token) => token + 1));
  };

  const handleSearchSelect = (item: UniversalSearchItem) => {
    handlePreviewSearchSelect(item, {
      activeTab,
      openFile,
      openSideChat,
      openTerminal,
      openUrlTab,
      setTabs,
      setActiveId,
      onOpenSession,
      onOpenDiff,
      onOpenPicker,
      onRunSearchCommand,
    });
  };

  return (
    <section
      className={className ? `lunac-preview-panel ${className}` : "lunac-preview-panel"}
      data-sidebar={sidebarVisible ? "true" : "false"}
      data-drag-over={dragOver ? "true" : "false"}
      onDragOver={handlePanelDragOver}
      onDragLeave={handlePanelDragLeave}
      onDrop={handlePanelDrop}
    >
      {dragOver ? (
        <div className="lunac-preview-drop-overlay" data-testid="preview-drop-overlay">
          <div className="lunac-preview-drop-overlay__card">松手在工作站中打开预览</div>
        </div>
      ) : null}
      <header className="lunac-preview-panel__top">
        <div className="lunac-preview-panel__actions" ref={menuGroupRef}>
          {(["files", "panels"] as PreviewMenuGroup[]).map((group) => (
            <PreviewMenuGroupView
              key={group}
              group={group}
              openMenu={openMenu}
              setOpenMenu={setOpenMenu}
              activeTab={activeTab}
              projectRoot={projectRoot}
              sideChat={sideChat}
              sideChatOpen={sideChatOpen}
              sidebarVisible={sidebarVisible}
              terminalVisible={terminalVisible}
              computerUseActive={computerUseActive}
              worktreeActive={worktreeActive}
              worktreeBadgeCount={worktreeBadgeCount}
              worktreeRunningCount={worktreeRunningCount}
              worktreeConflictCount={worktreeConflictCount}
              setSidebarVisible={setSidebarVisible}
              toggleTerminal={toggleTerminal}
              openComputerUse={openComputerUse}
              openWorktreeTab={openWorktreeTab}
              openSideChat={openSideChat}
              openContextTab={openContextTab}
              closeTab={closeTab}
              openFile={openFile}
              revealPath={revealPath}
              setTreeReloadToken={setTreeReloadToken}
              setNewFilePrompt={setNewFilePrompt}
              setNewFileName={setNewFileName}
            />
          ))}
        </div>
        <div className="lunac-preview-panel__top-tail" aria-hidden="true" />
      </header>

      <div className="lunac-preview-panel__body">
        <PreviewNewFileBar
          newFilePrompt={newFilePrompt}
          newFileName={newFileName}
          setNewFilePrompt={setNewFilePrompt}
          setNewFileName={setNewFileName}
          createWorkspaceFile={createWorkspaceFile}
        />
        <div className="lunac-preview-panel__main">
          <div className="lunac-preview-panel__tabstrip">
            <TabBar
              tabs={visiblePreviewTabs(tabs)}
              activeTabId={activeId}
              onSelect={(id) => {
                // 侧对话标签点开时同时把 controller 指向那条会话，标题/消息/模型跟着它。
                const picked = tabs.find((tab) => tab.id === id);
                if (picked?.kind === "side-chat" && picked.target) {
                  sideChat?.controller.selectSession(picked.target);
                }
                setActiveId(id);
              }}
              onClose={closeTab}
              onReorder={reorder}
              onCloseOthers={closeOthers}
              onCloseToRight={closeToRight}
              onCloseAll={closeAll}
              onCopyPath={copyTabPath}
              onRevealInExplorer={revealTab}
              onOpenDirectory={openTabDirectory}
              runningTabIds={runningTabIds}
            />
          </div>

          <div className="lunac-preview-panel__editor">
            {previewTabKind(activeTab) !== "context" &&
            previewTabKind(activeTab) !== "review" &&
            previewTabKind(activeTab) !== "knowledge" &&
            previewTabKind(activeTab) !== "memory" ? (
              <FloatingWorkspaceDrawer
                projects={projects}
                projectRoot={projectRoot}
                workspaceRoot={workspaceRoot}
                loadDirectory={loadDirectory}
                onOpenFile={(path) => openFile(path)}
                onSelectSession={(sessionId) => onOpenSession?.(sessionId)}
                onChangeWorkspace={onSwitchWorkspace ?? onOpenPicker}
                onAddFile={onOpenPicker}
                onCreateFile={(parent) => {
                  const base = parent || projectRoot || "";
                  setNewFileName("untitled.txt");
                  setNewFilePrompt({ parent: base });
                }}
                onRevealInExplorer={revealPath}
                onCopyPath={copyPath}
                onCopy={copyFile}
                onDelete={deletePath}
                externalItems={externalItems}
                onClearExternal={() => setExternalItems([])}
                onRemoveExternalItem={(path) => {
                  setExternalItems((current) => current.filter((item) => item !== path));
                }}
                focusPath={treeFocus.path}
                focusNonce={treeFocus.nonce}
                viewRequest={treeViewRequest}
                onSearchWorkspaceFiles={searchWorkspaceFiles}
                modifiedCount={modifiedCount}
                deletedCount={deletedCount}
                open={sidebarVisible}
                onOpenChange={setSidebarVisible}
              />
            ) : null}

            <PreviewTabBody
              activeTab={activeTab}
              activeCachedTool={activeCachedTool}
              activeImagePath={activeImagePath}
              activeReview={activeReview}
              activeReviewPath={activeReviewPath}
              activeReviewText={activeReviewText}
              cacheableToolTabs={cacheableToolTabs}
              terminalVisible={terminalVisible}
              workspaceRoot={workspaceRoot}
              worktreeActive={worktreeActive}
              sideChatOpen={sideChatOpen}
              sideChatTabSessionId={sideChatTabSessionId}
              sideChatPending={sideChatPending}
              terminalTabs={terminalTabs}
              activeTerminalId={activeTerminalId}
              sideChat={sideChat}
              computerUse={computerUse}
              context={context}
              onCompactContext={onCompactContext}
              onTrimToolOutputs={onTrimToolOutputs}
              onExportContext={onExportContext}
              onCorrectMemory={onCorrectMemory}
              reviewGroups={reviewGroups}
              reviewFiles={reviewFiles}
              reviewReadFile={reviewReadFile}
              onOpenReviewFile={onOpenReviewFile}
              reviewTabRequest={reviewTabRequest}
              reviewFocusRequest={reviewFocusRequest}
              worktrees={worktrees}
              worktreeMetrics={worktreeMetrics}
              worktreeLoading={worktreeLoading}
              worktreeError={worktreeError}
              onRefreshWorktrees={onRefreshWorktrees}
              onResolveWorktreeConflicts={onResolveWorktreeConflicts}
              onOpenWorktreeDiff={onOpenWorktreeDiff}
              onOpenPicker={onOpenPicker}
              renderTab={renderTab}
              renderTerminal={renderTerminal}
              setSideChatPending={setSideChatPending}
              setComputerUseBusy={setComputerUseBusy}
              setReviewEdits={setReviewEdits}
              setTabs={setTabs}
              setActiveId={setActiveId}
              setActiveTerminalId={setActiveTerminalId}
              setTerminalOpen={setTerminalOpen}
              openFile={openFile}
              openTerminal={openTerminal}
              navigateUrlTab={navigateUrlTab}
              addTerminal={addTerminal}
              closeTerminal={closeTerminal}
              searchWorkspaceFiles={searchWorkspaceFiles}
              resolveBareFileName={resolveBareFileName}
            />
          </div>
        </div>
      </div>

      {/*
        Wave 5.3: clicking a path outside the active workspace never uses a
        native `confirm()`. This in-app dialog offers a direct open or mounting
        the path into the 额外 category.
      */}
      <PreviewModals
        externalPrompt={externalPrompt}
        openExternalDirect={openExternalDirect}
        mountExternalPrompt={mountExternalPrompt}
        commandInspector={commandInspector}
        setCommandInspector={setCommandInspector}
      />

      {!onOpenSearch ? (
        <UniversalSearch
          open={searchOpen}
          items={searchItems}
          scope="container"
          onClose={() => setSearchOpen(false)}
          onSelect={handleSearchSelect}
        />
      ) : null}
    </section>
  );
}
