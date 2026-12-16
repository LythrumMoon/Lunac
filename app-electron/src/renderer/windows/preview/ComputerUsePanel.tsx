/**
 * Computer Use Tool Session panel.
 *
 * Reads the daemon's read-only view of `temp/lunac-cu/<session>/latest.json`
 * (status, URL, numbered elements, screenshot) and can pause, take over or
 * close the agent session through the same control queue the Flutter preview
 * used. No local desktop connection is opened by the renderer.
 *
 * 人工接管 puts the frame under the user's mouse and keyboard: every click,
 * keystroke and wheel tick is mapped from the displayed image back to natural
 * pixels (`naturalWidth` / `naturalHeight`) and queued through
 * `POST /api/computer-use/control`.
 */

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type WheelEvent as ReactWheelEvent,
} from "react";

export interface ComputerUseElement {
  index?: number;
  role?: string;
  name?: string;
  tag?: string;
  selector?: string;
}

/** Viewport size of the frame in natural pixels, when the manifest reports it. */
export interface ComputerUseViewport {
  width?: number;
  height?: number;
}

export interface ComputerUseSession {
  sessionId: string;
  title?: string;
  status?: string;
  url?: string;
  /** 通道：`web` = CDP/AXTree 后台独立运行，`desktop` = UIA + 透明覆层。缺省 `web`。 */
  channel?: string;
  updatedAtMs?: number;
  paused?: boolean;
  takeover?: boolean;
  framePath?: string;
  elements?: ComputerUseElement[];
  viewport?: ComputerUseViewport;
  error?: string;
}

/** 双通道：与 Rust 侧 `ControlChannel` 同口径（`"web"` / `"desktop"`）。 */
export type ComputerUseChannel = "web" | "desktop";

/** 会话通道；老清单没有该字段时按无头浏览器会话解释成 `web`。 */
export function resolveChannel(session: ComputerUseSession | null | undefined): ComputerUseChannel {
  return (session?.channel ?? "web").trim().toLowerCase() === "desktop" ? "desktop" : "web";
}

const CHANNEL_LABEL: Record<ComputerUseChannel, string> = {
  web: "网页",
  desktop: "桌面",
};

export interface ComputerUseDataSource {
  list: () => Promise<ComputerUseSession[]>;
  frame?: (sessionId: string) => Promise<ComputerUseSession>;
  control?: (sessionId: string, action: Record<string, unknown>) => Promise<unknown>;
  readImage?: (path: string) => Promise<string | null>;
}

export interface ComputerUsePanelProps {
  source?: ComputerUseDataSource;
  refreshMs?: number;
  className?: string;
}

function sessionLabel(session: ComputerUseSession): string {
  return session.title || session.url || session.sessionId;
}

/** A session that is over (`closed` / `exited` / …) never needs the top row. */
export function isActiveComputerUseSession(session: ComputerUseSession): boolean {
  const status = (session.status ?? "").trim().toLowerCase();
  return status !== "closed" && status !== "exited" && status !== "stopped";
}

/**
 * Map a click inside the displayed screenshot back to the natural pixel the
 * agent's viewport uses. `naturalWidth` / `naturalHeight` come from the <img>
 * so a scaled-down frame still hits the right control; the result is clamped so
 * a click on the edge can never land outside the page.
 */
export function mapFramePoint(
  displayed: { x: number; y: number; width: number; height: number },
  natural: { width: number; height: number },
): { x: number; y: number } | null {
  const { x, y, width, height } = displayed;
  const { width: naturalWidth, height: naturalHeight } = natural;
  if (
    !Number.isFinite(width) ||
    !Number.isFinite(height) ||
    width <= 0 ||
    height <= 0 ||
    !Number.isFinite(naturalWidth) ||
    !Number.isFinite(naturalHeight) ||
    naturalWidth <= 0 ||
    naturalHeight <= 0
  ) {
    return null;
  }
  const scaleX = naturalWidth / width;
  const scaleY = naturalHeight / height;
  return {
    x: Math.min(naturalWidth, Math.max(0, Math.round(x * scaleX))),
    y: Math.min(naturalHeight, Math.max(0, Math.round(y * scaleY))),
  };
}

/** Keys the agent side understands verbatim; anything else goes as `text`. */
const NAMED_KEYS = new Set([
  "Enter",
  "Escape",
  "Tab",
  "Backspace",
  "Delete",
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "Home",
  "End",
  "PageUp",
  "PageDown",
]);

