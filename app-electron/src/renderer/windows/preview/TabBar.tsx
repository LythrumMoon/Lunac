/**
 * Preview tab bar (EM-12): draggable reorder, close buttons, the workspace
 * placeholder tab and a persistent active tab.
 *
 * Right-clicking a tab opens a unique context menu covering the usual editor
 * gestures: close current / others / to the right / all, copy path, and reveal
 * the file in the OS file explorer.
 */

import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";

/** Pixels outside the tab strip (or window) that trigger a tear-out. */
export const TEAR_OUT_THRESHOLD = 40;

export interface TearRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/**
 * F4: true when a dragged tab left the main window bounds or moved further
 * than `TEAR_OUT_THRESHOLD` px beyond the tab strip into outer desktop space.
 */
export function isTearOutGesture(
  point: { x: number; y: number },
  bar: TearRect,
  viewport: { width: number; height: number },
): boolean {
  if (
    viewport.width > 0 &&
    viewport.height > 0 &&
    (point.x < 0 || point.y < 0 || point.x > viewport.width || point.y > viewport.height)
  ) {
    return true;
  }
  return (
    point.x < bar.left - TEAR_OUT_THRESHOLD ||
    point.x > bar.right + TEAR_OUT_THRESHOLD ||
    point.y < bar.top - TEAR_OUT_THRESHOLD ||
    point.y > bar.bottom + TEAR_OUT_THRESHOLD
  );
}

export type PreviewTabKind =
  | "workspace"
  | "file"
  | "app"
  | "url"
  | "side-chat"
  | "computer-use"
  | "context"
  | "review";

export interface PreviewTab {
  id: string;
  title: string;
  kind: PreviewTabKind;
  target?: string;
}

/** The side chat is a tab like any other, but it is never persisted. */
export const SIDE_CHAT_TAB: PreviewTab = {
  id: "side-chat",
  title: "侧对话",
  kind: "side-chat",
  target: "",
};

/** One dedicated Computer Use tab, reused rather than duplicated. */
export const COMPUTER_USE_TAB: PreviewTab = {
  id: "computer-use",
  title: "计算机会话",
  kind: "computer-use",
  target: "",
};

/** One dedicated 上下文 tab, reused rather than duplicated. */
export const CONTEXT_TAB: PreviewTab = {
  id: "context",
  title: "上下文",
  kind: "context",
  target: "",
};

/** 修复 2.1-B：更改文件审阅标签页，复用而不是重复打开。 */
export const REVIEW_TAB: PreviewTab = {
  id: "review",
  title: "Review",
  kind: "review",
  target: "",
};

/** Open the single Review tab: reuse the existing one when present. */
export function withReviewTab(tabs: readonly PreviewTab[]): PreviewTab[] {
  const existing = tabs.find((tab) => tab.kind === "review");
  if (existing) {
    if (existing.title === REVIEW_TAB.title && existing.target === REVIEW_TAB.target) {
      return [...tabs];
    }
    return tabs.map((tab) =>
      tab.kind === "review" ? { ...tab, title: REVIEW_TAB.title, target: REVIEW_TAB.target } : { ...tab },
    );
  }
  return [...tabs.map((tab) => ({ ...tab })), { ...REVIEW_TAB }];
}

/** Open the single 上下文 tab: reuse the existing one when present. */
export function withContextTab(tabs: readonly PreviewTab[]): PreviewTab[] {
  const existing = tabs.find((tab) => tab.kind === "context");
  if (existing) {
    if (existing.target === CONTEXT_TAB.target && existing.title === CONTEXT_TAB.title) {
      return [...tabs];
    }
    return tabs.map((tab) =>
      tab.kind === "context"
        ? { ...tab, title: CONTEXT_TAB.title, target: CONTEXT_TAB.target }
        : { ...tab },
    );
  }
  return [...tabs.map((tab) => ({ ...tab })), { ...CONTEXT_TAB }];
}

