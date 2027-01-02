/**
 * 流内双轨执行板（In-Stream Dual-Track Runboard）：
 * 取代输入框上方重复的 TaskStatusBar，将「横向分段进度轨 + 聚焦视窗待办」与
 * 「因果树挂接（└─）活体后台进程槽」收归对话流内唯一真相源。
 *
 * 视觉纪律：纯 `--lunac-*` 令牌、0 Emoji、0 硬编码色值、React.memo 隔离计时器重绘。
 */

import { memo, useEffect, useMemo, useState } from "react";
import type { TodoItem } from "./TodoWidgets";
import type { RunningCommandItem } from "../TaskStatusBar";

export interface InStreamRunboardProps {
  todos?: readonly TodoItem[];
  runningCommands?: readonly RunningCommandItem[];
  streaming: boolean;
  onStopCommand?: (toolUseId?: string) => void;
  onOpenTerminal?: () => void;
}

/** 剥离 powershell / cmd 等冗长壳参数，提炼真正干活的核心指令。 */
export function simplifyCommandLabel(raw: string): string {
  const trimmed = raw.trim().replace(/\s+/g, " ");
  if (!trimmed) return "后台命令";
  const stripped = trimmed
    .replace(/^(?:powershell(?:\.exe)?|pwsh(?:\.exe)?)\s+(?:-[a-z]+\s+)*?(?:-c(?:ommand)?\s+)?/i, "")
    .replace(/^cmd(?:\.exe)?\s+\/c\s+/i, "")
    .replace(/^["']|["']$/g, "")
    .trim();
  return stripped || trimmed;
}

function formatElapsed(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const min = Math.floor(totalSec / 60);
  const sec = totalSec % 60;
  return min > 0 ? `${min}:${String(sec).padStart(2, "0")}` : `0:${String(sec).padStart(2, "0")}`;
}

/** 独立计时器进程槽：只在自身每秒刷新一次，与输入框打字零级联重绘。 */
const LiveProcessSlot = memo(function LiveProcessSlot({
  cmd,
  onStop,
  onOpenTerminal,
}: {
  cmd: RunningCommandItem;
  onStop?: (toolUseId?: string) => void;
  onOpenTerminal?: () => void;
}) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);

  const label = useMemo(() => simplifyCommandLabel(cmd.label), [cmd.label]);
  const elapsed = formatElapsed(now - (cmd.startedAt || now));

  return (
    <div className="lunac-runboard__proc" data-testid="runboard-process-slot">
      <div className="lunac-runboard__proc-row">
        <span className="lunac-runboard__proc-branch" aria-hidden="true">└─</span>
        <span className="lunac-runboard__proc-dot" aria-hidden="true" />
        <code className="lunac-runboard__proc-cmd" title={cmd.label}>
          {label}
        </code>
        <span className="lunac-runboard__proc-time">{elapsed}</span>
        {onOpenTerminal ? (
          <button
            type="button"
            className="lunac-runboard__proc-btn"
            aria-label="打开终端查看完整输出"
            title="打开终端"
            onClick={onOpenTerminal}
          >
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <polyline points="4 17 10 11 4 5" />
              <line x1="12" y1="19" x2="20" y2="19" />
            </svg>
          </button>
        ) : null}
        {onStop ? (
          <button
            type="button"
            className="lunac-runboard__proc-btn lunac-runboard__proc-btn--stop"
            aria-label={`停止命令 ${label}`}
            title="停止该后台命令"
            onClick={() => onStop(cmd.id)}
          >
            <svg width="12" height="12" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
              <rect x="6" y="6" width="12" height="12" rx="2" />
            </svg>
          </button>
        ) : null}
      </div>
    </div>
  );
});

