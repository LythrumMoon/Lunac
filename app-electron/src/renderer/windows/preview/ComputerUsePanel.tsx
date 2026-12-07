/**
 * Computer Use Tool Session panel.
 *
 * Reads the daemon's read-only view of `temp/lunac-cu/<session>/latest.json`
 * (status, URL, numbered elements, screenshot) and can pause, take over or
 * close the agent session through the same control queue the Flutter preview
 * used. No local desktop connection is opened by the renderer.
 */

import { useCallback, useEffect, useState } from "react";

export interface ComputerUseElement {
  index?: number;
  role?: string;
  name?: string;
  tag?: string;
  selector?: string;
}

export interface ComputerUseSession {
  sessionId: string;
  title?: string;
  status?: string;
  url?: string;
  updatedAtMs?: number;
  paused?: boolean;
  takeover?: boolean;
  framePath?: string;
  elements?: ComputerUseElement[];
  error?: string;
}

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
  }, [selected, source]);

  const sendControl = async (action: Record<string, unknown>) => {
    if (!source?.control || !selected) {
      return;
    }
    setBusy(true);
    try {
      await source.control(selected, action);
      await refresh();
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

      {sessions.length > 0 ? (
        <div className="lunac-computer-use__sessions" role="tablist" aria-label="Computer Use 会话">
          {sessions.map((session) => (
            <button
              key={session.sessionId}
              type="button"
              role="tab"
              aria-selected={session.sessionId === selected}
              className="lunac-computer-use__session"
              data-active={session.sessionId === selected ? "true" : "false"}
              title={sessionLabel(session)}
              onClick={() => setSelected(session.sessionId)}
            >
              <span className="lunac-computer-use__session-dot" aria-hidden="true" />
              <span className="lunac-computer-use__session-name">{sessionLabel(session)}</span>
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
            </div>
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

          <div className="lunac-computer-use__frame">
            {image ? (
              <img src={image} alt="Computer Use 截图" />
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
