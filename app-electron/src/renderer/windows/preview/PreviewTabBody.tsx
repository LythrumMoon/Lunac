/**
 * The preview tab body: side chat, 上下文, Review, 并行, the workspace empty
 * state, file/image/diff viewers, the kept-alive tool tabs and the embedded
 * terminal drawer.
 */

import type { Dispatch, ReactNode, SetStateAction } from "react";

import { ComputerUsePanel, type ComputerUseDataSource } from "./ComputerUsePanel";
import { ContextTab, type ContextTabData } from "./ContextTab";
import { ImagePreview } from "./ImagePreview";
import { KnowledgeTab } from "./KnowledgeTab";
import { MemoryTab } from "./MemoryTab";
import { MultimodalFilePreview, detectMultimodalKind } from "./MultimodalFilePreview";
import { MonacoDiffView } from "./MonacoDiffView";
import { ReviewTab } from "./ReviewTab";
import { SideChatDrawer } from "../chat/SideChatDrawer";
import { TextFilePreview } from "./TextFilePreview";
import { UrlPreview } from "./UrlPreview";
import { WorkspacePathBar, type WorkspaceFileEntry } from "./WorkspacePathBar";
import { WorktreePanel } from "./WorktreePanel";
import { tabTitleFromPath, type PreviewTab } from "./TabBar";
import { postDaemon } from "./previewBridge";
import {
  previewFileTabId,
  rejectHunk,
  resolveWorkspaceRelativePath,
} from "./previewModel";
import type {
  PreviewPanelProps,
  PreviewSideChatBinding,
  PreviewTerminalTab,
} from "./previewTypes";
import { previewTabKind } from "./previewTypes";

/** A preview-panel prop with its `undefined` default already applied. */
type Prop<K extends keyof PreviewPanelProps> = Exclude<PreviewPanelProps[K], undefined>;

export interface PreviewTabBodyProps {
  activeTab: PreviewTab;
  activeCachedTool: boolean;
  activeImagePath: string;
  activeReview: { original: string; modified: string } | null;
  activeReviewPath: string;
  activeReviewText: string;
  cacheableToolTabs: PreviewTab[];
  terminalVisible: boolean;
  workspaceRoot: string;
  worktreeActive: boolean;
  sideChatOpen: boolean;
  sideChatTabSessionId: string;
  sideChatPending: string | null;
  terminalTabs: PreviewTerminalTab[];
  activeTerminalId: string;
  sideChat?: PreviewSideChatBinding;
  computerUse?: ComputerUseDataSource;
  context?: ContextTabData;
  onCompactContext?: Prop<"onCompactContext">;
  onTrimToolOutputs?: Prop<"onTrimToolOutputs">;
  onExportContext?: Prop<"onExportContext">;
  onCorrectMemory?: Prop<"onCorrectMemory">;
  reviewGroups?: Prop<"reviewGroups">;
  reviewFiles?: Prop<"reviewFiles">;
  reviewReadFile?: Prop<"reviewReadFile">;
  onOpenReviewFile?: Prop<"onOpenReviewFile">;
  reviewTabRequest?: Prop<"reviewTabRequest">;
  reviewFocusRequest?: Prop<"reviewFocusRequest">;
  worktrees: Prop<"worktrees">;
  worktreeMetrics: Prop<"worktreeMetrics">;
  worktreeLoading: Prop<"worktreeLoading">;
  worktreeError: Prop<"worktreeError">;
  onRefreshWorktrees?: Prop<"onRefreshWorktrees">;
  onResolveWorktreeConflicts?: Prop<"onResolveWorktreeConflicts">;
  onOpenWorktreeDiff?: Prop<"onOpenWorktreeDiff">;
  onOpenPicker?: Prop<"onOpenPicker">;
  renderTab?: Prop<"renderTab">;
  renderTerminal?: Prop<"renderTerminal">;
  setSideChatPending: Dispatch<SetStateAction<string | null>>;
  setComputerUseBusy: Dispatch<SetStateAction<boolean>>;
  setReviewEdits: Dispatch<SetStateAction<Record<string, string>>>;
  setTabs: Dispatch<SetStateAction<PreviewTab[]>>;
  setActiveId: Dispatch<SetStateAction<string>>;
  setActiveTerminalId: Dispatch<SetStateAction<string>>;
  setTerminalOpen: Dispatch<SetStateAction<boolean>>;
  openFile: (path: string, title?: string) => void;
  openTerminal: () => void;
  navigateUrlTab: (tabId: string, url: string) => void;
  addTerminal: () => void;
  closeTerminal: (id: string) => void;
  searchWorkspaceFiles: (query: string) => Promise<WorkspaceFileEntry[]>;
  resolveBareFileName: (bare: string) => Promise<string | null>;
}

