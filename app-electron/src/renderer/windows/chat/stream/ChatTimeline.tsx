import { memo, useEffect, useMemo, useRef, useState } from "react";
import { sortTimelineSteps, type TimelineActionStep, type TimelineFileChangeStep, type TimelineStep, type TurnTerminalReason } from "../../../stores/chatStore";
import { type CoreModeEffective } from "../ChatInputCard";
import { EDIT_TOOLS, RUN_TOOLS, cleanTarget, formatActionSummary, type ChatAction } from "./agentEventParsing";
import { isSubstantialRichNote } from "./answerStream";
import { type CardTarget } from "./cardTarget";
import { formatActionIntent } from "./codeHighlight";
import { formatElapsed } from "./formatters";
import { CodeView, CommandLine } from "./codeBlocks";
import { TimelineStepNoteRow, TimelineThinkingPill } from "./thinkingRows";
import { attachmentFileName } from "./turnAttachments";
import { ChangedFileGlyph, TurnChangedFilesCompact } from "./turnSummary";

/** Read the structured tool input kept in `ChatAction.raw` (JSON). */
function actionInput(action: ChatAction): Record<string, unknown> {
  if (!action.raw) {
    return {};
  }
  try {
    const parsed = JSON.parse(action.raw) as unknown;
    return parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

function inputString(record: Record<string, unknown>, keys: readonly string[]): string {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }
  return "";
}

function inputNumber(record: Record<string, unknown>, keys: readonly string[]): number | undefined {
  for (const key of keys) {
    const value = Number(record[key]);
    if (Number.isFinite(value) && value > 0) {
      return value;
    }
  }
  return undefined;
}

/**
 * Compress a shell command into a short, readable row title. Common read /
 * search / verify commands keep their intent; everything else keeps its head
 * and tail so the line never grows into a 200-character wall of script.
 */
export function summarizeTimelineCommand(command: string): string {
  const flat = command.replace(/\s+/g, " ").trim();
  if (!flat) {
    return "";
  }
  const lower = flat.toLowerCase();
  if (lower.includes("select-string")) {
    const match = flat.match(/-Pattern\s+(?:"([^"]+)"|'([^']+)'|([^\s|;]+))/i);
    const pattern = match ? match[1] || match[2] || match[3] : "";
    return pattern ? `搜索 ${cleanTarget(pattern, 48)}` : "检索文本";
  }
  if (lower.startsWith("get-content") || /(?:^|\s)(?:cat|type)\s/i.test(flat)) {
    const match =
      flat.match(/get-content\s+(?:-[A-Za-z]+\s+)*([^\s|;]+)/i) ??
      flat.match(/(?:cat|type)\s+([^\s|;]+)/i);
    const path = match?.[1]?.replace(/^["']|["']$/g, "") ?? "";
    return path ? `读取 ${attachmentFileName(path)}` : "读取文件";
  }
  if (/\b(?:vitest|jest|pytest)\b/.test(lower) || /\bnpm\s+(?:run\s+)?test\b/.test(lower)) {
    return "运行测试";
  }
  if (/\bcargo\s+test\b/.test(lower)) {
    return "运行 cargo test";
  }
  if (/\b(?:tsc|typecheck|type-check)\b/.test(lower) || /\bnpm\s+run\s+typecheck\b/.test(lower)) {
    return "类型检查";
  }
  if (/\bbuild\b/.test(lower)) {
    return "构建项目";
  }
  if (/\b(?:lint|eslint)\b/.test(lower)) {
    return "检查代码规范";
  }
  return cleanTarget(flat, 72);
}

/**
 * One high-readability row title for layer three. `Read` keeps the file name
 * plus its line span, `Grep` / `Glob` keep the query, and commands fall back to
 * `summarizeTimelineCommand`.
 */
export function timelineActionTitle(action: ChatAction): string {
  const tool = (action.tool ?? "").toLowerCase();
  const input = actionInput(action);
  if (tool === "read") {
    const path =
      inputString(input, ["file_path", "filePath", "path"]) || action.target || "";
    const name = path ? attachmentFileName(path) : "文件";
    const start = inputNumber(input, ["offset", "start_line", "startLine", "line"]);
    const limit = inputNumber(input, ["limit", "count", "lines"]);
    if (start !== undefined) {
      const end = limit !== undefined ? start + limit - 1 : undefined;
      return `${name} #L${start}${end !== undefined ? `-${end}` : ""}`;
    }
    return name;
  }
  if (tool === "grep" || tool === "search") {
    const pattern =
      inputString(input, ["pattern", "query", "regex"]) || action.target || "内容";
    const path = inputString(input, ["path", "file_path", "glob"]);
    const scope = path ? ` · ${attachmentFileName(path)}` : "";
    return `搜索 ${cleanTarget(pattern, 48)}${scope}`;
  }
  if (tool === "glob") {
    const pattern = inputString(input, ["pattern", "glob", "query"]) || action.target;
    return pattern ? `匹配 ${cleanTarget(pattern, 56)}` : "匹配文件";
  }
  if (action.kind === "run") {
    const command = action.command || action.target;
    return summarizeTimelineCommand(command) || "运行命令";
  }
  if (action.kind === "edit") {
    const path =
      inputString(input, ["file_path", "filePath", "path"]) || action.diffPath || action.target;
    const name = path ? attachmentFileName(path) : "文件";
    const counts =
      action.additions !== undefined || action.deletions !== undefined
        ? ` (+${Math.max(0, action.additions ?? 0)}/-${Math.max(0, action.deletions ?? 0)})`
        : "";
    return `修改 ${name}${counts}`;
  }
  return formatActionSummary(action);
}

export type TimelineGroupKind = "explore" | "edit" | "verify" | "think";

export interface TimelineGroup {
  id: string;
  kind: TimelineGroupKind;
  title: string;
  steps: TimelineStep[];
  failedCount: number;
}

export const TIMELINE_GROUP_TITLES: Record<TimelineGroupKind, string> = {
  explore: "探索代码、运行命令",
  edit: "修改文件",
  verify: "验证与构建",
  think: "思考过程",
};

/** Commands that mean "verify / build" instead of plain exploration. */
const VERIFY_COMMAND_PATTERN =
  /\b(?:test|tests|vitest|jest|pytest|cargo|tsc|typecheck|type-check|build|lint|eslint)\b/i;

function groupKindForAction(action: ChatAction): TimelineGroupKind {
  const tool = (action.tool ?? "").toLowerCase();
  if (EDIT_TOOLS.has(tool) || action.kind === "edit") {
    return "edit";
  }
  if (tool.includes("read") || tool.includes("grep") || tool.includes("glob")) {
    return "explore";
  }
  if (action.kind === "think") {
    return "think";
  }
  if (action.kind === "run" || RUN_TOOLS.has(tool)) {
    return VERIFY_COMMAND_PATTERN.test(`${action.command ?? ""} ${action.target ?? ""}`)
      ? "verify"
      : "explore";
  }
  return "explore";
}

function groupKindForStep(step: TimelineStep): TimelineGroupKind {
  if (step.kind === "thinking" || step.kind === "step_note") {
    return "think";
  }
  if (step.kind === "file_change") {
    return "edit";
  }
  return groupKindForAction(step.action);
}

function nextConcreteGroupKind(
  steps: readonly TimelineStep[],
  from: number,
): TimelineGroupKind | null {
  for (let index = from; index < steps.length; index += 1) {
    const step = steps[index];
    if (step.kind === "thinking" || step.kind === "step_note") {
      continue;
    }
    return groupKindForStep(step);
  }
  return null;
}

/**
 * Deterministically cluster continuous steps into readable intent groups.
 * A short thinking burst sandwiched between two steps of the same group stays
 * inside that group instead of shattering it; narration (`step_note`) always
 * belongs to the step it introduces.
 */
/** Batch C: a thinking burst this short is noise between two probes. */
const SHORT_THINKING_MAX_CHARS = 200;

const SHORT_THINKING_MAX_DURATION_MS = 2_000;

function isShortThinkingStep(step: TimelineStep): boolean {
  if (step.kind !== "thinking") {
    return false;
  }
  if (step.text.trim().length > SHORT_THINKING_MAX_CHARS) {
    return false;
  }
  return (step.durationMs ?? 0) <= SHORT_THINKING_MAX_DURATION_MS;
}

/**
 * Batch C: consecutive short thinking bursts fold into ONE pill. Content is
 * concatenated (never dropped) and durations summed, so the process stream
 * stops shattering into one fold row per probe.
 */
export function coalesceConsecutiveThinking(
  steps: readonly TimelineStep[],
): TimelineStep[] {
  const merged: TimelineStep[] = [];
  for (const step of steps) {
    const previous = merged[merged.length - 1];
    if (
      previous &&
      previous.kind === "thinking" &&
      step.kind === "thinking" &&
      isShortThinkingStep(previous) &&
      isShortThinkingStep(step)
    ) {
      const texts = [previous.text.trim(), step.text.trim()].filter(Boolean);
      const durationMs =
        previous.durationMs === undefined && step.durationMs === undefined
          ? undefined
          : (previous.durationMs ?? 0) + (step.durationMs ?? 0);
      merged[merged.length - 1] = {
        ...previous,
        text: texts.join("\n\n"),
        durationMs,
      };
      continue;
    }
    merged.push(step);
  }
  return merged;
}

export function groupTimelineSteps(steps: readonly TimelineStep[]): TimelineGroup[] {
  const ordered = coalesceConsecutiveThinking(sortTimelineSteps(steps));
  const groups: TimelineGroup[] = [];
  let current: TimelineGroup | null = null;

  const append = (kind: TimelineGroupKind, step: TimelineStep) => {
    if (!current || current.kind !== kind) {
      current = {
        id: `${kind}-${step.seq}`,
        kind,
        title: TIMELINE_GROUP_TITLES[kind],
        steps: [],
        failedCount: 0,
      };
      groups.push(current);
    }
    current.steps.push(step);
  };

  ordered.forEach((step, index) => {
    if (step.kind === "step_note" && current) {
      current.steps.push(step);
      return;
    }
    if (step.kind === "thinking" && current) {
      const nextKind = nextConcreteGroupKind(ordered, index + 1);
      if (nextKind === current.kind) {
        current.steps.push(step);
        return;
      }
    }
    append(groupKindForStep(step), step);
  });

  for (const group of groups) {
    group.failedCount = group.steps.filter(
      (step) =>
        step.kind === "action" &&
        (step.action.status === "error" || Boolean(step.action.isError)),
    ).length;
  }
  return groups;
}

/** One command / tool block with a concise first line and a full-body fold. */
export const TimelineActionRow = memo(function TimelineActionRow({
  step,
  onOpenDiff,
  onOpenCard,
}: {
  step: TimelineActionStep;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
}) {
  const [open, setOpen] = useState(false);
function microOutputPreview(output: string | undefined, isError?: boolean): string {
  if (!output) return "";
  const lines = output
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0);
  if (lines.length === 0) return "";
  // 报错直接展示首行；短输出（<= 2 行且总长 <= 140 字）或单行关键回执内联微预览。
  if (isError) {
    return lines[0].slice(0, 120);
  }
  const joined = lines.slice(0, 2).join(" · ");
  if (lines.length <= 2 && joined.length <= 140) {
    return joined;
  }
  return lines[lines.length - 1].slice(0, 110);
}

  const action = step.action;
  const title = timelineActionTitle(action);
  const microPreview = !open ? microOutputPreview(action.output, action.isError) : "";
  return (
    <div
      className="lunac-chat-timeline__action"
      data-testid="timeline-action"
      data-seq={step.seq}
    >
      <div
        className="lunac-chat-timeline__line"
        data-kind={action.kind}
        data-status={action.status ?? "done"}
        data-open={open ? "true" : "false"}
      >
        <button
          type="button"
          className="lunac-chat-timeline__line-head"
          aria-expanded={open}
          aria-label={`${title}${open ? "，收起" : "，展开"}`}
          onClick={() => setOpen((value) => !value)}
        >
          <span className="lunac-chat-timeline__line-dot" aria-hidden="true" />
          <span className="lunac-chat-timeline__line-text">{title}</span>
          {action.status === "running" ? (
            <span className="lunac-chat-timeline__line-state">执行中</span>
          ) : action.status === "error" ? (
            <span className="lunac-chat-timeline__line-state" data-error="true">
              失败
            </span>
          ) : null}
          <svg
            className="lunac-chat-timeline__line-chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M9 6l6 6l-6 6" />
          </svg>
        </button>
        {microPreview ? (
          <div
            className="lunac-chat-timeline__micro-preview"
            data-error={action.isError ? "true" : "false"}
            title={microPreview}
            onClick={() => setOpen(true)}
          >
            <span aria-hidden="true">›</span>
            <span>{microPreview}</span>
          </div>
        ) : null}
        {open ? (
          <div className="lunac-chat-timeline__line-body">
            <span
              className="lunac-code-view__intent"
              data-testid={`timeline-intent-${action.id}`}
            >
              {formatActionIntent(action)}
            </span>
            {action.command ? (
              <CommandLine
                command={action.command}
                className="lunac-chat-timeline__raw"
                testId={`timeline-command-${action.id}`}
                ariaLabel="完整命令"
                lang="powershell"
              />
            ) : null}
            {action.command && action.output ? (
              <CommandLine
                command={action.output}
                className="lunac-chat-timeline__raw lunac-chat-timeline__output"
                testId={`timeline-output-${action.id}`}
                ariaLabel="执行输出"
                dataError={Boolean(action.isError)}
                lang="text"
                isOutput
              />
            ) : !action.command && action.output ? (
              <CommandLine
                command={action.output}
                className="lunac-chat-timeline__raw lunac-chat-timeline__output"
                testId={`timeline-output-${action.id}`}
                ariaLabel="执行输出"
                dataError={Boolean(action.isError)}
                lang="text"
                isOutput
              />
            ) : null}
            {!action.command && !action.output && action.raw ? (
              <pre
                className="lunac-chat-timeline__raw"
                data-testid={`timeline-raw-${action.id}`}
              >
                <CodeView raw={action.raw} />
              </pre>
            ) : null}
            {action.diffPath ? (
              <button
                type="button"
                className="lunac-chat-timeline__jump"
                data-card-type="file"
                onClick={() => {
                  const target: CardTarget = {
                    type: "file",
                    target: action.diffPath!,
                    line: action.diffLine,
                  };
                  if (onOpenCard) {
                    onOpenCard(target);
                  } else {
                    onOpenDiff?.(action.diffPath!, action.diffLine);
                  }
                }}
              >
                查看差异
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  );
});

/** `[icon name +add -del]` card for one modified file; click opens Preview. */
export const TimelineFileChangeCard = memo(function TimelineFileChangeCard({
  step,
  onOpenFile,
}: {
  step: TimelineFileChangeStep;
  onOpenFile?: (path: string) => void;
}) {
  const name = attachmentFileName(step.file.path) || step.file.path;
  return (
    <button
      type="button"
      className="lunac-chat-timeline__file"
      data-testid="timeline-file-change"
      data-seq={step.seq}
      data-status={step.file.status}
      title={step.file.path}
      aria-label={`打开文件 ${step.file.path}`}
      onClick={() => onOpenFile?.(step.file.path)}
    >
      <span className="lunac-chat-timeline__file-icon" aria-hidden="true">
        <ChangedFileGlyph name={name} />
      </span>
      <span className="lunac-chat-timeline__file-name">{name}</span>
      {step.file.additions > 0 ? (
        <span className="lunac-chat-timeline__file-add">{`+${step.file.additions}`}</span>
      ) : null}
      {step.file.deletions > 0 ? (
        <span className="lunac-chat-timeline__file-del">{`-${step.file.deletions}`}</span>
      ) : null}
    </button>
  );
});

export interface ChatTimelineProps {
  steps: readonly TimelineStep[];
  running?: boolean;
  /** Terminal flavour shown by the top summary; defaults to `completed`. */
  terminalReason?: TurnTerminalReason;
  /** Total elapsed time of the turn, shown next to the status word. */
  durationMs?: number;
  /**
   * Wave A E3.5: fold the whole timeline into one summary row when the turn is
   * terminal. Direct `<ChatTimeline>` callers keep the old always-visible body
   * (`false`) so the atomic-step contract stays stable; `TurnView` turns it on.
   */
  collapsible?: boolean;
  onOpenFile?: (path: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
  /** 模块 5：思考折叠栏头部附带的极小模式角标。 */
  toolProfile?: CoreModeEffective;
}

/**
 * The breathing dot marks the burst that is still being written: the turn must
 * still be running AND this must be the newest row of the timeline. Every
 * historical burst — and any burst already followed by a tool call, a note or
 * a file card — stays static, otherwise a long turn shows a column of blinking
 * dots that all claim to be live at once.
 */
export function timelineStepIsLive(
  ordered: readonly TimelineStep[],
  index: number,
  running: boolean,
): boolean {
  return running && index === ordered.length - 1 && ordered[index]?.kind === "thinking";
}

/** Status word of the top summary; every terminal state has its own wording. */
export function timelineStatusLabel(
  running: boolean,
  terminalReason?: TurnTerminalReason,
): string {
  if (running) {
    return "正在工作...";
  }
  switch (terminalReason ?? "completed") {
    case "paused":
      return "已暂停";
    case "stopped":
      return "已停止";
    case "exited":
      return "已中断";
    case "error":
      return "执行出错";
    case "completed":
    default:
      return "已工作";
  }
}

/** Full status line; a normal finish appends its elapsed time in the same span. */
export function timelineSummaryLabel(
  running: boolean,
  terminalReason: TurnTerminalReason | undefined,
  durationMs?: number,
): string {
  const status = timelineStatusLabel(running, terminalReason);
  if (!running && (terminalReason ?? "completed") === "completed") {
    const elapsed = formatElapsed(durationMs);
    return elapsed ? `${status} ${elapsed}` : status;
  }
  return status;
}

/**
 * Wave A E3.5 three-layer timeline:
 *
 * 1. one top summary row (`已工作 2m 14s · 12 步 · 3 文件`) that auto-folds as
 *    soon as the turn reaches any terminal state, unless the user reopened it;
 * 2. deterministic intent groups (`探索代码、运行命令 (6)` …);
 * 3. concise action rows (`WindowRouter.tsx #L1790-1855`, `运行测试`) that
 *    expand to the full command and output on click.
 *
 * Steps are still rendered in strict `seq` order inside their group, so the
 * legacy `.lunac-chat-timeline__step` contract (`data-seq` / `data-kind`) and
 * the `timeline-thinking` / `timeline-file-change` test ids stay intact.
 */
export function ChatTimeline({
  steps,
  running = false,
  terminalReason,
  durationMs,
  collapsible = false,
  onOpenFile,
  onOpenDiff,
  onOpenCard,
}: ChatTimelineProps) {
  const ordered = useMemo(() => sortTimelineSteps(steps), [steps]);
  const groups = useMemo(() => groupTimelineSteps(ordered), [ordered]);
  const indexBySeq = useMemo(
    () => new Map(ordered.map((step, index) => [step.seq, index])),
    [ordered],
  );
  const [expanded, setExpanded] = useState(() => !collapsible || running);
  const [userToggled, setUserToggled] = useState(false);
  const [groupToggles, setGroupToggles] = useState<Record<string, boolean>>({});
  const previousRunning = useRef(running);

  useEffect(() => {
    if (!collapsible) {
      return;
    }
    if (previousRunning.current === running) {
      return;
    }
    previousRunning.current = running;
    if (!userToggled) {
      setExpanded(running);
    }
  }, [collapsible, running, userToggled]);

  if (ordered.length === 0) {
    return null;
  }

  const showBody = !collapsible || expanded;
  const statusKey = running ? "running" : terminalReason ?? "completed";
  const summaryLabel = timelineSummaryLabel(running, terminalReason, durationMs);
  const elapsed = formatElapsed(durationMs);
  const showDuration =
    Boolean(elapsed) && (running || (terminalReason ?? "completed") !== "completed");
  const fileCount = ordered.filter((step) => step.kind === "file_change").length;
  let readCount = 0;
  let searchCount = 0;
  let editCount = 0;
  let runCount = 0;
  for (const step of ordered) {
    if (step.kind === "action") {
      if (step.action.kind === "analyze") {
        const toolName = (step.action.tool ?? "").toLowerCase();
        if (toolName.includes("grep") || toolName.includes("glob") || toolName.includes("search")) {
          searchCount++;
        } else {
          readCount++;
        }
      } else if (step.action.kind === "edit") {
        editCount++;
      } else if (step.action.kind === "run") {
        runCount++;
      }
    }
  }
  const statParts: string[] = [];
  if (readCount > 0) statParts.push(`读 ${readCount}`);
  if (searchCount > 0) statParts.push(`查 ${searchCount}`);
  if (editCount > 0 || fileCount > 0) statParts.push(`改 ${Math.max(editCount, fileCount)}`);
  if (runCount > 0) statParts.push(`跑 ${runCount}`);
  const meta = statParts.length > 0 ? statParts.join(" · ") : `${ordered.length} 步`;
  const trailingNotes = !showBody
    ? ordered
        .filter(
          (s): s is Extract<TimelineStep, { kind: "step_note" }> =>
            s.kind === "step_note" &&
            s.text.trim().length > 0 &&
            !isSubstantialRichNote(s.text),
        )
        .slice(-2)
    : [];
  const toggleExpanded = () => {
    setUserToggled(true);
    setExpanded((value) => !value);
  };

  return (
    <div className="lunac-chat-timeline" data-testid="chat-timeline">
      <section
        className="lunac-chat-timeline__summary"
        data-testid="chat-timeline-summary"
        data-state={statusKey}
        data-running={running ? "true" : "false"}
        data-open={showBody ? "true" : "false"}
        aria-label="工作摘要"
        onClick={
          collapsible
            ? (event) => {
                // A direct click on the summary container (outside the inner
                // button) must toggle too; clicks on the button are handled
                // once by the button itself.
                if (event.target === event.currentTarget) {
                  toggleExpanded();
                }
              }
            : undefined
        }
      >
        <button
          type="button"
          className="lunac-chat-timeline__summary-head"
          aria-expanded={showBody}
          aria-label={`${summaryLabel}，${meta}${showBody ? "，收起" : "，展开"}`}
          onClick={collapsible ? toggleExpanded : undefined}
        >
          <span className="lunac-chat-timeline__summary-dot" aria-hidden="true" />
          <span className="lunac-chat-timeline__summary-status">{summaryLabel}</span>
          {showDuration ? (
            <span className="lunac-chat-timeline__summary-duration">{elapsed}</span>
          ) : null}
          <svg
            className="lunac-chat-timeline__summary-chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9l6 6l6-6" />
          </svg>
          <span className="lunac-chat-timeline__summary-meta">{meta}</span>
        </button>
        {!showBody && trailingNotes.length > 0 ? (
          <div className="lunac-chat-timeline__trailing-notes" data-testid="timeline-trailing-notes">
            {trailingNotes.map((note) => (
              <p key={note.seq} className="lunac-chat-timeline__trailing-note">
                {note.text}
              </p>
            ))}
          </div>
        ) : null}
        {showBody ? (
          <div className="lunac-chat-timeline__body">
            {groups
              .filter((group) => group.steps.length > 0)
              .map((group, groupIndex) => {
              const isSingleThinking =
                group.kind === "think" &&
                group.steps.length === 1 &&
                group.steps[0].kind === "thinking";
              const defaultOpen =
                isSingleThinking || !collapsible || !running || groupIndex === groups.length - 1;
              const groupOpen = isSingleThinking ? true : (groupToggles[group.id] ?? defaultOpen);
              /**
               * 修复 2.1-A：过程内「修改文件 (N)」当 `N >= 2` 时折叠为紧凑子
               * 卡片（单行 `图标 + 文件名 + +A/-D`），不再铺开 N 张卡片。
               */
              const groupFiles = group.steps
                .filter(
                  (step): step is TimelineFileChangeStep => step.kind === "file_change",
                )
                .map((step) => step.file);
              const compactFiles = group.kind === "edit" && groupFiles.length >= 2;
              return (
                <div
                  key={group.id}
                  className="lunac-chat-timeline__group"
                  data-kind={group.kind}
                  data-open={groupOpen ? "true" : "false"}
                  data-flat={isSingleThinking ? "true" : "false"}
                >
                  {isSingleThinking ? null : (
                  <button
                    type="button"
                    className="lunac-chat-timeline__group-head"
                    aria-expanded={groupOpen}
                    onClick={() =>
                      setGroupToggles((current) => ({
                        ...current,
                        [group.id]: !groupOpen,
                      }))
                    }
                  >
                    <span className="lunac-chat-timeline__group-title">
                      {group.kind === "think"
                        ? group.title
                        : `${group.title} (${group.steps.length})`}
                    </span>
                    {group.failedCount > 0 ? (
                      <span className="lunac-chat-timeline__group-fail">
                        {`${group.failedCount} 项失败`}
                      </span>
                    ) : null}
                    <svg
                      className="lunac-chat-timeline__group-chevron"
                      width="9"
                      height="9"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="2"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      aria-hidden="true"
                    >
                      <path d="M9 6l6 6l-6 6" />
                    </svg>
                  </button>
                  )}
                  {groupOpen ? (
                    <div className="lunac-chat-timeline__group-body">
                      {compactFiles ? (
                        <TurnChangedFilesCompact
                          files={groupFiles}
                          onOpenFile={onOpenFile}
                        />
                      ) : null}
                      {group.steps.map((step) => {
                        if (compactFiles && step.kind === "file_change") {
                          return null;
                        }
                        const index = indexBySeq.get(step.seq) ?? 0;
                        return (
                          <div
                            key={step.seq}
                            className="lunac-chat-timeline__step"
                            data-kind={step.kind}
                            data-seq={step.seq}
                          >
                            {step.kind === "thinking" ? (
                              <TimelineThinkingPill
                                step={step}
                                running={timelineStepIsLive(ordered, index, running)}
                              />
                            ) : step.kind === "step_note" ? (
                              <TimelineStepNoteRow step={step} />
                            ) : step.kind === "action" ? (
                              <TimelineActionRow
                                step={step}
                                onOpenDiff={onOpenDiff}
                                onOpenCard={onOpenCard}
                              />
                            ) : (
                              <TimelineFileChangeCard step={step} onOpenFile={onOpenFile} />
                            )}
                          </div>
                        );
                      })}
                    </div>
                  ) : null}
                </div>
              );
            })}
          </div>
        ) : null}
      </section>
    </div>
  );
}