export function withSideChatTab(tabs: readonly PreviewTab[]): PreviewTab[] {
  if (tabs.some((tab) => tab.kind === "side-chat")) {
    return tabs.map((tab) => ({ ...tab }));
  }
  return [...tabs.map((tab) => ({ ...tab })), { ...SIDE_CHAT_TAB }];
}

/**
 * 侧对话 Slice 2：每一会话在标签条里占一枚自己的标签（`side-chat:<id>`），
 * 标题跟随该会话的总结标题，不再全部叫死板的「侧对话」。
 */
export function sideChatTabId(sessionId: string): string {
  return `side-chat:${sessionId}`;
}

/** The side-chat tab of one session; `target` carries the session id. */
export function sideChatTabFor(session: { id: string; title?: string }): PreviewTab {
  const title = (session.title ?? "").trim() || SIDE_CHAT_TAB.title;
  return { id: sideChatTabId(session.id), title, kind: "side-chat", target: session.id };
}

/**
 * Ensure the tab of `sessionId` exists (upgrading a pre-Slice-2 bare `side-chat`
 * placeholder in place when it is the only one) and returns a fresh array.
 */
export function withSideChatSessionTab(
  tabs: readonly PreviewTab[],
  session: { id: string; title?: string },
): PreviewTab[] {
  const id = sideChatTabId(session.id);
  const next = sideChatTabFor(session);
  if (tabs.some((tab) => tab.id === id)) {
    return tabs.map((tab) =>
      tab.id === id && tab.title !== next.title ? { ...tab, title: next.title } : { ...tab },
    );
  }
  if (tabs.some((tab) => tab.id === SIDE_CHAT_TAB.id)) {
    return tabs.map((tab) => (tab.id === SIDE_CHAT_TAB.id ? next : { ...tab }));
  }
  return [...tabs.map((tab) => ({ ...tab })), next];
}

/**
 * Keep every side-chat tab in step with its session: the title follows the
 * conversation summary, and a tab whose session is gone is dropped.
 */
export function syncSideChatTabs(
  tabs: readonly PreviewTab[],
  sessions: ReadonlyArray<{ id: string; title?: string }>,
): PreviewTab[] {
  const byId = new Map(sessions.map((session) => [session.id, session]));
  const next: PreviewTab[] = [];
  // 保持不变时返回同一个数组（调用方靠引用相等跳过 setState）。
  let changed = false;
  for (const tab of tabs) {
    if (tab.kind !== "side-chat") {
      next.push(tab);
      continue;
    }
    const session = byId.get(tab.target ?? "");
    if (!session) {
      // 占位标签（Slice 2 之前落盘的 `side-chat`）留着，等打开路径升级它；
      // 会话已不存在的侧对话标签直接丢弃。
      if (tab.id === SIDE_CHAT_TAB.id) {
        next.push(tab);
      } else {
        changed = true;
      }
      continue;
    }
    const wanted = sideChatTabFor(session);
    if (tab.id === wanted.id && tab.title === wanted.title && tab.target === wanted.target) {
      next.push(tab);
    } else {
      next.push(wanted);
      changed = true;
    }
  }
  return changed ? next : (tabs as PreviewTab[]);
}

/**
 * Open the single Computer Use tab: reuse the existing one when present, add it
 * otherwise, and never produce a second copy.
 */
export function withComputerUseTab(tabs: readonly PreviewTab[]): PreviewTab[] {
  const existing = tabs.find((tab) => tab.kind === "computer-use");
  if (existing) {
    if (existing.target === COMPUTER_USE_TAB.target && existing.title === COMPUTER_USE_TAB.title) {
      return [...tabs];
    }
    return tabs.map((tab) =>
      tab.kind === "computer-use"
        ? { ...tab, title: COMPUTER_USE_TAB.title, target: COMPUTER_USE_TAB.target }
        : { ...tab },
    );
  }
  return [...tabs.map((tab) => ({ ...tab })), { ...COMPUTER_USE_TAB }];
}

