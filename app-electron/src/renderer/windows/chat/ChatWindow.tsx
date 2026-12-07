/**
 * Full AI window assembly (EM-11 / VP-08).
 *
 * Sidebar | chat stream | preview workspace, with the advisory pill in the
 * 40px header, the flush dock + input card at the bottom, and optional side
 * chat. A right-edge pull tab toggles the preview workspace, shows live
 * modified-file / running-command status, and asks Electron to grow the
 * window outward instead of squeezing the stream. The preview split animates
 * via flex-basis for 200ms; the chat stream is never unmounted by a toggle, so
 * its exact scrollTop survives.
 */

import { useEffect, useState, type ReactNode } from "react";

import {
  UniversalSearch,
  type UniversalSearchItem,
} from "../../components/UniversalSearch";
import type { AdvisorySeverity, AdvisoryStore } from "../../stores/advisoryStore";
import {
  AdvisoryQuestionnaireOverlay,
  AdvisoryToast,
} from "./AdvisoryOverlay";
import {
  activityForSession,
  sessionActivityLabel,
  type ChatSessionMeta,
  type SessionActivity,
} from "../../stores/chatStore";
import { AdvisoryHeaderPill } from "./AdvisoryHeaderPill";
import { ApprovalDock, type ApprovalRequest } from "./ApprovalDock";
import {
  ChatInputCard,
  type ChatInputCardProps,
} from "./ChatInputCard";
import { ChatStream, type ChatTurn } from "./ChatStream";
import { DockedStatusStrip, type DockedStatusStripProps } from "./DockedStatusStrip";
import { SessionSidebar, type SessionSidebarProps } from "./SessionSidebar";
import { WindowHeader } from "../../components/WindowHeader";

export const CHAT_SPLIT_MS = 200;

export const DEFAULT_PROMPT_CHIPS = [
  "分析当前工作区",
  "排查报错并修复",
  "总结最近改动",
] as const;

export type ChatInputExtras = Omit<
  ChatInputCardProps,
  "value" | "onChange" | "onSend" | "onStop" | "running"
>;

export interface ChatWindowProps {
  sessionId: string;
  sessions?: ChatSessionMeta[];
  activeSessionId?: string | null;
  runningSessionIds?: readonly string[];
  activities?: Record<string, SessionActivity>;
  sidebarProps?: Omit<
    SessionSidebarProps,
    "sessions" | "activeSessionId" | "runningSessionIds" | "activities"
  >;

  turns: ChatTurn[];
  hasEarlier?: boolean;
  loadingEarlier?: boolean;
  onLoadEarlier?: () => void;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
  onRetryError?: () => void;

  /** Universal workspace search items; the trigger is hidden when omitted. */
  searchItems?: readonly UniversalSearchItem[];
  onSearchSelect?: (item: UniversalSearchItem) => void;
  searchOpen?: boolean;
  defaultSearchOpen?: boolean;
  onSearchOpenChange?: (open: boolean) => void;

  value: string;
  onChange: (value: string) => void;
  onSend?: (value: string) => void;
  onStop?: () => void;
  running?: boolean;
  inputProps?: ChatInputExtras;

  approvals?: ApprovalRequest[];
  onApproval?: (
    requestId: string,
    decision: "allow" | "deny",
    updatedInput?: Record<string, unknown>,
  ) => void;
  dockProps?: DockedStatusStripProps;
  convergedCard?: ReactNode;
  sideChat?: ReactNode;

  advisoryStore?: AdvisoryStore;
  onOpenAdvisoryPanel?: () => void;
  onOpenAdvisorySeverity?: (severity: AdvisorySeverity) => void;

  previewOpen?: boolean;
  defaultPreviewOpen?: boolean;
  onPreviewOpenChange?: (open: boolean) => void;
  preview?: ReactNode;
  previewTitle?: string;
  /** Overrides the pull-tab file badge; defaults to the active session's modified files. */
  modifiedFileCount?: number;
  /** Overrides the pull-tab command status; defaults to the active session activity. */
  runningCommand?: string | null;

  title?: string;
  pinned?: boolean;
  onTogglePin?: () => void;
  onMinimize?: () => void;
  onClose?: () => void;
  /** Opens the directory picker that binds the active project workspace. */
  onAddProject?: () => void;
  /** Right-edge side-chat pull tab. */
  onOpenSideChat?: () => void;
  sideChatOpen?: boolean;

  promptChips?: readonly string[];
  onSelectPrompt?: (prompt: string) => void;
  visible?: boolean;
  /** Embedded full-area AI settings view; keeps the chat mounted underneath. */
  settingsView?: ReactNode;
}

