/**
 * OpenCode-style context tab: a 1:1 dual-column metric grid, a context
 * composition stacked bar, one-click compaction actions, and a structured /
 * raw-JSON view switch.
 *
 * Everything is driven by host props with safe fallbacks, so mounting the tab
 * without a daemon still gives a readable (mostly empty) report instead of an
 * error.
 */

import { Fragment, useMemo, useState } from "react";
import { contextComposition } from "../chat/usageTelemetry";

export interface ContextTurnView {
  id?: string;
  role?: "user" | "assistant" | "system" | string;
  summary?: string;
  tokens?: number;
  durationMs?: number;
  /** B4: 该轮的完整用户输入原文（不截断）。 */
  userText?: string;
  /** B4: 该轮的完整助手回复原文（不截断）。 */
  assistantText?: string;
  /** B4: 兜底原文（宿主只有单段文本时使用）。 */
  rawText?: string;
}

export interface ContextTabData {
  sessionId?: string;
  messageCount?: number;
  provider?: string;
  model?: string;
  /** Host routing tier from `system:init`: clean_core / guided_core / desktop_full. */
  toolProfile?: string;
  /** Number of top-level tools advertised by `system:init`. */
  toolCount?: number;
  contextLimit?: number;
  totalTokens?: number;
  usagePercent?: number;
  inputTokens?: number;
  outputTokens?: number;
  reasoningTokens?: number;
  cacheReadTokens?: number;
  cacheCreationTokens?: number;
  /** 0..1 ratio of prompt tokens served from cache. */
  cacheHitRatio?: number;
  estimatedCost?: number;
  /** 本轮总消耗 = input + output + reasoning of the newest turn. */
  turnTotalTokens?: number;
  userMessages?: number;
  assistantMessages?: number;
  createdAt?: string | number;
  lastActiveAt?: string | number;
  /** Structured turns shown in the default view. */
  turns?: readonly ContextTurnView[];
  /** Raw message payloads rendered by the collapsible JSON view. */
  messages?: readonly unknown[];
  /** Context composition buckets. */
  systemPrefixTokens?: number;
  toolSchemaTokens?: number;
  historyTokens?: number;
  toolOutputTokens?: number;
}

export interface ContextTabProps {
  data?: ContextTabData;
  /** B5: 同步或异步都支持；异步完成后按钮才恢复可点。 */
  onCompact?: () => void | Promise<void>;
  onTrimToolOutputs?: () => void;
  onExport?: () => void;
}

function formatNumber(value?: number): string {
  if (value === undefined || !Number.isFinite(value)) {
    return "—";
  }
  return Math.max(0, Math.trunc(value)).toLocaleString("en-US");
}

function formatPercent(value?: number): string {
  if (value === undefined || !Number.isFinite(value)) {
    return "—";
  }
  return `${Math.min(100, Math.max(0, Math.round(value)))}%`;
}

/** Cache hit ratio; the host reports 0..1, an already-scaled value still works. */
function formatCacheRatio(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  const percent = value <= 1 ? value * 100 : value;
  return `${Number(percent.toFixed(1))}%`;
}

function formatCost(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  return `$${value.toFixed(value >= 1 ? 2 : 4)}`;
}