export function ComputerUsePanel({
  source,
  refreshMs = 1000,
  className,
}: ComputerUsePanelProps) {
  const [sessions, setSessions] = useState<ComputerUseSession[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [frame, setFrame] = useState<ComputerUseSession | null>(null);
  const [image, setImage] = useState<string>("");
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  /** 已关闭会话折叠开关；默认只看活跃会话。 */
  const [showClosed, setShowClosed] = useState(false);
  /** 迷你地址栏内容（随选中会话的 URL 同步，可直接编辑后回车跳转）。 */
  const [address, setAddress] = useState("");
  /** Bumped after a control action so the frame re-reads immediately instead of
   * waiting for the next 350ms tick (接管 must light up on the same click). */
  const [frameToken, setFrameToken] = useState(0);
  const frameImgRef = useRef<HTMLImageElement>(null);
  const frameBoxRef = useRef<HTMLDivElement>(null);

  const refresh = useCallback(async () => {
    if (!source) {
      return;
    }
    setLoading(true);
    try {
      const next = await source.list();
      setSessions(next);
      setError("");
      setSelected((current) => {
        if (current && next.some((item) => item.sessionId === current)) {
          return current;
        }
        // 默认选中活跃会话，绝不把历史 closed 测试残留顶到画面上。
        const active = next.find(isActiveComputerUseSession) ?? next[0];
        return active?.sessionId ?? null;
      });
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setLoading(false);
    }
  }, [source]);

  useEffect(() => {
    void refresh();
    if (!source) {
      return;
    }
    const timer = window.setInterval(() => {
      void refresh();
    }, refreshMs);
    return () => window.clearInterval(timer);
  }, [refresh, refreshMs, source]);

  useEffect(() => {
    if (!source?.frame || !selected) {
      setFrame(null);
      setImage("");
      return;
    }
    let cancelled = false;
    const loadFrame = async () => {
      try {
        const next = await source.frame?.(selected);
        if (!cancelled && next) {
          setFrame(next);
          if (next.framePath && source.readImage) {
            const dataUrl = await source.readImage(next.framePath);
            if (!cancelled) {
              setImage(dataUrl ?? "");
            }
          }
        }
      } catch {
        // The session may close between list and frame polls.
      }
    };
    void loadFrame();
    const timer = window.setInterval(() => {
      void loadFrame();
    }, 350);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [selected, source, frameToken]);

  const sendControl = async (action: Record<string, unknown>) => {
    if (!source?.control || !selected) {
      return;
    }
    setBusy(true);
    try {
      await source.control(selected, action);
      await refresh();
      // Re-read the frame right away: 接管 must light up on the same click
      // instead of 350ms later on the next poll.
      setFrameToken((token) => token + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  const active = sessions.find((item) => item.sessionId === selected) ?? null;
  const status = frame?.status ?? active?.status ?? "idle";
  const paused = frame?.paused ?? active?.paused ?? false;
  const takeover = frame?.takeover ?? active?.takeover ?? false;
  const elements = frame?.elements ?? active?.elements ?? [];
  const title = frame?.title ?? active?.title ?? selected ?? "";
  const url = frame?.url ?? active?.url ?? "";
  /** 当前会话的通道；帧里带的优先（agent 最新写的），退回列表行。 */
  const channel = resolveChannel(frame ?? active);

  /** 顶栏默认只列活跃会话；已关闭的历史残留折起来按需查看。 */
  const activeSessions = useMemo(() => sessions.filter(isActiveComputerUseSession), [sessions]);
  const closedSessions = useMemo(
    () => sessions.filter((session) => !isActiveComputerUseSession(session)),
    [sessions],
  );
  const listedSessions = showClosed ? [...activeSessions, ...closedSessions] : activeSessions;

  useEffect(() => {
    setAddress(url);
  }, [url]);

  /**
   * 人工接管下把一次画框内点击映射成自然像素坐标后排队。
   * The frame is scaled to the panel width, so `naturalWidth` is the only
   * honest source of the page's own coordinate space.
   */
  const sendPointer = (
    kind: "click" | "dblclick" | "contextmenu",
    event: ReactMouseEvent<HTMLDivElement>,
  ) => {
    if (!takeover) {
      return;
    }
    const img = frameImgRef.current;
    if (!img) {
      return;
    }
    const rect = img.getBoundingClientRect();
    const point = mapFramePoint(
      {
        x: event.clientX - rect.left,
        y: event.clientY - rect.top,
        width: rect.width,
        height: rect.height,
      },
      { width: img.naturalWidth, height: img.naturalHeight },
    );
    if (!point) {
      return;
    }
    if (kind === "dblclick") {
      void sendControl({ action: "click", x: point.x, y: point.y, count: 2 });
      return;
    }
    void sendControl({
      action: "click",
      x: point.x,
      y: point.y,
      button: kind === "contextmenu" ? "right" : "left",
    });
  };

  const onFrameWheel = (event: ReactWheelEvent<HTMLDivElement>) => {
    if (!takeover) {
      return;
    }
    event.preventDefault();
    void sendControl({
      action: "scroll",
      deltaX: Math.round(event.deltaX),
      deltaY: Math.round(event.deltaY),
    });
  };

  const onFrameKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!takeover) {
      return;
    }
    if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      void sendControl({ action: "type", text: event.key });
      return;
    }
    if (NAMED_KEYS.has(event.key) || event.ctrlKey || event.metaKey || event.altKey) {
      event.preventDefault();
      const combo = [event.ctrlKey ? "ctrl" : "", event.altKey ? "alt" : "", event.key]
        .filter(Boolean)
        .join("+");
      void sendControl({ action: "key", key: NAMED_KEYS.has(event.key) ? event.key : combo });
    }
  };

  const navigate = (action: "navigate" | "back" | "forward" | "reload", target?: string) => {
    void sendControl(target ? { action, url: target } : { action });
  };

  return (
    <section
      className={className ? `lunac-computer-use ${className}` : "lunac-computer-use"}
      data-testid="computer-use-panel"
      aria-label="Computer Use 工具会话"
    >
      <header className="lunac-computer-use__head">
        <span className="lunac-computer-use__dot" data-status={status} aria-hidden="true" />
        <span className="lunac-computer-use__title">Computer Use</span>
        <span className="lunac-computer-use__status" data-testid="computer-use-status">
          {status}
        </span>
        <span className="lunac-computer-use__spacer" />
        {selected ? (
          <span
            className="lunac-computer-use__channel"
            data-channel={channel}
            data-testid="computer-use-channel"
            title={
              channel === "web"
                ? "网页通道 · CDP/AXTree 后台独立运行，不抢键鼠"
                : "桌面通道 · Windows UIA + 透明覆层"
            }
          >
            {CHANNEL_LABEL[channel]}
          </span>
        ) : null}
        {closedSessions.length > 0 ? (
          <button
            type="button"
            className="lunac-computer-use__button"
            aria-label={showClosed ? "隐藏已关闭会话" : "显示已关闭会话"}
            aria-expanded={showClosed}
            title={showClosed ? "隐藏已关闭会话" : "显示已关闭会话"}
            data-testid="computer-use-closed-toggle"
            onClick={() => setShowClosed((value) => !value)}
          >
            {showClosed ? "隐藏已关闭" : `已关闭 ${closedSessions.length}`}
          </button>
        ) : null}
        <button
          type="button"
          className="lunac-computer-use__button"
          aria-label="刷新 Computer Use 会话"
          onClick={() => void refresh()}
          disabled={loading || !source}
        >
          刷新
        </button>
      </header>

      {listedSessions.length > 0 ? (
        <div className="lunac-computer-use__sessions" role="tablist" aria-label="Computer Use 会话">
          {listedSessions.map((session) => (
            <button
              key={session.sessionId}
              type="button"
              role="tab"
              aria-selected={session.sessionId === selected}
              className="lunac-computer-use__session"
              data-active={session.sessionId === selected ? "true" : "false"}
              data-closed={isActiveComputerUseSession(session) ? "false" : "true"}
              title={sessionLabel(session)}
              onClick={() => setSelected(session.sessionId)}
            >
              <span className="lunac-computer-use__session-dot" aria-hidden="true" />
              <span className="lunac-computer-use__session-name">{sessionLabel(session)}</span>
              <span
                className="lunac-computer-use__session-channel"
                data-channel={resolveChannel(session)}
                data-testid="computer-use-session-channel"
              >
                {CHANNEL_LABEL[resolveChannel(session)]}
              </span>
            </button>
          ))}
        </div>
      ) : null}

      {error ? <div className="lunac-computer-use__error">{error}</div> : null}

      {!selected ? (
        <div className="lunac-computer-use__empty">
          <div className="lunac-computer-use__empty-text">暂无活动的 Computer Use 会话</div>
          <div className="lunac-computer-use__empty-hint">
            Agent 调用 ComputerUse 启动桌面自动化后，步骤、状态与截图会实时出现在这里。
          </div>
        </div>
      ) : (
        <div className="lunac-computer-use__body">
          <div className="lunac-computer-use__meta">
            <div className="lunac-computer-use__meta-title" title={title}>
              {title}
              <span
                className="lunac-computer-use__channel"
                data-channel={channel}
                data-testid="computer-use-meta-channel"
              >
                {CHANNEL_LABEL[channel]}
              </span>
            </div>
            {channel === "desktop" ? (
              <div
                className="lunac-computer-use__desktop-bar"
                data-testid="computer-use-desktop-bar"
                role="status"
              >
                桌面操控 · 按 Esc 随时急停
              </div>
            ) : null}
            {url ? (
              <div className="lunac-computer-use__meta-url" title={url}>
                {url}
              </div>
            ) : null}
            <div className="lunac-computer-use__actions">
              <button
                type="button"
                className="lunac-computer-use__button"
                aria-label={paused ? "恢复代理" : "暂停代理"}
                disabled={busy || !source?.control}
                onClick={() => void sendControl({ action: paused ? "resume" : "pause" })}
              >
                {paused ? "恢复代理" : "暂停代理"}
              </button>
              <button
                type="button"
                className="lunac-computer-use__button"
                aria-label={takeover ? "释放接管" : "人工接管"}
                aria-pressed={takeover}
                disabled={busy || !source?.control}
                onClick={() => void sendControl({ action: takeover ? "release" : "takeover" })}
              >
                {takeover ? "释放接管" : "人工接管"}
              </button>
              <button
                type="button"
                className="lunac-computer-use__button lunac-computer-use__button--danger"
                aria-label="关闭 Computer Use 会话"
                disabled={busy || !source?.control}
                onClick={() => void sendControl({ action: "close" })}
              >
                关闭会话
              </button>
            </div>
          </div>

          <div
            className="lunac-computer-use__nav"
            data-testid="computer-use-nav"
            data-channel={channel}
            hidden={channel !== "web"}
          >
            <button
              type="button"
              className="lunac-computer-use__nav-button"
              aria-label="后退"
              title="后退"
              disabled={busy || !source?.control}
              onClick={() => navigate("back")}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M15 6l-6 6 6 6" />
              </svg>
            </button>
            <button
              type="button"
              className="lunac-computer-use__nav-button"
              aria-label="前进"
              title="前进"
              disabled={busy || !source?.control}
              onClick={() => navigate("forward")}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M9 6l6 6-6 6" />
              </svg>
            </button>
            <button
              type="button"
              className="lunac-computer-use__nav-button"
              aria-label="刷新页面"
              title="刷新页面"
              disabled={busy || !source?.control}
              onClick={() => navigate("reload")}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M20 12a8 8 0 1 1-2.6-5.9" />
                <path d="M20 4.5V10h-5.3" />
              </svg>
            </button>
            <input
              className="lunac-computer-use__address"
              data-testid="computer-use-address"
              aria-label="地址"
              type="text"
              value={address}
              spellCheck={false}
              placeholder="输入地址后回车"
              onChange={(event) => setAddress(event.target.value)}
              onKeyDown={(event) => {
                if (event.key !== "Enter") {
                  return;
                }
                const target = address.trim();
                if (target) {
                  navigate("navigate", target);
                }
              }}
            />
          </div>

          <div
            className="lunac-computer-use__frame"
            data-takeover={takeover ? "true" : "false"}
            data-testid="computer-use-frame"
            ref={frameBoxRef}
            tabIndex={takeover ? 0 : -1}
            onClick={(event) => sendPointer("click", event)}
            onDoubleClick={(event) => sendPointer("dblclick", event)}
            onContextMenu={(event) => {
              if (takeover) {
                event.preventDefault();
              }
              sendPointer("contextmenu", event);
            }}
            onWheel={onFrameWheel}
            onKeyDown={onFrameKeyDown}
          >
            {takeover ? (
              <div className="lunac-computer-use__takeover-bar" role="status">
                人工接管中 · 点击画面即可操作
              </div>
            ) : null}
            {image ? (
              <img ref={frameImgRef} src={image} alt="Computer Use 截图" draggable={false} />
            ) : (
              <div className="lunac-computer-use__frame-empty">
                等待截图...
              </div>
            )}
          </div>

          <div className="lunac-computer-use__steps">
            <div className="lunac-computer-use__steps-title">步骤 / 可交互元素</div>
            {elements.length === 0 ? (
              <div className="lunac-computer-use__steps-empty">暂无步骤</div>
            ) : (
              <ol>
                {elements.map((element, index) => (
                  <li key={`${element.index ?? index}:${element.selector ?? element.name ?? ""}`}>
                    <span className="lunac-computer-use__step-index">
                      {element.index ?? index + 1}
                    </span>
                    <span className="lunac-computer-use__step-role">{element.role ?? element.tag ?? "element"}</span>
                    <span className="lunac-computer-use__step-name">
                      {element.name || element.selector || ""}
                    </span>
                  </li>
                ))}
              </ol>
            )}
          </div>
        </div>
      )}
    </section>
  );
}
