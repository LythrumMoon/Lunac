/**
 * Computer Use Tool Session panel.
 *
 * Reads the daemon's read-only view of `temp/lunac-cu/<session>/latest.json`
 * (status, URL, numbered elements, screenshot) and can pause, take over or
 * close the agent session through the same control queue the Flutter preview
 * used. No local desktop connection is opened by the renderer.
 *
 * 方案 B：网页通道在真 Electron 里直接用原生 `<webview>` 渲染真实网页（60fps
 * 真交互、中文输入、原生滚动），非接管态盖一层透明遮罩挡住误触、上面叠指针
 * 动画；jsdom 单测 / 浏览器预览 / 桌面通道降级成截图 + 坐标映射转发。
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
  /** 元素中心点在页面自然像素坐标系里的位置（agent 侧给得出时才有）。 */
  x?: number;
  y?: number;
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
  /** 最近一步操作（Antigravity 指针式思考）：动作 + 目标 + 自然像素坐标。 */
  lastAction?: {
    action?: string;
    target?: string;
    text?: string;
    x?: number;
    y?: number;
  };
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

/** 地址栏常态只显示域名（Chrome 口径）：`https://cn.bing.com/search?q=…` ⇒ `cn.bing.com`。 */
export function compactHost(url: string): string {
  const trimmed = (url ?? "").trim();
  if (!trimmed) {
    return "";
  }
  try {
    const parsed = new URL(trimmed);
    return parsed.host || trimmed;
  } catch {
    const withoutScheme = trimmed.replace(/^[a-z][a-z0-9+.-]*:\/\//i, "");
    return withoutScheme.split(/[/?#]/)[0] || trimmed;
  }
}

/** 补全用户输入的地址：缺协议时按 https 处理（`cn.bing.com` ⇒ `https://cn.bing.com`）。 */
export function normalizeAddress(input: string): string {
  const trimmed = (input ?? "").trim();
  if (!trimmed) {
    return "";
  }
  if (/^[a-z][a-z0-9+.-]*:/i.test(trimmed)) {
    return trimmed;
  }
  return `https://${trimmed}`;
}

/** 是否跑在真正的 Electron 渲染进程里（jsdom / 浏览器预览下为 false）。 */
export function hasElectronHost(): boolean {
  return typeof navigator !== "undefined" && /Electron/i.test(navigator.userAgent ?? "");
}

/** 一步操作的极简意图文案（指针气泡与底部状态条共用）。 */
export function describeAction(step: ComputerUseElement | null): string {
  if (!step) {
    return "";
  }
  const name = step.name || step.selector || step.tag || "";
  const role = (step.role ?? "").toLowerCase();
  if (role === "input" || role === "textbox" || role === "searchbox") {
    return name ? `输入「${name}」` : "输入";
  }
  if (role === "navigate" || role === "url") {
    return name ? `打开 ${name}` : "打开";
  }
  return name ? `点击「${name}」` : "操作";
}

/** `webview` 宿主上用到的几个方法（Electron WebviewTag 的子集）。 */
export interface WebviewProps {
  src?: string;
  partition?: string;
  className?: string;
  ref?: unknown;
}

/** 把原生 `<webview>` 标签当成一个普通组件渲染（避免额外声明 JSX 全局类型）。 */
export const Webview = "webview" as unknown as (props: WebviewProps) => null;

type WebviewElement = HTMLElement & {
  loadURL?: (url: string) => void;
  reload?: () => void;
  goBack?: () => void;
  goForward?: () => void;
  getURL?: () => string;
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
  /**
   * Reports whether a session is live on the desktop, so the tab strip can flag
   * this tab with the background-running indicator while it is hidden.
   */
  onBusyChange?: (busy: boolean) => void;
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
  onBusyChange,
}: ComputerUsePanelProps) {
  const [sessions, setSessions] = useState<ComputerUseSession[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [frame, setFrame] = useState<ComputerUseSession | null>(null);
  const [image, setImage] = useState<string>("");
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  /** 迷你地址栏内容（随选中会话的 URL 同步，可直接编辑后回车跳转）。 */
  const [address, setAddress] = useState("");
  /** 地址栏是否处于编辑态：常态只显示域名，聚焦才展开完整 URL。 */
  const [addressFocus, setAddressFocus] = useState(false);
  /** 底部状态条是否展开历史步骤（默认只显最新一步）。 */
  const [stepsOpen, setStepsOpen] = useState(false);
  /** 点了暂停 / 继续之后的即时覆盖，直到帧里带回权威值（轮询有 350ms 延迟）。 */
  const [pendingPaused, setPendingPaused] = useState<boolean | null>(null);
  /** Bumped after a control action so the frame re-reads immediately instead of
   * waiting for the next 350ms tick (接管 must light up on the same click). */
  const [frameToken, setFrameToken] = useState(0);
  const frameImgRef = useRef<HTMLImageElement>(null);
  const frameBoxRef = useRef<HTMLDivElement>(null);
  /** 方案 B：原生 `<webview>` 的宿主节点（Electron 真实环境才有）。 */
  const webviewRef = useRef<WebviewElement | null>(null);
  /** 只在真实 Electron 里用 webview；jsdom / 浏览器预览一律降级成截图 + 坐标转发。 */
  const nativeHost = useMemo(() => hasElectronHost(), []);

  const refresh = useCallback(async () => {
    if (!source) {
      return;
    }
    setLoading(true);
    try {
      const listed = await source.list();
      // 后端已过滤；前端再兜一层：已关闭的会话直接丢弃，绝不进列表。
      const next = listed.filter(isActiveComputerUseSession);
      setSessions(next);
      setError("");
      setSelected((current) => {
        if (current && next.some((item) => item.sessionId === current)) {
          return current;
        }
        return next[0]?.sessionId ?? null;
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
    const onVisible = () => {
      if (typeof document === "undefined" || !document.hidden) {
        void refresh();
      }
    };
    const timer = window.setInterval(() => {
      if (typeof document !== "undefined" && document.hidden) {
        return;
      }
      void refresh();
    }, refreshMs);
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisible);
    }
    return () => {
      window.clearInterval(timer);
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisible);
      }
    };
  }, [refresh, refreshMs, source]);

  useEffect(() => {
    if (!source?.frame || !selected) {
      setFrame(null);
      setImage("");
      return;
    }
    let cancelled = false;
    let lastFrameSig = "";
    const loadFrame = async () => {
      if (typeof document !== "undefined" && document.hidden) {
        return;
      }
      try {
        const next = await source.frame?.(selected);
        if (!cancelled && next) {
          setFrame(next);
          if (next.framePath && source.readImage) {
            const sig = `${next.framePath}|${next.updatedAtMs ?? ""}|${frameToken}`;
            // 画面路径与时间戳未变时跳过全量读盘 + Base64 编解码，避免 350ms 空转吃 CPU/内存。
            if (sig !== lastFrameSig) {
              lastFrameSig = sig;
              const dataUrl = await source.readImage(next.framePath);
              if (!cancelled) {
                setImage(dataUrl ?? "");
              }
            }
          }
        }
      } catch {
        // The session may close between list and frame polls.
      }
    };
    const onVisible = () => {
      if (typeof document === "undefined" || !document.hidden) {
        void loadFrame();
      }
    };
    void loadFrame();
    const timer = window.setInterval(() => {
      void loadFrame();
    }, 350);
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisible);
    }
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisible);
      }
    };
  }, [selected, source, frameToken]);

  const sendControl = async (action: Record<string, unknown>) => {
    if (!source?.control || !selected) {
      return;
    }
    setBusy(true);
    try {
      await source.control(selected, action);
      if (typeof action.action === "string") {
        if (action.action === "pause") {
          setPendingPaused(true);
        } else if (action.action === "resume") {
          setPendingPaused(false);
        }
      }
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
  const status = (frame?.status ?? active?.status ?? "idle").trim().toLowerCase();
  const paused = frame?.paused ?? active?.paused ?? pendingPaused ?? false;
  const takeover = frame?.takeover ?? active?.takeover ?? false;
  const elements = frame?.elements ?? active?.elements ?? [];
  const url = frame?.url ?? active?.url ?? "";
  /** 当前会话的通道；帧里带的优先（agent 最新写的），退回列表行。 */
  const channel = resolveChannel(frame ?? active);
  /** 方案 B：只有网页通道 + 有 URL + 真 Electron 才走原生 webview。 */
  const useNativeWeb = nativeHost && channel === "web" && Boolean(url);
  /** 悬浮胶囊的形态：接管 / 暂停 / 运行 / 空闲（空闲隐藏）。 */
  const capsuleMode: "takeover" | "paused" | "running" | "idle" = takeover
    ? "takeover"
    : paused
      ? "paused"
      : status === "" || status === "idle" || status === "closed"
        ? "idle"
        : "running";

  /** 顶栏只列活跃会话：已关闭的一律不渲染（关掉即销毁）。 */
  const activeSessions = useMemo(() => sessions.filter(isActiveComputerUseSession), [sessions]);

  /** Tell the tab strip whether a desktop session is live right now. */
  const running = capsuleMode === "running";
  useEffect(() => {
    onBusyChange?.(running);
  }, [onBusyChange, running]);

  useEffect(() => {
    setAddress(url);
  }, [url]);

  /** Antigravity 指针式思考：最新一步的意图文案 + 自然像素坐标。 */
  const pointerStep = useMemo(() => {
    const lastElement = elements.length > 0 ? elements[elements.length - 1] : null;
    const action = frame?.lastAction;
    const hasAction = Boolean(action?.action || action?.target || action?.text);
    const text = hasAction
      ? describeAction({
          role: action?.action,
          name: action?.target ?? action?.text ?? "",
        })
      : describeAction(lastElement);
    if (!text) {
      return null;
    }
    const x = action?.x ?? lastElement?.x;
    const y = action?.y ?? lastElement?.y;
    return {
      text,
      x: typeof x === "number" ? x : null,
      y: typeof y === "number" ? y : null,
    };
  }, [elements, frame]);

  const pointerStyle = useMemo(() => {
    if (!pointerStep || pointerStep.x === null || pointerStep.y === null) {
      return undefined;
    }
    const width = frame?.viewport?.width ?? 0;
    const height = frame?.viewport?.height ?? 0;
    if (width <= 0 || height <= 0) {
      return undefined;
    }
    return {
      left: `${Math.min(100, Math.max(0, (pointerStep.x / width) * 100))}%`,
      top: `${Math.min(100, Math.max(0, (pointerStep.y / height) * 100))}%`,
    };
  }, [frame, pointerStep]);

  /**
   * 人工接管下把一次画框内点击映射成自然像素坐标后排队。
   * The frame is scaled to the panel width, so `naturalWidth` is the only
   * honest source of the page's own coordinate space.
   */
  const sendPointer = (
    kind: "click" | "dblclick" | "contextmenu",
    event: ReactMouseEvent<HTMLDivElement>,
  ) => {
    if (!takeover || useNativeWeb) {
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
    if (!takeover || useNativeWeb) {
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
    if (!takeover || useNativeWeb) {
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

  /** 导航：webview 自己完成（60fps），同时把动作同步给后端。 */
  const navigate = (action: "navigate" | "back" | "forward" | "reload", target?: string) => {
    const view = webviewRef.current;
    if (useNativeWeb && view) {
      if (action === "navigate" && target) {
        view.loadURL?.(normalizeAddress(target));
      } else if (action === "back") {
        view.goBack?.();
      } else if (action === "forward") {
        view.goForward?.();
      } else if (action === "reload") {
        view.reload?.();
      }
    }
    void sendControl(target ? { action, url: target } : { action });
  };

  /** 关掉即销毁：通知后端 close，并立刻把这条标签从列表里摘掉。 */
  const closeSession = async (sessionId: string) => {
    const remaining = sessions.filter(
      (item) => item.sessionId !== sessionId && isActiveComputerUseSession(item),
    );
    setSessions((current) => current.filter((item) => item.sessionId !== sessionId));
    if (selected === sessionId) {
      setFrame(null);
      setImage("");
      setSelected(remaining[0]?.sessionId ?? null);
    }
    if (!source?.control) {
      return;
    }
    setBusy(true);
    try {
      await source.control(sessionId, { action: "close" });
      await refresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  const latestStep = pointerStep?.text ?? "";

  return (
    <section
      className={className ? `lunac-computer-use ${className}` : "lunac-computer-use"}
      data-testid="computer-use-panel"
      aria-label="Computer Use 工具会话"
    >
      {activeSessions.length > 0 ? (
        <div className="lunac-computer-use__tabs" role="tablist" aria-label="Computer Use 会话">
          {activeSessions.map((session) => (
            <div
              key={session.sessionId}
              className="lunac-computer-use__tab"
              data-active={session.sessionId === selected ? "true" : "false"}
              data-channel={resolveChannel(session)}
            >
              <button
                type="button"
                role="tab"
                aria-selected={session.sessionId === selected}
                className="lunac-computer-use__tab-main"
                title={sessionLabel(session)}
                onClick={() => setSelected(session.sessionId)}
              >
                <span className="lunac-computer-use__session-dot" aria-hidden="true" />
                <span className="lunac-computer-use__tab-name">{sessionLabel(session)}</span>
                <span
                  className="lunac-computer-use__session-channel"
                  data-channel={resolveChannel(session)}
                  data-testid="computer-use-session-channel"
                >
                  {CHANNEL_LABEL[resolveChannel(session)]}
                </span>
              </button>
              <button
                type="button"
                className="lunac-computer-use__tab-close"
                aria-label={`关闭 ${sessionLabel(session)}`}
                title="关闭标签"
                onClick={() => void closeSession(session.sessionId)}
              >
                <svg
                  width="9"
                  height="9"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.4"
                  strokeLinecap="round"
                  aria-hidden="true"
                >
                  <path d="M5 5l14 14" />
                  <path d="M19 5L5 19" />
                </svg>
              </button>
            </div>
          ))}
          <button
            type="button"
            className="lunac-computer-use__tab-new"
            aria-label="新建标签"
            title="新建标签"
            data-testid="computer-use-tab-new"
            disabled={loading || !source}
            onClick={() => void refresh()}
          >
            <svg
              width="11"
              height="11"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.2"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <path d="M12 5v14" />
              <path d="M5 12h14" />
            </svg>
          </button>
        </div>
      ) : null}

      {active ? (
        <div
          className="lunac-computer-use__skydive-bar"
          data-testid="skydive-status-bar"
          data-mode={takeover ? "takeover" : active.paused ? "paused" : "auto"}
          role="status"
        >
          <span className="lunac-computer-use__skydive-dot" aria-hidden="true" />
          <span className="lunac-computer-use__skydive-label">
            {takeover
              ? "人工接管中 · 键鼠直达窗口"
              : active.paused
                ? "AI 操作已暂停"
                : "AI 自主操作中"}
          </span>
          <button
            type="button"
            className="lunac-computer-use__skydive-stop"
            title="立即暂停 AI 自主操作（Esc 急停）"
            disabled={busy || !source?.control}
            onClick={() => void sendControl({ type: "pause" })}
          >
            Esc 急停
          </button>
        </div>
      ) : null}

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
          value={addressFocus ? address : compactHost(address) || address}
          spellCheck={false}
          placeholder="输入地址后回车"
          onFocus={() => setAddressFocus(true)}
          onBlur={() => setAddressFocus(false)}
          onChange={(event) => setAddress(event.target.value)}
          onKeyDown={(event) => {
            if (event.key !== "Enter") {
              return;
            }
            const target = normalizeAddress(address);
            if (target) {
              navigate("navigate", target);
            }
            (event.currentTarget as HTMLInputElement).blur();
          }}
        />
      </div>

      {error ? <div className="lunac-computer-use__error">{error}</div> : null}

      {!selected ? (
        <div className="lunac-computer-use__empty">
          <div className="lunac-computer-use__empty-text">暂无活动的 Computer Use 会话</div>
        </div>
      ) : (
        <div className="lunac-computer-use__body">
          {channel === "desktop" ? (
            <div
              className="lunac-computer-use__desktop-bar"
              data-testid="computer-use-desktop-bar"
              role="status"
            >
              桌面操控 · 按 Esc 随时急停
            </div>
          ) : null}

          <div
            className="lunac-computer-use__frame"
            data-takeover={takeover ? "true" : "false"}
            data-native={useNativeWeb ? "true" : "false"}
            data-testid="computer-use-frame"
            ref={frameBoxRef}
            tabIndex={takeover && !useNativeWeb ? 0 : -1}
            onClick={(event) => sendPointer("click", event)}
            onDoubleClick={(event) => sendPointer("dblclick", event)}
            onContextMenu={(event) => {
              if (takeover && !useNativeWeb) {
                event.preventDefault();
              }
              sendPointer("contextmenu", event);
            }}
            onWheel={onFrameWheel}
            onKeyDown={onFrameKeyDown}
          >
            {useNativeWeb ? (
              <>
                <Webview
                  ref={webviewRef}
                  className="lunac-computer-use__webview"
                  src={normalizeAddress(url)}
                  partition="persist:lunac-computer-use"
                />
                {!takeover ? (
                  <div className="lunac-computer-use__veil" data-testid="computer-use-veil" />
                ) : null}
              </>
            ) : image ? (
              <img ref={frameImgRef} src={image} alt="Computer Use 截图" draggable={false} />
            ) : (
              <div className="lunac-computer-use__frame-empty">等待截图...</div>
            )}

            {pointerStep ? (
              <div
                className="lunac-computer-use__pointer"
                data-testid="computer-use-pointer"
                style={pointerStyle}
                aria-hidden="true"
              >
                <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true">
                  <path
                    d="M5 3l14 8.4-6.3 1.4L10.6 21z"
                    fill="currentColor"
                    stroke="currentColor"
                    strokeWidth="1.2"
                    strokeLinejoin="round"
                  />
                </svg>
                <span className="lunac-computer-use__pointer-text">{pointerStep.text}</span>
              </div>
            ) : null}

            {capsuleMode !== "idle" ? (
              <div
                className="lunac-computer-use__capsule"
                data-mode={capsuleMode}
                data-testid="computer-use-capsule"
                role="status"
              >
                <span className="lunac-computer-use__capsule-dot" aria-hidden="true" />
                <span className="lunac-computer-use__capsule-label">
                  {capsuleMode === "takeover"
                    ? "手动接管中"
                    : capsuleMode === "paused"
                      ? "已暂停"
                      : "操作中"}
                </span>
                {capsuleMode === "takeover" ? (
                  <button
                    type="button"
                    className="lunac-computer-use__capsule-button"
                    disabled={busy || !source?.control}
                    onClick={() => void sendControl({ action: "release" })}
                  >
                    交还 AI
                  </button>
                ) : (
                  <>
                    <button
                      type="button"
                      className="lunac-computer-use__capsule-button"
                      disabled={busy || !source?.control}
                      onClick={() => void sendControl({ action: paused ? "resume" : "pause" })}
                    >
                      {paused ? "继续" : "暂停"}
                    </button>
                    <button
                      type="button"
                      className="lunac-computer-use__capsule-button"
                      disabled={busy || !source?.control}
                      onClick={() => void sendControl({ action: "takeover" })}
                    >
                      接管
                    </button>
                  </>
                )}
              </div>
            ) : null}
          </div>

          <div className="lunac-computer-use__statusbar" data-open={stepsOpen ? "true" : "false"}>
            <button
              type="button"
              className="lunac-computer-use__statusbar-line"
              aria-expanded={stepsOpen}
              aria-label="查看步骤"
              data-testid="computer-use-steps-toggle"
              onClick={() => setStepsOpen((value) => !value)}
            >
              <span className="lunac-computer-use__statusbar-text">
                {latestStep || "暂无步骤"}
              </span>
              <svg
                width="9"
                height="9"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2.2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M6 15l6-6 6 6" />
              </svg>
            </button>
            {stepsOpen ? (
              <ol className="lunac-computer-use__steps-list">
                {elements.length === 0 ? (
                  <li className="lunac-computer-use__steps-empty">暂无步骤</li>
                ) : (
                  elements.map((element, index) => (
                    <li key={`${element.index ?? index}:${element.selector ?? element.name ?? ""}`}>
                      <span className="lunac-computer-use__step-index">
                        {element.index ?? index + 1}
                      </span>
                      <span className="lunac-computer-use__step-role">
                        {element.role ?? element.tag ?? "element"}
                      </span>
                      <span className="lunac-computer-use__step-name">
                        {element.name || element.selector || ""}
                      </span>
                    </li>
                  ))
                )}
              </ol>
            ) : null}
          </div>
        </div>
      )}
    </section>
  );
}