function formatTimestamp(value?: string | number): string {
  if (value === undefined || value === "") {
    return "—";
  }
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return String(value);
  }
  const pad = (part: number) => String(part).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(
    date.getHours(),
  )}:${pad(date.getMinutes())}`;
}

function formatDuration(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  if (value < 1000) {
    return `${Math.round(value)}ms`;
  }
  const seconds = value / 1000;
  if (seconds < 60) {
    return `${seconds.toFixed(1)}s`;
  }
  return `${Math.floor(seconds / 60)}m ${Math.round(seconds % 60)}s`;
}

function roleLabel(role?: string): string {
  if (role === "user") {
    return "用户";
  }
  if (role === "assistant") {
    return "助手";
  }
  if (role === "system") {
    return "系统";
  }
  return role || "消息";
}

/** Host routing tiers as the user-facing names; unknown values stay verbatim. */
const TOOL_PROFILE_LABELS: Record<string, string> = {
  clean_core: "CleanCore",
  guided_core: "GuidedCore",
  desktop_full: "DesktopFull",
};

function formatToolProfile(profile?: string, toolCount?: number): string {
  const key = (profile ?? "").trim();
  if (!key) {
    return "—";
  }
  const label = TOOL_PROFILE_LABELS[key.toLowerCase()] ?? key;
  if (toolCount === undefined || !Number.isFinite(toolCount) || toolCount < 0) {
    return label;
  }
  return `${label} · ${Math.trunc(toolCount)} 工具`;
}

export function ContextTab({ data = {}, onCompact, onTrimToolOutputs, onExport }: ContextTabProps) {
  const [view, setView] = useState<"structured" | "raw">("structured");
  const [exportNote, setExportNote] = useState("");
  const [compacting, setCompacting] = useState(false);
  /** B4: 已展开原文的轮次 key 集合（就地展开，不动其他轮）。 */
  const [openRaw, setOpenRaw] = useState<Record<string, boolean>>({});
  const [copyNote, setCopyNote] = useState<Record<string, string>>({});

  const toggleRaw = (key: string) =>
    setOpenRaw((prev) => ({ ...prev, [key]: !prev[key] }));

  const copyRaw = (key: string, text: string) => {
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) {
      setCopyNote((prev) => ({ ...prev, [key]: "复制失败" }));
      return;
    }
    void clipboard
      .writeText(text)
      .then(() => setCopyNote((prev) => ({ ...prev, [key]: "已复制" })))
      .catch(() => setCopyNote((prev) => ({ ...prev, [key]: "复制失败" })));
  };

  const triggerCompact = async () => {
    if (!onCompact || compacting) {
      return;
    }
    setCompacting(true);
    setExportNote("正在发送上下文压缩请求…");
    try {
      await onCompact();
      setExportNote("已发送上下文压缩请求");
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error ?? "");
      setExportNote(reason ? `压缩请求失败：${reason}` : "压缩请求失败");
    } finally {
      setCompacting(false);
    }
  };

  // The host reports the four buckets; when it only knows the total (an older
  // session restored without composition), split that total rather than leaving
  // the bar stuck at 0 next to a non-zero 词元总数.
  const buckets = useMemo(() => {
    const reported = [
      Math.max(0, Math.trunc(data.systemPrefixTokens ?? 0)),
      Math.max(0, Math.trunc(data.toolSchemaTokens ?? 0)),
      Math.max(0, Math.trunc(data.historyTokens ?? 0)),
      Math.max(0, Math.trunc(data.toolOutputTokens ?? 0)),
    ];
    const reportedTotal = reported.reduce((sum, value) => sum + value, 0);
    if (reportedTotal > 0) {
      return reported;
    }
    const fallback = contextComposition({ contextTokens: data.totalTokens ?? 0 });
    return [
      fallback.systemPrefixTokens,
      fallback.toolSchemaTokens,
      fallback.historyTokens,
      fallback.toolOutputTokens,
    ];
  }, [
    data.systemPrefixTokens,
    data.toolSchemaTokens,
    data.historyTokens,
    data.toolOutputTokens,
    data.totalTokens,
  ]);
  const composition = [
    { kind: "system", label: "系统前缀", tokens: buckets[0] },
    { kind: "tools", label: "工具架构", tokens: buckets[1] },
    { kind: "history", label: "对话历史", tokens: buckets[2] },
    { kind: "outputs", label: "工具输出", tokens: buckets[3] },
  ];
  const compositionTotal = composition.reduce((sum, item) => sum + item.tokens, 0);

  const rawJson = useMemo(() => {
    const payload = data.messages ?? data.turns ?? [];
    try {
      return JSON.stringify(payload, null, 2);
    } catch {
      return "[]";
    }
  }, [data.messages, data.turns]);

  const metrics: ReadonlyArray<[string, string]> = [
    ["会话 ID", data.sessionId || "—"],
    // 消息数 = user + assistant messages. The turn count lives in 结构化轮次.
    [
      "消息数",
      formatNumber(
        data.messageCount ??
          (data.userMessages !== undefined || data.assistantMessages !== undefined
            ? (data.userMessages ?? 0) + (data.assistantMessages ?? 0)
            : undefined),
      ),
    ],
    ["提供商", data.provider || "—"],
    ["模型", data.model || "—"],
    ["路由档位", formatToolProfile(data.toolProfile, data.toolCount)],
    ["上下文限制", formatNumber(data.contextLimit)],
    // 词元总数 is the current CONTEXT-WINDOW occupancy, not the turn's spend.
    ["词元总数", formatNumber(data.totalTokens)],
    ["使用率", formatPercent(data.usagePercent)],
    ["本轮总消耗", formatNumber(data.turnTotalTokens)],
    ["输入", formatNumber(data.inputTokens)],
    ["输出", formatNumber(data.outputTokens)],
    ["推理", formatNumber(data.reasoningTokens)],
    ["缓存读取", formatNumber(data.cacheReadTokens)],
    ["缓存写入", formatNumber(data.cacheCreationTokens)],
    ["缓存命中", formatCacheRatio(data.cacheHitRatio)],
    ["预估费用", formatCost(data.estimatedCost)],
    ["用户消息", formatNumber(data.userMessages)],
    ["助手消息", formatNumber(data.assistantMessages)],
    ["创建时间", formatTimestamp(data.createdAt)],
    ["最后活动", formatTimestamp(data.lastActiveAt)],
  ];

  const exportSession = () => {
    if (onExport) {
      onExport();
      return;
    }
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) {
      setExportNote("暂无可用的导出通道");
      return;
    }
    void clipboard
      .writeText(rawJson)
      .then(() => setExportNote("已复制到剪贴板"))
      .catch(() => setExportNote("导出失败"));
  };

  return (
    <section className="lunac-context-tab" data-testid="context-tab" aria-label="上下文">
      <header className="lunac-context-tab__head">
        <div>
          <div className="lunac-context-tab__title">上下文</div>
          <div className="lunac-context-tab__subtitle">
            {data.sessionId ? `会话 ${data.sessionId}` : "当前会话的上下文占用与构成"}
          </div>
        </div>
        <div className="lunac-context-tab__views" role="group" aria-label="上下文视图">
          <button
            type="button"
            className="lunac-context-tab__view"
            data-active={view === "structured" ? "true" : "false"}
            aria-pressed={view === "structured"}
            onClick={() => setView("structured")}
          >
            结构化
          </button>
          <button
            type="button"
            className="lunac-context-tab__view"
            data-active={view === "raw" ? "true" : "false"}
            aria-pressed={view === "raw"}
            onClick={() => setView("raw")}
          >
            Raw JSON
          </button>
        </div>
      </header>

      <div className="lunac-context-tab__grid" data-testid="context-metric-grid">
        {metrics.map(([label, value]) => (
          <div className="lunac-context-tab__metric" key={label}>
            <span className="lunac-context-tab__metric-label">{label}</span>
            <span className="lunac-context-tab__metric-value" title={value}>
              {value}
            </span>
          </div>
        ))}
      </div>

      <div className="lunac-context-tab__composition" data-testid="context-composition">
        <div className="lunac-context-tab__section-head">
          <span>上下文构成</span>
          <span className="lunac-context-tab__section-meta">
            {formatNumber(compositionTotal)} 词元
          </span>
        </div>        <div className="lunac-context-tab__stack" aria-hidden="true">
          {composition.map((item) => (
            <span
              key={item.kind}
              className="lunac-context-tab__stack-seg"
              data-kind={item.kind}
              style={{
                width: `${compositionTotal > 0 ? (item.tokens / compositionTotal) * 100 : 0}%`,
              }}
            />
          ))}
        </div>
        <div className="lunac-context-tab__legend">
          {composition.map((item) => (
            <span className="lunac-context-tab__legend-item" key={item.kind}>
              <span
                className="lunac-context-tab__legend-dot"
                data-kind={item.kind}
                aria-hidden="true"
              />
              <span>{item.label}</span>
              <span className="lunac-context-tab__legend-value">
                {formatNumber(item.tokens)}
              </span>
            </span>
          ))}
        </div>
      </div>

      <div className="lunac-context-tab__actions" data-testid="context-action-bar">
        <button
          type="button"
          className="lunac-context-tab__action"
          data-testid="context-compact-button"
          disabled={compacting || !onCompact}
          aria-busy={compacting}
          onClick={() => void triggerCompact()}
        >
          {compacting ? "压缩中…" : "触发上下文压缩"}
        </button>
        <button
          type="button"
          className="lunac-context-tab__action"
          onClick={() => onTrimToolOutputs?.()}
        >
          裁剪大工具输出
        </button>
        <button
          type="button"
          className="lunac-context-tab__action lunac-context-tab__action--primary"
          onClick={exportSession}
        >
          导出会话
        </button>
        {exportNote ? (
          <span className="lunac-context-tab__note" role="status">
            {exportNote}
          </span>
        ) : null}
      </div>

      {view === "structured" ? (
        <div className="lunac-context-tab__turns" data-testid="context-turns">
          <div className="lunac-context-tab__section-head">
            <span>结构化轮次</span>
            <span className="lunac-context-tab__section-meta">
              {formatNumber(data.turns?.length ?? 0)} 轮
            </span>
          </div>
          {data.turns && data.turns.length > 0 ? (
            data.turns.map((turn, index) => {
              const key = turn.id ?? `turn-${index}`;
              const rawParts = [
                turn.userText ? { label: "用户", text: turn.userText } : null,
                turn.assistantText ? { label: "助手", text: turn.assistantText } : null,
                turn.rawText ? { label: "原文", text: turn.rawText } : null,
              ].filter(Boolean) as { label: string; text: string }[];
              const rawCopy = rawParts.map((part) => part.text).join("\n\n");
              const expanded = Boolean(openRaw[key]);
              return (
                <Fragment key={key}>
                  <div className="lunac-context-tab__turn" data-testid="context-turn">
                    <span className="lunac-context-tab__turn-role">{roleLabel(turn.role)}</span>
                    <span className="lunac-context-tab__turn-text">
                      {turn.summary || "（无摘要）"}
                    </span>
                    <span className="lunac-context-tab__turn-meta">
                      {formatNumber(turn.tokens)} · {formatDuration(turn.durationMs)}
                    </span>
                  </div>
                  {rawParts.length > 0 ? (
                    <div data-testid="context-turn-raw">
                      <button
                        type="button"
                        className="lunac-context-tab__action"
                        data-testid="context-turn-toggle-raw"
                        aria-expanded={expanded}
                        onClick={() => toggleRaw(key)}
                      >
                        {expanded ? "收起原文" : "查看原文"}
                      </button>
                      {expanded ? (
                        <>
                          <button
                            type="button"
                            className="lunac-context-tab__action"
                            data-testid="context-turn-copy-raw"
                            onClick={() => copyRaw(key, rawCopy)}
                          >
                            复制原文
                          </button>
                          {copyNote[key] ? (
                            <span className="lunac-context-tab__note" role="status">
                              {copyNote[key]}
                            </span>
                          ) : null}
                          <div className="lunac-context-tab__raw">
                            {rawParts.map((part) => (
                              <div key={part.label}>
                                <span className="lunac-context-tab__turn-role">
                                  {part.label}
                                </span>
                                <pre>{part.text}</pre>
                              </div>
                            ))}
                          </div>
                        </>
                      ) : null}
                    </div>
                  ) : null}
                </Fragment>
              );
            })
          ) : (
            <div className="lunac-context-tab__empty">暂无轮次数据</div>
          )}
        </div>
      ) : (
        <details className="lunac-context-tab__raw" data-testid="context-raw-json" open>
          <summary>原始消息 JSON</summary>
          <pre>{rawJson}</pre>
        </details>
      )}
    </section>
  );
}