export const InStreamRunboard = memo(function InStreamRunboard({
  todos = [],
  runningCommands = [],
  streaming,
  onStopCommand,
  onOpenTerminal,
}: InStreamRunboardProps) {
  const [expanded, setExpanded] = useState(false);

  const hasTodos = todos.length > 0;
  const hasProcs = runningCommands.length > 0;
  if (!hasTodos && !hasProcs) {
    return null;
  }

  const doneCount = todos.filter((t) => t.status === "completed").length;
  const activeIdx = todos.findIndex((t) => t.status === "in_progress");
  const focusIdx = activeIdx >= 0 ? activeIdx : Math.min(doneCount, Math.max(0, todos.length - 1));
  const activeTodo = todos[focusIdx];
  const allDone = hasTodos && doneCount === todos.length && !streaming && !hasProcs;

  // 聚焦视窗：运行时默认只展示「前 1 步 + 当前步 + 后 1 步」，避免长清单刷屏。
  const visibleIndices: number[] = [];
  if (expanded) {
    for (let i = 0; i < todos.length; i++) visibleIndices.push(i);
  } else if (!allDone && hasTodos) {
    const start = Math.max(0, focusIdx - 1);
    const end = Math.min(todos.length - 1, focusIdx + 1);
    for (let i = start; i <= end; i++) visibleIndices.push(i);
  }

  const planSummary = todos.find((t) => t.summary)?.summary;
  const completedIds = useMemo(
    () => new Set(todos.filter((t) => t.status === "completed" && t.id).map((t) => t.id!)),
    [todos],
  );
  const headerTitle = hasTodos
    ? planSummary ||
      (activeTodo
        ? activeTodo.activeForm || activeTodo.content
        : `${doneCount}/${todos.length} 已完成`)
    : `${runningCommands.length} 个后台命令运行中`;

  return (
    <section
      className="lunac-runboard"
      data-testid="in-stream-runboard"
      data-streaming={streaming ? "true" : "false"}
      data-collapsed={allDone && !expanded ? "true" : "false"}
      aria-label="流内执行板"
    >
      <header className="lunac-runboard__head">
        {hasTodos ? (
          <div className="lunac-runboard__track" aria-hidden="true">
            {todos.map((item, idx) => (
              <span
                key={`${idx}-${item.content.slice(0, 12)}`}
                className="lunac-runboard__seg"
                data-status={item.status}
                title={`${idx + 1}. ${item.content}`}
              />
            ))}
          </div>
        ) : null}
        {hasTodos ? (
          <span className="lunac-runboard__count">
            {doneCount}/{todos.length}
          </span>
        ) : null}
        <span className="lunac-runboard__headline" title={headerTitle}>
          {headerTitle}
        </span>
        {hasTodos ? (
          <button
            type="button"
            className="lunac-runboard__toggle"
            onClick={() => setExpanded((v) => !v)}
            aria-expanded={expanded}
          >
            {expanded ? "收起" : `展开 (${todos.length})`}
          </button>
        ) : null}
      </header>

      {visibleIndices.length > 0 ? (
        <ul className="lunac-runboard__steps">
          {visibleIndices.map((idx) => {
            const item = todos[idx];
            const isFocus = idx === focusIdx && streaming;
            return (
              <li
                key={`${idx}-${item.content}`}
                className="lunac-runboard__step"
                data-status={item.status}
                data-focus={isFocus ? "true" : "false"}
              >
                <div className="lunac-runboard__step-row">
                  <span className="lunac-runboard__step-bar" aria-hidden="true" />
                  <span className="lunac-runboard__step-index">{idx + 1}.</span>
                  <span className="lunac-runboard__step-text">
                    {item.status === "in_progress" && item.activeForm ? item.activeForm : item.content}
                    {item.priority === "high" && item.status !== "completed" ? (
                      <span className="lunac-runboard__prio-tag">高优</span>
                    ) : null}
                    {item.blockedBy && item.blockedBy.some((dep) => !completedIds.has(dep)) ? (
                      <span className="lunac-runboard__blocked-tag">
                        待前置 {item.blockedBy.filter((dep) => !completedIds.has(dep)).join(",")}
                      </span>
                    ) : null}
                  </span>
                  <span className="lunac-runboard__step-badge">
                    {item.status === "completed"
                      ? "已完成"
                      : item.status === "in_progress"
                        ? "进行中"
                        : item.blockedBy && item.blockedBy.some((dep) => !completedIds.has(dep))
                          ? "等待前置"
                          : "待执行"}
                  </span>
                </div>
                {item.note ? (
                  <div className="lunac-runboard__step-note">{item.note}</div>
                ) : null}
                {isFocus && hasProcs ? (
                  <div className="lunac-runboard__proc-group">
                    {runningCommands.map((cmd) => (
                      <LiveProcessSlot
                        key={cmd.id || cmd.label}
                        cmd={cmd}
                        onStop={onStopCommand}
                        onOpenTerminal={onOpenTerminal}
                      />
                    ))}
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
      ) : null}

      {hasProcs && (!hasTodos || visibleIndices.every((idx) => idx !== focusIdx || !streaming)) ? (
        <div className="lunac-runboard__proc-group lunac-runboard__proc-group--root">
          {runningCommands.map((cmd) => (
            <LiveProcessSlot
              key={cmd.id || cmd.label}
              cmd={cmd}
              onStop={onStopCommand}
              onOpenTerminal={onOpenTerminal}
            />
          ))}
        </div>
      ) : null}
    </section>
  );
});