export interface TabBarProps {
  tabs: PreviewTab[];
  activeTabId: string;
  onSelect: (id: string) => void;
  onClose: (id: string) => void;
  onReorder: (from: number, to: number) => void;
  onCloseOthers?: (id: string) => void;
  onCloseToRight?: (id: string) => void;
  onCloseAll?: () => void;
  onCopyPath?: (id: string) => void;
  onRevealInExplorer?: (id: string) => void;
  /** `打开文件目录`: jumps to the containing folder in Windows Explorer. */
  onOpenDirectory?: (id: string) => void;
  /**
   * Tabs whose work keeps running while the tab is in the background
   * (`computer-use` / `url` / the side-chat turn). They get a compact
   * breathing indicator beside the title so a hidden job is never silent.
   */
  runningTabIds?: readonly string[];
}

export function tabTitleFromPath(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** Reorder while keeping the workspace tab pinned at index 0. */
export function reorderPreviewTabs(
  tabs: readonly PreviewTab[],
  from: number,
  to: number,
): PreviewTab[] {
  if (
    from === to ||
    from < 0 ||
    to < 0 ||
    from >= tabs.length ||
    to >= tabs.length ||
    tabs[from].kind === "workspace" ||
    tabs[to].kind === "workspace"
  ) {
    return [...tabs];
  }
  const next = [...tabs];
  const [moved] = next.splice(from, 1);
  next.splice(to, 0, moved);
  const workspaceIndex = next.findIndex((tab) => tab.kind === "workspace");
  if (workspaceIndex > 0) {
    const [workspace] = next.splice(workspaceIndex, 1);
    next.unshift(workspace);
  }
  return next;
}

interface TabMenuState {
  tabId: string;
  x: number;
  y: number;
}

export function TabBar({
  tabs,
  activeTabId,
  onSelect,
  onClose,
  onReorder,
  onCloseOthers,
  onCloseToRight,
  onCloseAll,
  onCopyPath,
  onRevealInExplorer,
  onOpenDirectory,
  runningTabIds,
}: TabBarProps) {
  const dragFrom = useRef<number | null>(null);
  const [context, setContext] = useState<TabMenuState | null>(null);
  const tabsRef = useRef<HTMLDivElement | null>(null);
  const pressRef = useRef<{ tab: PreviewTab; rect: TearRect; pointerId?: number } | null>(null);
  /** Teardown of the gesture currently armed by `pointerdown` (if any). */
  const endTearRef = useRef<(() => void) | null>(null);
  const [tearHint, setTearHint] = useState<{ x: number; y: number; title: string } | null>(null);

  /** Tear a tab out into its own window and drop it from this workspace. */
  const tearOut = (tab: PreviewTab, x: number, y: number) => {
    if (tab.kind === "workspace") {
      return;
    }
    void window.lunac?.detachPreviewTab?.({
      path: tab.target ?? "",
      title: tab.title,
      kind: tab.kind,
      url: tab.kind === "url" ? tab.target ?? "" : "",
      x,
      y,
    });
    onClose(tab.id);
  };

  const beginTear = (event: ReactPointerEvent, tab: PreviewTab) => {
    // jsdom / older pointer events may omit `button`: treat missing as primary.
    if ((event.button ?? 0) !== 0 || tab.kind === "workspace") {
      return;
    }
    const root = tabsRef.current;
    if (!root) {
      return;
    }
    // A second pointerdown before release (new tab / double click) must not
    // leave the previous gesture's window listeners armed.
    endTearRef.current?.();
    const raw = root.getBoundingClientRect();
    const rect: TearRect = { left: raw.left, top: raw.top, right: raw.right, bottom: raw.bottom };
    pressRef.current = { tab, rect, pointerId: event.pointerId };
    const samePointer = (ev: PointerEvent): boolean => {
      const press = pressRef.current;
      if (!press) {
        return false;
      }
      if (press.pointerId === undefined || ev.pointerId === undefined) {
        return true;
      }
      return ev.pointerId === press.pointerId;
    };
    const outside = (ev: PointerEvent) =>
      isTearOutGesture(
        { x: ev.clientX, y: ev.clientY },
        rect,
        { width: window.innerWidth || 0, height: window.innerHeight || 0 },
      );
    const onMove = (ev: PointerEvent) => {
      const press = pressRef.current;
      if (!press || !samePointer(ev)) {
        return;
      }
      setTearHint(
        outside(ev) ? { x: ev.clientX, y: ev.clientY, title: press.tab.title } : null,
      );
    };
    const finish = (ev: PointerEvent) => {
      endTearRef.current = null;
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      const press = pressRef.current;
      const same = press ? samePointer(ev) : false;
      pressRef.current = null;
      setTearHint(null);
      if (!press || !same || ev.type === "pointercancel") {
        return;
      }
      if (outside(ev)) {
        tearOut(press.tab, ev.clientX, ev.clientY);
      }
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
    endTearRef.current = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
    };
  };

  // Unmount mid-drag: never leave listeners or the hint behind.
  useEffect(
    () => () => {
      endTearRef.current?.();
      endTearRef.current = null;
      pressRef.current = null;
    },
    [],
  );

  useEffect(() => {
    if (!context) {
      return;
    }
    const dismiss = () => setContext(null);
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setContext(null);
      }
    };
    window.addEventListener("mousedown", dismiss);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", dismiss);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [context]);

  const contextTab = context ? tabs.find((tab) => tab.id === context.tabId) : undefined;
  const contextIndex = context ? tabs.findIndex((tab) => tab.id === context.tabId) : -1;
  const closable = Boolean(contextTab && contextTab.kind !== "workspace");

  return (
    <>
      <div className="lunac-preview-tabs" role="tablist" aria-label="预览标签" ref={tabsRef}>
        {tabs.map((tab, index) => (
          <div
            key={tab.id}
            role="tab"
            tabIndex={0}
            draggable={tab.kind !== "workspace" && tab.kind !== "side-chat"}
            aria-selected={tab.id === activeTabId}
            aria-label={tab.title}
            className="lunac-preview-tab"
            data-tab-id={tab.id}
            data-kind={tab.kind}
            data-active={tab.id === activeTabId ? "true" : "false"}
            onClick={() => onSelect(tab.id)}
            onAuxClick={(event) => {
              if (event.button !== 1 || tab.kind === "workspace") {
                return;
              }
              event.preventDefault();
              onClose(tab.id);
            }}
            onContextMenu={(event) => {
              event.preventDefault();
              onSelect(tab.id);
              setContext({ tabId: tab.id, x: event.clientX, y: event.clientY });
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                onSelect(tab.id);
              }
            }}
            onPointerDown={(event) => beginTear(event, tab)}
            onDragStart={(event) => {
              dragFrom.current = index;
              event.dataTransfer?.setData("text/plain", String(index));
              (event.currentTarget as HTMLElement).dataset.dragIndex = String(index);
            }}
            onDragOver={(event) => event.preventDefault()}
            onDrop={(event) => {
              event.preventDefault();
              const raw =
                dragFrom.current !== null
                  ? String(dragFrom.current)
                  : event.dataTransfer?.getData("text/plain") ??
                    (event.currentTarget as HTMLElement).dataset.dragIndex ??
                    "";
              const from = Number.parseInt(raw, 10);
              if (Number.isInteger(from) && from !== index) {
                onReorder(from, index);
              }
              dragFrom.current = null;
            }}
          >
            {tab.kind === "side-chat" ? (
              <span className="lunac-preview-tab__glyph" aria-hidden="true">
                <svg
                  width="12"
                  height="12"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <rect x="2.5" y="4" width="19" height="16" rx="2" />
                  <path d="M14 4v16" />
                </svg>
              </span>
            ) : null}
            {tab.kind === "computer-use" ? (
              <span className="lunac-preview-tab__glyph" aria-hidden="true">
                <svg
                  width="12"
                  height="12"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.9"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <rect x="2.5" y="4" width="19" height="12" rx="2" />
                  <path d="M8 20h8" />
                  <path d="M12 16v4" />
                </svg>
              </span>
            ) : null}
            {tab.kind === "context" ? (
              <span className="lunac-preview-tab__glyph" aria-hidden="true">
                <svg
                  width="12"
                  height="12"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.9"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <path d="M4 5h16" />
                  <path d="M4 10h10" />
                  <path d="M4 15h13" />
                  <path d="M4 20h7" />
                </svg>
              </span>
            ) : null}
            <span className="lunac-preview-tab__title">{tab.title}</span>
            {runningTabIds?.includes(tab.id) && tab.id !== activeTabId ? (
              <span
                className="lunac-preview-tab__running"
                role="img"
                aria-label={`${tab.title} 后台运行中`}
                data-testid="tab-running-indicator"
              >
                <svg
                  width="10"
                  height="10"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  <circle cx="12" cy="12" r="8" />
                  <path d="M12 8v4l3 2" />
                </svg>
              </span>
            ) : null}
            {tab.kind === "workspace" ? null : (
              <button
                type="button"
                className="lunac-preview-tab__close"
                aria-label={`关闭 ${tab.title}`}
                onClick={(event) => {
                  event.stopPropagation();
                  onClose(tab.id);
                }}
              >
                <svg
                  width="9"
                  height="9"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.2"
                  strokeLinecap="round"
                  aria-hidden="true"
                >
                  <path d="M6 6l12 12" />
                  <path d="M18 6L6 18" />
                </svg>
              </button>
            )}
          </div>
        ))}
      </div>

      {context && contextTab ? (
        <div
          className="lunac-context-menu"
          role="menu"
          data-testid="tab-context-menu"
          style={{ left: `${context.x}px`, top: `${context.y}px` }}
          onMouseDown={(event) => event.stopPropagation()}
        >
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!closable}
            onClick={() => {
              onClose(contextTab.id);
              setContext(null);
            }}
          >
            关闭当前标签
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCloseOthers}
            onClick={() => {
              onCloseOthers?.(contextTab.id);
              setContext(null);
            }}
          >
            关闭其他标签
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCloseToRight || contextIndex >= tabs.length - 1}
            onClick={() => {
              onCloseToRight?.(contextTab.id);
              setContext(null);
            }}
          >
            关闭右侧标签
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCloseAll}
            onClick={() => {
              onCloseAll?.();
              setContext(null);
            }}
          >
            关闭全部标签
          </button>
          <div className="lunac-context-menu__sep" aria-hidden="true" />
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCopyPath}
            onClick={() => {
              onCopyPath?.(contextTab.id);
              setContext(null);
            }}
          >
            复制路径
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={contextTab.kind === "workspace"}
            data-testid="tab-menu-detach"
            onClick={() => {
              tearOut(contextTab, context.x, context.y);
              setContext(null);
            }}
          >
            独立窗口打开
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onOpenDirectory || !contextTab.target}
            data-testid="tab-menu-open-directory"
            onClick={() => {
              onOpenDirectory?.(contextTab.id);
              setContext(null);
            }}
          >
            打开文件目录
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onRevealInExplorer}
            onClick={() => {
              onRevealInExplorer?.(contextTab.id);
              setContext(null);
            }}
          >
            在资源管理器中打开
          </button>
        </div>
      ) : null}
      {tearHint ? (
        <div
          className="lunac-preview-tear-hint"
          data-testid="tab-tear-hint"
          role="status"
          style={{ left: `${tearHint.x + 12}px`, top: `${tearHint.y + 12}px` }}
        >
          <svg
            width="13"
            height="13"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <rect x="3" y="4" width="12" height="16" rx="2" />
            <path d="M19 8l3 4-3 4" />
            <path d="M15 12h7" />
          </svg>
          <span>松开以将「{tearHint.title}」拖出为独立窗口</span>
        </div>
      ) : null}
    </>
  );
}
