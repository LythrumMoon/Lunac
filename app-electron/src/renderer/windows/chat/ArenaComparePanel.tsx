/**
 * Arena Split Mode (双模型同题对照): sends the same prompt concurrently to two
 * saved models via isolated daemon agent slots (`arena-a` / `arena-b`), streams
 * both answers side-by-side, and lets the user adopt the preferred answer to
 * continue in the main conversation.
 *
 * Strictly linear SVG icons, zero Emoji, zero native `<select>`.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { ChatMarkdown } from "./ChatMarkdown";

export interface ArenaModelOption {
  id: string;
  name: string;
  model: string;
  provider?: string;
}

export interface ArenaComparePanelProps {
  models: readonly ArenaModelOption[];
  defaultModelAId?: string;
  defaultModelBId?: string;
  initialPrompt?: string;
  onAdopt?: (payload: { prompt: string; answer: string; modelId: string; modelLabel: string }) => void;
  onClose: () => void;
}

interface LaneState {
  modelId: string;
  text: string;
  running: boolean;
  error: string;
  elapsedMs: number;
}

async function daemonFetch(path: string, body?: unknown): Promise<Response | null> {
  const handshake = await window.lunac?.getDaemon?.();
  if (!handshake?.port) return null;
  return fetch(`http://127.0.0.1:${handshake.port}${path}`, {
    method: body !== undefined ? "POST" : "GET",
    headers: {
      "Content-Type": "application/json",
      ...(handshake.token ? { Authorization: `Bearer ${handshake.token}` } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
}

function ModelPicker({
  label,
  models,
  value,
  disabled,
  onChange,
}: {
  label: string;
  models: readonly ArenaModelOption[];
  value: string;
  disabled?: boolean;
  onChange: (id: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const current = models.find((m) => m.id === value) ?? models[0];
  return (
    <div className="lunac-arena__picker">
      <button
        type="button"
        className="lunac-arena__picker-btn"
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled || models.length === 0}
        onClick={() => setOpen((o) => !o)}
      >
        <span className="lunac-arena__picker-name">
          {current ? current.name || current.model : "暂无模型"}
        </span>
        <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M6 9l6 6l6-6" />
        </svg>
      </button>
      {open ? (
        <div className="lunac-arena__picker-menu" role="listbox" aria-label={label}>
          {models.map((item) => (
            <button
              key={item.id}
              type="button"
              role="option"
              aria-selected={item.id === value}
              className="lunac-arena__picker-opt"
              data-active={item.id === value ? "true" : "false"}
              onClick={() => {
                onChange(item.id);
                setOpen(false);
              }}
            >
              <span>{item.name || item.model}</span>
              <span className="lunac-arena__picker-sub">{item.model}</span>
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

export function ArenaComparePanel({
  models,
  defaultModelAId,
  defaultModelBId,
  initialPrompt = "",
  onAdopt,
  onClose,
}: ArenaComparePanelProps) {
  const firstId = defaultModelAId || models[0]?.id || "";
  const secondId =
    defaultModelBId ||
    models.find((m) => m.id !== firstId)?.id ||
    firstId;

  const [prompt, setPrompt] = useState(initialPrompt);
  const [lastPrompt, setLastPrompt] = useState("");
  const [laneA, setLaneA] = useState<LaneState>({
    modelId: firstId,
    text: "",
    running: false,
    error: "",
    elapsedMs: 0,
  });
  const [laneB, setLaneB] = useState<LaneState>({
    modelId: secondId,
    text: "",
    running: false,
    error: "",
    elapsedMs: 0,
  });

  const socketsRef = useRef<WebSocket[]>([]);
  /** 两条回答同步滚动（轻量开关，默认开）。 */
  const [syncScroll, setSyncScroll] = useState(true);
  /** 两个 lane-body 的滚动容器，用来按比例同步。 */
  const laneBodyRefs = useRef<Record<"A" | "B", HTMLDivElement | null>>({ A: null, B: null });
  /** 正在被「同步」写入的那一侧不再回调，避免互相打架。 */
  const syncLockRef = useRef(false);

  /** 同步滚动：按滚动进度（0..1）把另一侧拉到同一比例。 */
  const onLaneScroll = (source: "A" | "B") => {
    if (!syncScroll || syncLockRef.current) {
      return;
    }
    const from = laneBodyRefs.current[source];
    const to = laneBodyRefs.current[source === "A" ? "B" : "A"];
    if (!from || !to) {
      return;
    }
    const fromMax = from.scrollHeight - from.clientHeight;
    const toMax = to.scrollHeight - to.clientHeight;
    if (fromMax <= 0 || toMax <= 0) {
      return;
    }
    syncLockRef.current = true;
    to.scrollTop = (from.scrollTop / fromMax) * toMax;
    window.requestAnimationFrame(() => {
      syncLockRef.current = false;
    });
  };

  const stopAll = useCallback(() => {
    for (const ws of socketsRef.current) {
      try {
        ws.close();
      } catch {
        // Ignore close errors.
      }
    }
    socketsRef.current = [];
    void daemonFetch("/api/agent/arena-a/stop", {}).catch(() => undefined);
    void daemonFetch("/api/agent/arena-b/stop", {}).catch(() => undefined);
    setLaneA((prev) => ({ ...prev, running: false }));
    setLaneB((prev) => ({ ...prev, running: false }));
  }, []);

  useEffect(() => () => stopAll(), [stopAll]);

  const runSlot = useCallback(
    async (
      slot: "arena-a" | "arena-b",
      modelId: string,
      question: string,
      setLane: React.Dispatch<React.SetStateAction<LaneState>>,
    ) => {
      const startedAt = Date.now();
      const target = models.find((m) => m.id === modelId);
      setLane((prev) => ({
        ...prev,
        text: "",
        running: true,
        error: "",
        elapsedMs: 0,
      }));
      try {
        const handshake = await window.lunac?.getDaemon?.();
        if (!handshake?.port) {
          setLane((prev) => ({
            ...prev,
            running: false,
            error: "后端服务未连接，无法发起对照",
          }));
          return;
        }
        const ws = new WebSocket(
          `ws://127.0.0.1:${handshake.port}/ws/agent/${slot}?token=${encodeURIComponent(handshake.token ?? "")}`,
        );
        socketsRef.current.push(ws);
        ws.onmessage = (event) => {
          try {
            const payload = JSON.parse(String(event.data)) as Record<string, unknown>;
            const type = String(payload.type ?? "");
            if (type === "text_delta" && typeof payload.delta === "string") {
              setLane((prev) => ({
                ...prev,
                text: prev.text + payload.delta,
                elapsedMs: Date.now() - startedAt,
              }));
            } else if (type === "assistant" && typeof payload.text === "string") {
              setLane((prev) => ({
                ...prev,
                text: payload.text as string,
                elapsedMs: Date.now() - startedAt,
              }));
            } else if (type === "result" || type === "turn_end") {
              setLane((prev) => ({
                ...prev,
                running: false,
                elapsedMs: Date.now() - startedAt,
              }));
              ws.close();
            } else if (type === "error") {
              setLane((prev) => ({
                ...prev,
                running: false,
                error: String(payload.message ?? payload.error ?? "模型返回错误"),
                elapsedMs: Date.now() - startedAt,
              }));
              ws.close();
            }
          } catch {
            // Ignore malformed non-JSON frames.
          }
        };
        ws.onerror = () => {
          setLane((prev) => ({
            ...prev,
            running: false,
            error: prev.error || "流式通道连接失败",
          }));
        };

        await daemonFetch(`/api/agent/${slot}/start`, {
          model: target?.model,
          provider: target?.provider,
          modelId: target?.id,
        });
        await daemonFetch(`/api/agent/${slot}/send`, {
          prompt: question,
        });
      } catch (err) {
        setLane((prev) => ({
          ...prev,
          running: false,
          error: err instanceof Error ? err.message : "请求发送失败",
        }));
      }
    },
    [models],
  );

  const handleRun = () => {
    const q = prompt.trim();
    if (!q) return;
    stopAll();
    setLastPrompt(q);
    void runSlot("arena-a", laneA.modelId, q, setLaneA);
    void runSlot("arena-b", laneB.modelId, q, setLaneB);
  };

  const busy = laneA.running || laneB.running;

  const adoptLane = (lane: LaneState) => {
    const target = models.find((m) => m.id === lane.modelId);
    onAdopt?.({
      prompt: lastPrompt || prompt.trim(),
      answer: lane.text,
      modelId: lane.modelId,
      modelLabel: target?.name || target?.model || "模型",
    });
    onClose();
  };

  return (
    <section className="lunac-arena" data-testid="arena-compare-panel" aria-label="双模型同题对照">
      <header className="lunac-arena__head">
        <span className="lunac-arena__title">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <rect x="3" y="4" width="7" height="16" rx="1.5" />
            <rect x="14" y="4" width="7" height="16" rx="1.5" />
          </svg>
          <span>双模型同题对照（Arena Split）</span>
        </span>
        <span className="lunac-arena__spacer" />
        <button
          type="button"
          className="lunac-arena-toggle-btn"
          data-testid="arena-sync-scroll"
          data-active={syncScroll ? "true" : "false"}
          aria-pressed={syncScroll}
          title={syncScroll ? "关闭同步滚动" : "开启同步滚动"}
          onClick={() => setSyncScroll((on) => !on)}
        >
          同步滚动
        </button>
        <button type="button" className="lunac-arena__close" aria-label="退出对照模式" onClick={onClose}>
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
            <path d="M6 6l12 12M18 6l-12 12" />
          </svg>
        </button>
      </header>

      <div className="lunac-arena__lanes">
        {[
          { key: "A", lane: laneA, setLane: setLaneA },
          { key: "B", lane: laneB, setLane: setLaneB },
        ].map(({ key, lane, setLane }) => (
          <div key={key} className="lunac-arena__lane" data-testid={`arena-lane-${key.toLowerCase()}`}>
            <div className="lunac-arena__lane-head">
              <span className="lunac-arena__lane-tag">模型 {key}</span>
              <ModelPicker
                label={`选择模型 ${key}`}
                models={models}
                value={lane.modelId}
                disabled={busy}
                onChange={(id) => setLane((prev) => ({ ...prev, modelId: id }))}
              />
              <span className="lunac-arena__lane-time">
                {lane.running
                  ? "流式生成中…"
                  : lane.elapsedMs > 0
                    ? `${(lane.elapsedMs / 1000).toFixed(1)}s`
                    : ""}
              </span>
            </div>
            <div
              className="lunac-arena__lane-body"
              ref={(el) => {
                laneBodyRefs.current[key === "A" ? "A" : "B"] = el;
              }}
              onScroll={() => onLaneScroll(key === "A" ? "A" : "B")}
            >
              {lane.error ? (
                <div className="lunac-arena__error">{lane.error}</div>
              ) : lane.text ? (
                <ChatMarkdown text={lane.text} />
              ) : (
                <div className="lunac-arena__placeholder">
                  {lane.running ? "正在等待首字响应…" : "输入问题并点击「并发对照」查看回答"}
                </div>
              )}
            </div>
            <div className="lunac-arena__lane-foot">
              <button
                type="button"
                className="lunac-arena__adopt-btn"
                disabled={!lane.text || lane.running}
                onClick={() => adoptLane(lane)}
              >
                采用模型 {key} 回答并继续
              </button>
            </div>
          </div>
        ))}
      </div>

      {/* 底部输入条右留白 52px：右下角悬浮下载按钮不得盖住「并发对照」按钮。 */}
      <div className="lunac-arena__composer" style={{ paddingRight: 52 }}>
        <input
          type="text"
          className="lunac-arena__input"
          aria-label="双模型对照提问"
          placeholder="输入同一个问题，并发对比两个模型的回答质量…"
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !busy) {
              e.preventDefault();
              handleRun();
            }
          }}
        />
        {busy ? (
          <button type="button" className="lunac-arena__run-btn" data-variant="stop" onClick={stopAll}>
            停止
          </button>
        ) : (
          <button
            type="button"
            className="lunac-arena__run-btn"
            disabled={!prompt.trim() || models.length === 0}
            onClick={handleRun}
          >
            并发对照
          </button>
        )}
      </div>
    </section>
  );
}
