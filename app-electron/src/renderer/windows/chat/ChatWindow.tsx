/**
 * Full AI window assembly (EM-11).
 *
 * Sidebar | 1400px chat stream | preview split, with the advisory pill in the
 * 40px header, the flush dock + input card at the bottom, and optional side
 * chat. The preview split animates via flex-basis for 200ms; the chat stream is
 * never unmounted by a toggle, so its exact scrollTop survives.
 */

import { useState, type ReactNode } from "react";

import type { AdvisorySeverity, AdvisoryStore } from "../../stores/advisoryStore";
import type { ChatSessionMeta, SessionActivity } from "../../stores/chatStore";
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
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;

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

  title?: string;
  pinned?: boolean;
  onTogglePin?: () => void;
  onMinimize?: () => void;
  onClose?: () => void;

  promptChips?: readonly string[];
  onSelectPrompt?: (prompt: string) => void;
  visible?: boolean;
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
  onCopy,
  onFork,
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
  previewTitle = "预览",
  title = "AI 助手",
  pinned = false,
  onTogglePin,
  onMinimize,
  onClose,
  promptChips = DEFAULT_PROMPT_CHIPS,
  onSelectPrompt,
  visible = true,
}: ChatWindowProps) {
  const [internalOpen, setInternalOpen] = useState(defaultPreviewOpen);
  const open = previewOpen ?? internalOpen;
  const empty = turns.length === 0 && value.trim().length === 0;

  if (!visible) {
    return null;
  }

  const setOpen = (next: boolean) => {
    if (previewOpen === undefined) {
      setInternalOpen(next);
    }
    onPreviewOpenChange?.(next);
  };

  const headerLeading = (
    <div className="lunac-chat-window__leading">
      {advisoryStore ? (
        <AdvisoryHeaderPill
          store={advisoryStore}
          onOpenPanel={onOpenAdvisoryPanel}
          onOpenSeverity={onOpenAdvisorySeverity}
        />
      ) : null}
      <button
        type="button"
        className="lunac-chat-window__preview-toggle"
        aria-label="预览"
        aria-pressed={open}
        data-active={open ? "true" : "false"}
        onClick={() => setOpen(!open)}
      >
        预览
      </button>
    </div>
  );

  return (
    <section className="lunac-chat-window" data-preview-open={open ? "true" : "false"}>
      <WindowHeader
        title={title}
        leading={headerLeading}
        pinned={pinned}
        onTogglePin={onTogglePin}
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
        />

        <div className="lunac-chat-window__workspace">
          <div
            className="lunac-chat-window__split"
            data-preview-open={open ? "true" : "false"}
            style={{ transitionDuration: `${CHAT_SPLIT_MS}ms` }}
          >
            <aside
              className="lunac-chat-window__preview"
              aria-hidden={open ? "false" : "true"}
              data-testid="chat-preview"
            >
              <header className="lunac-chat-window__preview-head">
                <span className="lunac-chat-window__preview-title">{previewTitle}</span>
                <span className="lunac-chat-window__preview-spacer" />
                <button
                  type="button"
                  className="lunac-chat-window__preview-close"
                  aria-label="关闭预览"
                  onClick={() => setOpen(false)}
                >
                  ×
                </button>
              </header>
              <div className="lunac-chat-window__preview-body">
                {preview ?? (
                  <div className="lunac-chat-window__preview-empty">
                    AI 的产出物和修改文件会自动出现在这里
                  </div>
                )}
              </div>
            </aside>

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
                  onCopy={onCopy}
                  onFork={onFork}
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
            </main>
          </div>
        </div>

        {sideChat}
      </div>
    </section>
  );
}