export function PreviewTabBody({
  activeTab,
  activeCachedTool,
  activeImagePath,
  activeReview,
  activeReviewPath,
  activeReviewText,
  cacheableToolTabs,
  terminalVisible,
  workspaceRoot,
  worktreeActive,
  sideChatOpen,
  sideChatTabSessionId,
  sideChatPending,
  terminalTabs,
  activeTerminalId,
  sideChat,
  computerUse,
  context,
  onCompactContext,
  onTrimToolOutputs,
  onExportContext,
  onCorrectMemory,
  reviewGroups,
  reviewFiles,
  reviewReadFile,
  onOpenReviewFile,
  reviewTabRequest,
  reviewFocusRequest,
  worktrees,
  worktreeMetrics,
  worktreeLoading,
  worktreeError,
  onRefreshWorktrees,
  onResolveWorktreeConflicts,
  onOpenWorktreeDiff,
  onOpenPicker,
  renderTab,
  renderTerminal,
  setSideChatPending,
  setComputerUseBusy,
  setReviewEdits,
  setTabs,
  setActiveId,
  setActiveTerminalId,
  setTerminalOpen,
  openFile,
  openTerminal,
  navigateUrlTab,
  addTerminal,
  closeTerminal,
  searchWorkspaceFiles,
  resolveBareFileName,
}: PreviewTabBodyProps): ReactNode {
  return (
    <>
      <div
        className="lunac-preview-panel__content"
        data-side-chat={sideChatOpen && sideChat ? "true" : "false"}
        hidden={activeCachedTool}
      >
        {sideChatOpen && sideChat ? (
          <SideChatDrawer
            /* key 绑到会话上：切标签即重挂草稿/引用/弹层，不会串会话。 */
            key={sideChatTabSessionId || "side-chat"}
            controller={sideChat.controller}
            onSend={sideChat.onSend}
            onStop={sideChat.onStop}
            onSync={sideChat.onSync}
            onQuoteToMain={sideChat.onQuoteToMain}
            models={sideChat.models}
            defaultModelId={sideChat.defaultModelId}
            sourceSessionId={sideChat.sourceSessionId}
            sourceSessionTitle={sideChat.sourceSessionTitle}
            onJumpToSource={sideChat.onJumpToSource}
            pending={sideChatPending ?? sideChat.pending ?? null}
            onPendingConsumed={() => {
              setSideChatPending(null);
              sideChat.onPendingConsumed?.();
            }}
          />
        ) : activeTab.kind === "context" ? (
          <ContextTab
            data={context}
            onCompact={onCompactContext}
            onTrimToolOutputs={onTrimToolOutputs}
            onExport={onExportContext}
          />
        ) : previewTabKind(activeTab) === "knowledge" ? (
          <KnowledgeTab onOpenFile={openFile} />
        ) : previewTabKind(activeTab) === "memory" ? (
          <MemoryTab onCorrectMemory={onCorrectMemory} />
        ) : activeTab.kind === "review" ? (
          <ReviewTab
            groups={reviewGroups ?? []}
            sessionFiles={reviewFiles}
            readFile={reviewReadFile}
            onOpenFile={onOpenReviewFile}
            requestNonce={reviewTabRequest?.nonce ?? 0}
            workspaceRoot={workspaceRoot}
            sessionId={context?.sessionId}
            focusRequest={reviewFocusRequest}
          />
        ) : worktreeActive ? (
          <WorktreePanel
            items={worktrees}
            metrics={worktreeMetrics}
            loading={worktreeLoading}
            error={worktreeError}
            onOpenDiff={(path) => {
              const resolved = resolveWorkspaceRelativePath(path, workspaceRoot);
              if (onOpenWorktreeDiff) {
                onOpenWorktreeDiff(resolved);
              } else {
                openFile(resolved);
              }
            }}
            onResolveConflicts={onResolveWorktreeConflicts}
            onRefresh={onRefreshWorktrees}
          />
        ) : activeTab.kind === "workspace" ? (
          <div className="lunac-preview-panel__empty">
            {/* 空态也露出路径搜索栏：展开预览即可直接输路径/搜文件打开。 */}
            <WorkspacePathBar
              path=""
              workspaceRoot={workspaceRoot}
              onOpenPath={(next) => {
                const raw = (next ?? "").trim();
                if (!raw) {
                  return;
                }
                const absolute = /^([a-zA-Z]:[\\/]|\\\\|\/)/.test(raw);
                openFile(absolute || !workspaceRoot ? raw : `${workspaceRoot}/${raw}`);
              }}
              onSearchWorkspaceFiles={searchWorkspaceFiles}
            />
            <div className="lunac-preview-panel__empty-text">
              AI 的产出物和修改文件会自动出现在这里
            </div>
            <div className="lunac-preview-panel__empty-actions">
              <button
                type="button"
                className="lunac-preview-panel__quick"
                onClick={() => {
                  onOpenPicker?.();
                }}
              >
                打开文件
              </button>
              <button
                type="button"
                className="lunac-preview-panel__quick"
                onClick={openTerminal}
              >
                打开终端
              </button>
            </div>
          </div>
        ) : renderTab ? (
          renderTab(activeTab)
        ) : activeImagePath ? (
          <ImagePreview path={activeImagePath} />
        ) : activeReview ? (
          <MonacoDiffView
            path={activeTab.target || activeTab.title}
            original={activeReview.original}
            modified={activeReviewText}
            onAcceptHunk={() => {
              void postDaemon("/api/core/fs/write", {
                path: activeTab.target,
                content: activeReviewText,
              }).catch(() => {});
            }}
            onRejectHunk={(index) => {
              const next = rejectHunk(activeReview.original, activeReviewText, index);
              if (next !== null) {
                setReviewEdits((edits) => ({ ...edits, [activeReviewPath]: next }));
              }
            }}
          />
        ) : activeTab.kind === "file" && activeTab.target ? (
          detectMultimodalKind(activeTab.target) ? (
            <MultimodalFilePreview
              path={activeTab.target}
              renderCodeView={() => (
                <TextFilePreview
                  path={activeTab.target!}
                  resolvePath={resolveBareFileName}
                  workspace={workspaceRoot}
                  workspaceRoot={workspaceRoot}
                  onOpenPath={(next) => {
                    const raw = (next ?? "").trim();
                    if (!raw) return;
                    const absolute = /^([a-zA-Z]:[\\/]|\\\\|\/)/.test(raw);
                    openFile(absolute || !workspaceRoot ? raw : `${workspaceRoot}/${raw}`);
                  }}
                  onSearchWorkspaceFiles={searchWorkspaceFiles}
                />
              )}
            />
          ) : (
          <TextFilePreview
            path={activeTab.target}
            resolvePath={resolveBareFileName}
            workspace={workspaceRoot}
            workspaceRoot={workspaceRoot}
            onOpenPath={(next) => {
              const raw = (next ?? "").trim();
              if (!raw) {
                return;
              }
              // 绝对路径原样打开；相对路径按工作区根拼成绝对路径。
              const absolute = /^([a-zA-Z]:[\\/]|\\\\|\/)/.test(raw);
              openFile(absolute || !workspaceRoot ? raw : `${workspaceRoot}/${raw}`);
            }}
            onSearchWorkspaceFiles={searchWorkspaceFiles}
            onResolved={(resolved) => {
              // Repair the tab in place so the next open uses the real path.
              setTabs((current) =>
                current.map((tab) =>
                  tab.id === activeTab.id && tab.kind === "file"
                    ? {
                        ...tab,
                        id: previewFileTabId(resolved),
                        target: resolved,
                        title: tabTitleFromPath(resolved),
                      }
                    : tab,
                ),
              );
              setActiveId(previewFileTabId(resolved));
            }}
          />
          )
        ) : (
          <div className="lunac-preview-panel__file-placeholder">
            {activeTab.target || activeTab.title}
          </div>
        )}
      </div>

      {/* 后台保活: Computer Use / URL tabs stay mounted while the user looks
          at another tab. `display: none` keeps the session, its webview and
          any in-flight request alive; unmounting used to kill them. */}
      {cacheableToolTabs.map((toolTab) => (
        <div
          key={toolTab.id}
          className="lunac-preview-panel__content lunac-preview-panel__content--cached"
          data-cached-tool={toolTab.kind}
          data-tab-id={toolTab.id}
          hidden={toolTab.id !== activeTab.id}
          aria-hidden={toolTab.id !== activeTab.id ? "true" : undefined}
        >
          {toolTab.kind === "computer-use" ? (
            <ComputerUsePanel
              source={computerUse}
              onBusyChange={setComputerUseBusy}
            />
          ) : (
            <UrlPreview
              url={toolTab.target ?? ""}
              onNavigate={(next) => navigateUrlTab(toolTab.id, next)}
            />
          )}
        </div>
      ))}

      {terminalVisible ? (
        <section className="lunac-preview-terminal" aria-label="内嵌终端">
          <header className="lunac-preview-terminal__head">
            <span className="lunac-preview-terminal__dot" aria-hidden="true" />
            <div className="lunac-preview-terminal__tabs" role="tablist" aria-label="终端会话">
              {terminalTabs.map((terminal) => (
                <div
                  key={terminal.id}
                  className="lunac-preview-terminal__tab"
                  data-active={terminal.id === activeTerminalId ? "true" : "false"}
                >
                  <button
                    type="button"
                    role="tab"
                    aria-label={terminal.label}
                    aria-selected={terminal.id === activeTerminalId}
                    className="lunac-preview-terminal__tab-label"
                    onClick={() => setActiveTerminalId(terminal.id)}
                  >
                    {terminal.label}
                  </button>
                  <button
                    type="button"
                    className="lunac-preview-terminal__tab-close"
                    aria-label={`关闭 ${terminal.label}`}
                    onClick={() => closeTerminal(terminal.id)}
                  >
                    ×
                  </button>
                </div>
              ))}
              <button
                type="button"
                className="lunac-preview-terminal__tab-add"
                aria-label="新建终端"
                title="新建终端"
                onClick={addTerminal}
              >
                +
              </button>
            </div>
            <span className="lunac-preview-terminal__spacer" />
            <button
              type="button"
              className="lunac-preview-terminal__action"
              aria-label="关闭终端面板"
              title="关闭终端面板"
              onClick={() => setTerminalOpen(false)}
            >
              ×
            </button>
          </header>
          <div className="lunac-preview-terminal__body">
            {terminalTabs.map((terminal) => (
              <div
                key={terminal.id}
                className="lunac-preview-terminal__pane"
                data-testid={`terminal-pane-${terminal.id}`}
                hidden={terminal.id !== activeTerminalId}
              >
                {renderTerminal ? (
                  renderTerminal(terminal.id === activeTerminalId, terminal.id)
                ) : (
                  // No daemon handshake means no PTY can exist. Showing a
                  // fake prompt here is what made the pane look like a
                  // working terminal that ignored every keystroke.
                  <div className="lunac-preview-terminal__hint" role="status">
                    <span className="lunac-preview-terminal__prompt">
                      终端不可用：本地守护进程未连接
                    </span>
                    <span className="lunac-preview-terminal__cursor" aria-hidden="true" />
                  </div>
                )}
              </div>
            ))}
          </div>
        </section>
      ) : null}
    </>
  );
}