export function ChatWindow({
  sessionId,
  sessions = [],
  activeSessionId = null,
  runningSessionIds = [],
  activities = {},
  sidebarProps,
  turns,
  hasEarlier = false,
  loadingEarlier = false,
  onLoadEarlier,
  onOpenFile,
  onOpenUrl,
  onOpenDiff,
  onCopy,
  onFork,
  onRetryError,
  searchItems,
  onSearchSelect,
  searchOpen,
  defaultSearchOpen = false,
  onSearchOpenChange,
  value,
  onChange,
  onSend,
  onStop,
  running = false,
  inputProps,
  approvals = [],
  onApproval,
  dockProps,
  convergedCard,
  sideChat,
  advisoryStore,
  onOpenAdvisoryPanel,
  onOpenAdvisorySeverity,
  previewOpen,
  defaultPreviewOpen = false,
  onPreviewOpenChange,
  preview,
  previewTitle: _previewTitle = "预览",
  modifiedFileCount,
  runningCommand,
  title = "AI 助手",
  pinned = false,
  onTogglePin,
  onMinimize,
  onClose,
  onAddProject,
  onOpenSideChat,
  sideChatOpen: controlledSideChatOpen,
  promptChips = DEFAULT_PROMPT_CHIPS,
  onSelectPrompt,
  visible = true,
  settingsView,
}: ChatWindowProps) {
  const [internalOpen, setInternalOpen] = useState(defaultPreviewOpen);
  const [internalSearchOpen, setInternalSearchOpen] = useState(defaultSearchOpen);
  const [sidebarHidden, setSidebarHidden] = useState(false);
  const [advisoryPanelOpen, setAdvisoryPanelOpen] = useState(false);
  const [advisorySeverity, setAdvisorySeverity] = useState<AdvisorySeverity | undefined>();
  const [fallbackPinned, setFallbackPinned] = useState(pinned);
  const open = previewOpen ?? internalOpen;
  const searchIsOpen = searchOpen ?? internalSearchOpen;
  const sidebarVisible = !sidebarHidden && !open;
  const empty = turns.length === 0 && value.trim().length === 0;
  const sideOpen = controlledSideChatOpen ?? inputProps?.sideChatOpen ?? false;
  const openSideChat = onOpenSideChat ?? inputProps?.onOpenSideChat;
  const pinActive = onTogglePin ? pinned : fallbackPinned;

  useEffect(() => {
    setFallbackPinned(pinned);
  }, [pinned]);

  const togglePin =
    onTogglePin ??
    (() => {
      const bridge = window.lunac;
      const kind = bridge?.windowKind ?? "chat";
      const request = bridge?.togglePinWindow?.(kind);
      if (request) {
        request.then((next) => setFallbackPinned(next)).catch(() => undefined);
      } else {
        setFallbackPinned((current) => !current);
      }
    });

  const activeId = activeSessionId ?? sessionId;
  const activeSession = sessions.find((item) => item.id === activeId) ?? null;
  const activity =
    activeSession !== null
      ? activityForSession(activeSession, activities)
      : (activities[activeId] ?? (running ? "thinking" : null));
  const fileCount = Math.max(
    0,
    Math.trunc(modifiedFileCount ?? activeSession?.modifiedFiles.length ?? 0),
  );
  const commandStatus =
    runningCommand !== undefined
      ? runningCommand
      : activity
        ? sessionActivityLabel(activity)
        : running
          ? sessionActivityLabel("thinking")
          : null;

  if (!visible) {
    return null;
  }

  const setOpen = (next: boolean) => {
    if (previewOpen === undefined) {
      setInternalOpen(next);
    }
    onPreviewOpenChange?.(next);
    // Ask the shell to grow the window outward; a false result means the
    // work area is already maxed out, so the in-window split is the fallback.
    const request = window.lunac?.expandChatWindow?.(next);
    request?.catch(() => {});
  };

  const setSearchOpen = (next: boolean) => {
    if (searchOpen === undefined) {
      setInternalSearchOpen(next);
    }
    onSearchOpenChange?.(next);
  };

  const headerActions = onAddProject ? (
    <button
      type="button"
      className="lunac-chat-window__add-project"
      aria-label="添加项目"
      title="添加项目文件夹"
      onClick={onAddProject}
    >
      <svg
        width="13"
        height="13"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        aria-hidden="true"
      >
        <path d="M12 5v14" />
        <path d="M5 12h14" />
      </svg>
      <span>添加项目</span>
    </button>
  ) : null;

  const headerLeading = (
    <div className="lunac-chat-window__leading">
      <button
        type="button"
        className="lunac-chat-window__sidebar-toggle"
        aria-label={sidebarVisible ? "隐藏会话栏" : "显示会话栏"}
        aria-pressed={!sidebarVisible}
        aria-disabled={open}
        disabled={open}
        data-disabled={open ? "true" : "false"}
        title={open ? "预览打开时自动收起会话栏" : sidebarVisible ? "隐藏会话栏" : "显示会话栏"}
        onClick={() => setSidebarHidden((hidden) => !hidden)}
      >
        <svg
          width="15"
          height="15"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.9"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <rect x="3" y="4" width="18" height="16" rx="2" />
          <path d="M9 4v16" />
          {sidebarVisible ? <path d="M15 9l-3 3l3 3" /> : <path d="M13 9l3 3l-3 3" />}
        </svg>
      </button>
      {advisoryStore ? (
        <AdvisoryHeaderPill
          store={advisoryStore}
          onOpenPanel={() => {
            setAdvisoryPanelOpen(true);
            onOpenAdvisoryPanel?.();
          }}
          onOpenSeverity={(severity) => {
            setAdvisorySeverity(severity);
            setAdvisoryPanelOpen(true);
            onOpenAdvisorySeverity?.(severity);
          }}
        />
      ) : (
        <span className="lunac-chat-window__ai-label">AI 助手</span>
      )}
    </div>
  );

  return (
    <section
      className="lunac-chat-window"
      data-preview-open={open ? "true" : "false"}
      data-settings-open={settingsView ? "true" : "false"}
    >
      <div className="lunac-chat-window__chat-column">
        <WindowHeader
          // The leading advisory pill already carries the `AI 助手` label; keep a
          // custom title but do not print the default twice.
          title={title === "AI 助手" ? "" : title}
          leading={headerLeading}
          actions={headerActions}
          pinned={pinActive}
          onTogglePin={togglePin}
          onMinimize={onMinimize}
          onClose={onClose}
        />

      <div className="lunac-chat-window__body">
        <SessionSidebar
          {...sidebarProps}
          sessions={sessions}
          activeSessionId={activeSessionId}
          runningSessionIds={runningSessionIds}
          activities={activities}
          hidden={!sidebarVisible}
        />

        <div className="lunac-chat-window__workspace">
          <div
            className="lunac-chat-window__split"
            data-preview-open={open ? "true" : "false"}
            style={{ transitionDuration: `${CHAT_SPLIT_MS}ms` }}
          >
            <main className="lunac-chat-window__main">
              <div className="lunac-chat-window__stream-wrap">
                <ChatStream
                  sessionId={sessionId}
                  turns={turns}
                  hasEarlier={hasEarlier}
                  loadingEarlier={loadingEarlier}
                  onLoadEarlier={onLoadEarlier}
                  onOpenFile={onOpenFile}
                  onOpenUrl={onOpenUrl}
                  onOpenDiff={onOpenDiff}
                  onCopy={onCopy}
                  onFork={onFork}
                  onRetryError={onRetryError}
                />
                {empty ? (
                  <div className="lunac-chat-window__welcome" data-testid="chat-welcome">
                    <div className="lunac-chat-window__welcome-title">今天想让我做点什么？</div>
                    <div className="lunac-chat-window__welcome-sub">
                      描述目标，或从一个快速提示开始。
                    </div>
                    <div className="lunac-chat-window__prompt-chips">
                      {promptChips.map((prompt) => (
                        <button
                          key={prompt}
                          type="button"
                          className="lunac-chat-window__prompt-chip"
                          onClick={() => {
                            if (onSelectPrompt) {
                              onSelectPrompt(prompt);
                            } else {
                              onChange(prompt);
                            }
                          }}
                        >
                          {prompt}
                        </button>
                      ))}
                    </div>
                  </div>
                ) : null}
              </div>

              <div className="lunac-chat-window__bottom" data-docked={dockProps ? "true" : "false"}>
                {convergedCard}
                {approvals.length > 0 ? (
                  <ApprovalDock
                    requests={approvals}
                    running={running}
                    onSubmit={onApproval}
                    onStop={onStop}
                  />
                ) : (
                  <>
                    {dockProps ? (
                      <DockedStatusStrip {...dockProps} onStop={running ? onStop : undefined} />
                    ) : null}
                    <ChatInputCard
                      {...inputProps}
                      value={value}
                      onChange={onChange}
                      onSend={onSend}
                      onStop={onStop}
                      running={running}
                    />
                  </>
                )}
              </div>

              <div className="lunac-chat-window__pull-tabs" aria-label="侧边面板">
                {searchItems ? (
                  <button
                    type="button"
                    className="lunac-chat-window__pull-tab"
                    data-testid="chat-search-pull-tab"
                    data-open={searchIsOpen ? "true" : "false"}
                    aria-expanded={searchIsOpen}
                    aria-label="搜索"
                    title="全局搜索 (Ctrl+P)"
                    onClick={() => setSearchOpen(!searchIsOpen)}
                  >
                    <span className="lunac-chat-window__pull-tab-label">搜索</span>
                  </button>
                ) : null}
                {openSideChat ? (
                  <button
                    type="button"
                    className="lunac-chat-window__pull-tab"
                    data-testid="chat-side-chat-pull-tab"
                    data-open={sideOpen ? "true" : "false"}
                    aria-pressed={sideOpen}
                    aria-label="侧对话"
                    title={sideOpen ? "关闭侧对话（只读）" : "侧对话：顺手问一句（只读）"}
                    onClick={openSideChat}
                  >
                    <span className="lunac-chat-window__pull-tab-label">侧对话</span>
                  </button>
                ) : null}
                <button
                  type="button"
                  className="lunac-chat-window__pull-tab"
                  data-testid="chat-preview-pull-tab"
                  data-open={open ? "true" : "false"}
                  aria-expanded={open}
                  aria-controls="lunac-chat-preview"
                  aria-label="预览"
                  onClick={() => setOpen(!open)}
                >
                  <span className="lunac-chat-window__pull-tab-grip" aria-hidden="true">
                    <svg width="10" height="10" viewBox="0 0 24 24">
                      <path
                        d="M9 5l7 7l-7 7"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      />
                    </svg>
                  </span>
                  <span className="lunac-chat-window__pull-tab-label">预览</span>
                  {fileCount > 0 || commandStatus ? (
                    <span
                      className="lunac-chat-window__pull-tab-capsule"
                      data-testid="pull-tab-capsule"
                    >
                      {fileCount > 0 ? (
                        <span
                          className="lunac-chat-window__pull-tab-chip"
                          data-testid="pull-tab-files"
                          title={`${fileCount} 个文件已修改`}
                        >
                          <svg
                            width="9"
                            height="9"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                            aria-hidden="true"
                          >
                            <path d="M6 3h8l4 4v14H6z" />
                            <path d="M14 3v4h4" />
                          </svg>
                          <span>{fileCount}</span>
                        </span>
                      ) : null}
                      {commandStatus ? (
                        <span
                          className="lunac-chat-window__pull-tab-chip lunac-chat-window__pull-tab-chip--command"
                          data-testid="pull-tab-command"
                          title={commandStatus}
                        >
                          <span className="lunac-chat-window__pull-tab-dot" aria-hidden="true" />
                          <span className="lunac-chat-window__pull-tab-command-text">
                            {commandStatus}
                          </span>
                        </span>
                      ) : null}
                    </span>
                  ) : null}
                </button>
              </div>
            </main>
          </div>
        </div>
      </div>
      </div>

      <aside
        id="lunac-chat-preview"
        className="lunac-chat-window__preview"
        aria-hidden={open ? "false" : "true"}
        data-testid="chat-preview"
      >
        <div className="lunac-chat-window__preview-body lunac-chat-window__preview-body--flush">
          {preview ?? (
            <div className="lunac-chat-window__preview-empty">
              AI 的产出物和修改文件会自动出现在这里
            </div>
          )}
        </div>
      </aside>

      {sideChat}

      {advisoryStore ? (
        <div className="lunac-chat-window__advisories" data-testid="advisory-layer">
          <AdvisoryToast store={advisoryStore} />
          {advisoryPanelOpen ? (
            <AdvisoryQuestionnaireOverlay
              key={advisorySeverity ?? "all"}
              store={advisoryStore}
              initialSeverity={advisorySeverity}
              onClose={() => setAdvisoryPanelOpen(false)}
            />
          ) : null}
        </div>
      ) : null}

      {searchItems ? (
        <UniversalSearch
          open={searchIsOpen}
          items={searchItems}
          onClose={() => setSearchOpen(false)}
          onSelect={(item) => onSearchSelect?.(item)}
        />
      ) : null}

      {settingsView ? (
        <div className="lunac-chat-window__settings-layer" role="dialog" aria-modal="true" aria-label="AI 设置">
          {settingsView}
        </div>
      ) : null}
    </section>
  );
}
