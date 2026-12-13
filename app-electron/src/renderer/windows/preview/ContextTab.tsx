/**
 * OpenCode-style context tab: a 1:1 dual-column metric grid, a context
 * composition stacked bar, one-click compaction actions, and a structured /
 * raw-JSON view switch.
 *
 * Everything is driven by host props with safe fallbacks, so mounting the tab
 * without a daemon still gives a readable (mostly empty) report instead of an
 * error.
 */

import { useMemo, useState } from "react";

export interface ContextTurnView {
  id?: string;
  role?: "user" | "assistant" | "system" | string;
  summary?: string;
  tokens?: number;
  durationMs?: number;
}

export interface ContextTabData {
  sessionId?: string;
  messageCount?: number;
  provider?: string;
  model?: string;
  contextLimit?: number;
  totalTokens?: number;
  usagePercent?: number;
  inputTokens?: number;
  outputTokens?: number;
  reasoningTokens?: number;
  cacheReadTokens?: number;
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
  onCompact?: () => void;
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

export function ContextTab({ data = {}, onCompact, onTrimToolOutputs, onExport }: ContextTabProps) {
  const [view, setView] = useState<"structured" | "raw">("structured");
  const [exportNote, setExportNote] = useState("");

  const composition = [
    { kind: "system", label: "系统前缀", tokens: data.systemPrefixTokens ?? 0 },
    { kind: "tools", label: "工具架构", tokens: data.toolSchemaTokens ?? 0 },
    { kind: "history", label: "对话历史", tokens: data.historyTokens ?? 0 },
    { kind: "outputs", label: "工具输出", tokens: data.toolOutputTokens ?? 0 },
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
    ["消息数", formatNumber(data.messageCount)],
    ["提供商", data.provider || "—"],
    ["模型", data.model || "—"],
    ["上下文限制", formatNumber(data.contextLimit)],
    ["词元总数", formatNumber(data.totalTokens)],
    ["使用率", formatPercent(data.usagePercent)],
    ["输入", formatNumber(data.inputTokens)],
    ["输出", formatNumber(data.outputTokens)],
    ["推理", formatNumber(data.reasoningTokens)],
    ["缓存读取", formatNumber(data.cacheReadTokens)],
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
        </div>
        <div className="lunac-context-tab__stack" aria-hidden="true">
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
          onClick={() => onCompact?.()}
        >
          触发上下文压缩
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
            data.turns.map((turn, index) => (
              <div
                className="lunac-context-tab__turn"
                data-testid="context-turn"
                key={turn.id ?? `turn-${index}`}
              >
                <span className="lunac-context-tab__turn-role">{roleLabel(turn.role)}</span>
                <span className="lunac-context-tab__turn-text">
                  {turn.summary || "（无摘要）"}
                </span>
                <span className="lunac-context-tab__turn-meta">
                  {formatNumber(turn.tokens)} · {formatDuration(turn.durationMs)}
                </span>
              </div>
            ))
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
