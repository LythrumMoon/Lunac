/**
 * Plugin console (EM-20): sidecar status/trust, start/stop, stdio calls, host
 * HTTP calls and the event stream.
 */

import { useState } from "react";

export interface PluginSidecarStatus {
  id: string;
  running: boolean;
  pid?: number;
  port?: number;
  trusted?: boolean;
  message?: string;
}

export interface PluginEvent {
  type: string;
  payload?: unknown;
  at?: number;
}

export interface PluginConsoleWindowProps {
  pluginId: string;
  status?: PluginSidecarStatus;
  events?: PluginEvent[];
  lastCall?: unknown;
  lastHttp?: { status?: number; body?: string };
  onStart?: () => void;
  onStop?: () => void;
  onCall?: (method: string, params: unknown) => void;
  onHttp?: (method: string, path: string, body: string, port: number) => void;
  onClose?: () => void;
}

export function PluginConsoleWindow({
  pluginId,
  status = { id: pluginId, running: false },
  events = [],
  lastCall,
  lastHttp,
  onStart,
  onStop,
  onCall,
  onHttp,
  onClose,
}: PluginConsoleWindowProps) {
  const [method, setMethod] = useState("ping");
  const [params, setParams] = useState("");
  const [httpMethod, setHttpMethod] = useState("GET");
  const [httpPath, setHttpPath] = useState("/health");
  const [httpBody, setHttpBody] = useState("");
  const [httpPort, setHttpPort] = useState(String(status.port ?? ""));

  const call = () => {
    let parsed: unknown = null;
    if (params.trim()) {
      try {
        parsed = JSON.parse(params);
      } catch {
        parsed = { raw: params };
      }
    }
    onCall?.(method.trim(), parsed);
  };

  const http = () => {
    onHttp?.(httpMethod, httpPath, httpBody, Number.parseInt(httpPort, 10) || 0);
  };

  return (
    <section className="lunac-plugin-console" aria-label="插件运行时">
      <header className="lunac-plugin-console__head">
        <span className="lunac-settings-window__title">插件运行时 · {pluginId}</span>
        <span className="lunac-settings-pane__spacer" />
        <span className="lunac-settings-badge" data-running={status.running}>
          {status.running ? "运行中" : "已停止"}
        </span>
        {onClose ? (
          <button type="button" className="lunac-settings-window__close" aria-label="关闭插件运行时" onClick={onClose}>
            ×
          </button>
        ) : null}
      </header>

      <div className="lunac-plugin-console__body">
        <section className="lunac-settings-section">
          <h3>进程</h3>
          <div className="lunac-settings-inline">
            <span className="lunac-settings-row__subtitle">
              pid {status.pid ?? 0} · port {status.port ?? 0} · {status.trusted ? "已信任" : "未信任"}
            </span>
            <span className="lunac-settings-pane__spacer" />
            {status.running ? (
              <button type="button" className="lunac-settings-button" onClick={() => onStop?.()}>
                停止
              </button>
            ) : (
              <button type="button" className="lunac-settings-button" onClick={() => onStart?.()}>
                启动
              </button>
            )}
          </div>
          {status.message ? <div className="lunac-settings-hint">{status.message}</div> : null}
        </section>

        <section className="lunac-settings-section">
          <h3>stdio 调用</h3>
          <div className="lunac-settings-inline">
            <input aria-label="方法" value={method} onChange={(event) => setMethod(event.target.value)} />
            <input
              aria-label="参数 JSON"
              placeholder="{}"
              value={params}
              onChange={(event) => setParams(event.target.value)}
            />
            <button type="button" className="lunac-settings-button" onClick={call}>
              调用
            </button>
          </div>
          {lastCall !== undefined ? (
            <pre className="lunac-plugin-console__result" aria-label="调用结果">
              {JSON.stringify(lastCall, null, 2)}
            </pre>
          ) : null}
        </section>

        <section className="lunac-settings-section">
          <h3>本机 HTTP</h3>
          <div className="lunac-settings-inline">
            <input aria-label="HTTP 方法" value={httpMethod} onChange={(event) => setHttpMethod(event.target.value)} />
            <input aria-label="HTTP 路径" value={httpPath} onChange={(event) => setHttpPath(event.target.value)} />
            <input aria-label="HTTP 端口" value={httpPort} onChange={(event) => setHttpPort(event.target.value)} />
          </div>
          <textarea
            aria-label="HTTP 请求体"
            rows={2}
            value={httpBody}
            onChange={(event) => setHttpBody(event.target.value)}
          />
          <button type="button" className="lunac-settings-button" onClick={http}>
            发送
          </button>
          {lastHttp ? (
            <div className="lunac-settings-row__subtitle">
              {lastHttp.status ?? 0} · {lastHttp.body ?? ""}
            </div>
          ) : null}
        </section>

        <section className="lunac-settings-section">
          <h3>事件</h3>
          <ul className="lunac-plugin-console__events" aria-label="插件事件">
            {events.map((event, index) => (
              <li key={index}>
                <span>{event.type}</span>
                <span>{JSON.stringify(event.payload ?? null)}</span>
              </li>
            ))}
          </ul>
        </section>
      </div>
    </section>
  );
}
