/**
 * Whole-session summary: ONE title for a conversation, plus one short
 * sub-title per turn.
 *
 * Why this file exists: a session used to be titled by `turn.user.slice(0, 10)`
 * of the FIRST turn, which meant turn 7 of a long refactor still showed the
 * `你好` it started with. The title is now derived from EVERY turn (user
 * prompts + assistant answers + the files the turns actually wrote) and is
 * recomputed whenever a new turn completes — unless the user renamed the
 * conversation by hand (`titleLocked`), which always wins.
 *
 * The result is a single source of truth: `SessionSidebar` renders it as the
 * rail row, `SessionTreeView` renders it as the level-1 node of the Preview
 * session tree, and both read the same string out of `ChatSessionMeta.title`,
 * so the two panels can no longer disagree.
 *
 * Everything here is deterministic: no clock, no randomness, no I/O. The same
 * transcript always produces the same title.
 */

import type { ChatTurn } from "./ChatStream";
import { sessionTopicFor, summarizeSessionTitle } from "./SessionSidebar";

/** Longest session-level title. Matches `SESSION_TITLE_MAX`. */
export const SESSION_GLOBAL_TITLE_MAX = 24;

/** Longest per-turn sub-title ('小段对话标题总结'). */
export const TURN_SUBTITLE_MAX = 24;

/** Title a brand-new conversation carries before its first turn completes. */
export const UNTITLED_SESSION = "新对话";

/** Sub-title of a turn whose question produced no readable fragment. */
export const UNTITLED_TURN = "未命名轮次";

/**
 * 2.4-A：模型语义标题的长度上限（提示词只要 10–16 字，超了就掐断）。
 */
export const MODEL_TITLE_MAX = 16;

/**
 * 每隔这么多轮重新问一次模型要标题；首轮完成后一定问一次。
 */
export const TITLE_SUMMARY_TURN_INTERVAL = 2;

/**
 * 该不该为这个会话再问一次 `/api/chat/summarize-title`。
 *
 * 判据只有一条：这一轮数还没被总结过，并且要么是首轮，要么已经又攒够
 * `TITLE_SUMMARY_TURN_INTERVAL` 轮（主题可能已经漂移）。
 */
export function shouldSummarizeTitle(turnCount: number, summarizedTurn: number): boolean {
  if (turnCount <= 0 || summarizedTurn >= turnCount) {
    return false;
  }
  return summarizedTurn === 0 || turnCount - summarizedTurn >= TITLE_SUMMARY_TURN_INTERVAL;
}

/**
 * 模型返回的标题过一遍闸：只取第一行非空文本，剥掉「标题：」的壳与引号、
 * 书名号、句末标点，最后掐到 `MODEL_TITLE_MAX` 字。
 *
 * 端到端都是同一条规则（后端也会掐），这样离线降级时本地规则与在线标题
 * 长度一致，不会出现标题忽然变长把侧栏行挤爆的情况。
 */
export function normalizeModelTitle(raw: string): string {
  const line =
    (raw ?? "")
      .split(/\r?\n/)
      .map((entry) => entry.trim())
      .find((entry) => entry.length > 0) ?? "";
  const body = line
    .replace(/^标题[:：]\s*/, "")
    .replace(/["'`“”‘’《》「」【】]/g, "")
    .replace(/[.。,，、；;：:!！?？—\-·]+$/g, "");
  return clip(body.trim(), MODEL_TITLE_MAX);
}

/** One file a turn wrote, exactly as the Preview tree renders it. */
export interface SummaryFile {
  path: string;
  status: "A" | "M" | "D";
  additions: number;
  deletions: number;
}

/** Level 3: one modified file inside a turn. */
export interface SessionTurnNode {
  /** Level-2 row id: stable per turn, used as the collapse key. */
  id: string;
  /** '小段对话标题总结', at most `TURN_SUBTITLE_MAX` characters. */
  title: string;
  /** 1-based turn index inside the session, shown as `第 N 轮`. */
  index: number;
  files: SummaryFile[];
}

/** Level 1: one session node of the Preview session tree. */
export interface SessionTreeNode {
  id: string;
  /** The session-wide summary title — the same string the Chat rail shows. */
  title: string;
  turns: SessionTurnNode[];
  /** Distinct modified file count for the level-1 badge. */
  fileCount: number;
}

/** The minimum a session must expose to be summarised. */
export interface SummarySessionInput {
  id: string;
  title?: string;
  /** Translated from `titleLocked`: a manual rename is never overwritten. */
  titleLocked?: boolean;
  workspace?: string;
}

/** Everything the summariser needs from one turn. */
export type SummaryTurnInput = Pick<ChatTurn, "id" | "user" | "answer" | "files">;

/** Clip to `max` characters without leaving a dangling space before the ellipsis. */
function clip(text: string, max: number): string {
  const flat = (text ?? "").replace(/\s+/g, " ").trim();
  if (flat.length <= max) {
    return flat;
  }
  return `${flat.slice(0, Math.max(1, max - 1)).trimEnd()}…`;
}

/** Last path segment; `D:\a\b.ts` and `D:/a/b.ts` both give `b.ts`. */
export function baseName(path: string): string {
  const parts = (path ?? "").replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : (path ?? "");
}

/**
 * Sub-title for one turn ('小段对话标题总结').
 *
 * Prefers the user's question and falls back to the first assistant sentence,
 * so a turn restored from history without a `user` field still gets a label.
 * Never longer than `TURN_SUBTITLE_MAX`.
 */
export function summarizeTurnSubtitle(
  turn: SummaryTurnInput | undefined,
  index: number,
  max = TURN_SUBTITLE_MAX,
): string {
  const question = (turn?.user ?? "").trim();
  const source = question || (turn?.answer ?? "").trim();
  if (!source) {
    return index > 0 ? `${UNTITLED_TURN} ${index + 1}` : UNTITLED_TURN;
  }
  // First sentence only: a multi-paragraph prompt is a plan, not a title.
  const sentence = source.split(/[\n。!?！？；;]|\.\s/)[0]?.trim() || source;
  return clip(sentence, max) || UNTITLED_TURN;
}

/** Deduplicated files of one turn, Windows paths compared case-insensitively. */
function turnFiles(turn: SummaryTurnInput | undefined): SummaryFile[] {
  const byKey = new Map<string, SummaryFile>();
  for (const file of turn?.files ?? []) {
    const path = (file?.path ?? "").trim();
    if (!path) {
      continue;
    }
    const key = path.replace(/\\/g, "/").toLowerCase();
    const existing = byKey.get(key);
    if (!existing) {
      byKey.set(key, {
        path,
        status: file.status,
        additions: file.additions ?? 0,
        deletions: file.deletions ?? 0,
      });
      continue;
    }
    // Same file touched twice in one turn: keep the latest status, add the stats.
    existing.status = file.status;
    existing.additions += file.additions ?? 0;
    existing.deletions += file.deletions ?? 0;
  }
  return [...byKey.values()];
}

/** Distinct file paths across the whole session, case-insensitively unique. */
export function sessionModifiedFileCount(turns: readonly SummaryTurnInput[]): number {
  const keys = new Set<string>();
  for (const turn of turns) {
    for (const file of turn?.files ?? []) {
      const path = (file?.path ?? "").trim();
      if (path) {
        keys.add(path.replace(/\\/g, "/").toLowerCase());
      }
    }
  }
  return keys.size;
}

/**
 * Topic-weighted title across the WHOLE session.
 *
 * `summarizeSessionTitle` combines topics in discovery order and keeps the
 * first two, so a 20-turn conversation stalled on the topic of turns 1-2 and
 * never moved again. Two things change here:
 *
 * 1. Every turn votes for its topic; the most-mentioned topic is the constant
 *    part of the title, so the head reflects the session as a whole.
 * 2. The newest distinct topic always takes a slot. A session that drifts from
 *    styling into a refactor re-titles itself on the turn that drifts — which
 *    is exactly what "updates whenever a new turn completes" means.
 *
 * Falls back to the shared summariser when no topic keyword appears at all.
 */
function sessionWideTitle(turns: ReadonlyArray<{ user?: string }>): string {
  const counts = new Map<string, number>();
  let newest = "";
  for (const turn of turns ?? []) {
    const topic = sessionTopicFor(turn.user ?? "");
    if (!topic) {
      continue;
    }
    counts.set(topic, (counts.get(topic) ?? 0) + 1);
    newest = topic;
  }
  if (counts.size === 0) {
    return summarizeSessionTitle(turns, "");
  }
  // Most-mentioned first; `Map` keeps discovery order and `sort` is stable, so
  // ties always resolve the same way for the same transcript.
  const ranked = [...counts.entries()]
    .sort((left, right) => right[1] - left[1])
    .map(([topic]) => topic);
  const head = [newest, ...ranked.filter((topic) => topic !== newest)].slice(0, 2);
  const headText = head.join(" · ");
  const first = (turns ?? []).find((turn) => (turn.user ?? "").trim());
  const subject = first
    ? summarizeTurnSubtitle(
        { id: "", user: first.user ?? "", answer: "", files: [] },
        0,
        12,
      )
    : "";
  if (!subject || subject === UNTITLED_TURN || head.some((topic) => subject.includes(topic))) {
    return clip(headText, SESSION_GLOBAL_TITLE_MAX) || headText;
  }
  return clip(`${headText} · ${subject}`, SESSION_GLOBAL_TITLE_MAX) || headText;
}

/**
 * The session-wide summary title.
 *
 * `summarizeSessionTitle` already merges the intent keywords of every user
 * turn; the title is pushed one step further here by folding in what the
 * assistant turns actually produced, so a session that only says `继续` three
 * times is still titled by the work (`修复 · 测试`), not by `继续`.
 *
 * A locked session returns its stored title untouched — that is the entire
 * point of the lock.
 */
export function summarizeWholeSession(
  session: SummarySessionInput,
  turns: readonly SummaryTurnInput[],
  max = SESSION_GLOBAL_TITLE_MAX,
): string {
  const stored = clip(session.title ?? "", max);
  if (session.titleLocked) {
    return stored || UNTITLED_SESSION;
  }
  const safeTurns = (turns ?? []).filter(Boolean);
  if (safeTurns.length === 0) {
    return stored || UNTITLED_SESSION;
  }
  // User turns carry the intent; assistant answers only fill bare ones.
  const forTitle = safeTurns.map((turn) => ({
    user: (turn.user ?? "").trim() || (turn.answer ?? "").trim(),
  }));
  const merged = sessionWideTitle(forTitle);
  // The first turn is a `继续`-style nudge and the merge produced nothing
  // usable: fall back to the first turn that did say something.
  if (!merged || merged === "未命名对话") {
    return stored || UNTITLED_SESSION;
  }
  return clip(merged, max) || stored || UNTITLED_SESSION;
}

/** Level 2 + level 3 of the tree: every turn with its files. */
export function buildSessionTurnNodes(
  turns: readonly SummaryTurnInput[],
): SessionTurnNode[] {
  return (turns ?? []).filter(Boolean).map((turn, index) => ({
    id: turn.id || `turn-${index}`,
    title: summarizeTurnSubtitle(turn, index),
    index: index + 1,
    files: turnFiles(turn),
  }));
}

/**
 * Level 1 of the tree: one node per session, active session first.
 *
 * `turnsFor` reads the transcript of a session that is not the active one
 * (WindowRouter keeps every session's turns in its own map). `activeSessionId`
 * only orders the list — it never drops a session.
 */
export function buildSessionTree(
  sessions: readonly SummarySessionInput[],
  activeSessionId: string | null | undefined,
  turnsFor: (sessionId: string) => readonly SummaryTurnInput[],
): SessionTreeNode[] {
  const nodes: SessionTreeNode[] = (sessions ?? []).filter(Boolean).map((session) => {
    const turns = turnsFor(session.id) ?? [];
    return {
      id: session.id,
      title: summarizeWholeSession(session, turns),
      turns: buildSessionTurnNodes(turns),
      fileCount: sessionModifiedFileCount(turns),
    };
  });
  if (!activeSessionId) {
    return nodes;
  }
  // The session the user is in gets the top slot so its tree is the first
  // thing in view, without reordering the caller's array.
  const active = nodes.filter((node) => node.id === activeSessionId);
  const rest = nodes.filter((node) => node.id !== activeSessionId);
  return [...active, ...rest];
}

/**
 * Which level-1 / level-2 rows start expanded.
 *
 * Only the active session is open; every other session stays collapsed, and a
 * per-turn row collapses by default so a 20-turn session is still readable.
 */
export interface SessionTreeExpansion {
  sessions: Set<string>;
  turns: Set<string>;
}

export function initialExpansion(
  nodes: readonly SessionTreeNode[],
  activeSessionId: string | null | undefined,
): SessionTreeExpansion {
  const sessions = new Set<string>();
  if (activeSessionId && nodes.some((node) => node.id === activeSessionId)) {
    sessions.add(activeSessionId);
  }
  return { sessions, turns: new Set<string>() };
}

/** Stable key of one level-2 row inside its session. */
export function turnRowKey(sessionId: string, turnId: string): string {
  return `${sessionId}::${turnId}`;
}

/** `+3 / -1` style diff label; empty when the turn reported no line counts. */
export function diffLabel(file: SummaryFile): string {
  const additions = Math.max(0, file.additions ?? 0);
  const deletions = Math.max(0, file.deletions ?? 0);
  if (additions === 0 && deletions === 0) {
    return "";
  }
  return `+${additions} / -${deletions}`;
}

/** `3 个文件` badge label for a level-1 row. */
export function fileCountLabel(count: number): string {
  const safe = Math.max(0, Math.trunc(count));
  return `${safe} 个文件`;
}

/**
 * Session tree straight from the Preview `projects` prop.
 *
 * `WorkspaceProject` is what WindowRouter already hands PreviewPanel, and each
 * `WorkspaceSession` is one chat session. Turns are approximated by the file
 * list the project carries, so the tree still has three levels when the full
 * transcript is not passed in. When `turnsFor` is supplied it wins, because a
 * real transcript gives one level-2 row per turn instead of one lumped row.
 *
 * This function is structural only (`WorkspaceSession` shape) so the tree does
 * not have to import `WorkspaceTree`, which keeps the module graph acyclic.
 */
/** One entry of a project's session list, as PreviewPanel receives it. */
export interface WorkspaceFileLike {
  path: string;
  status?: "A" | "M" | "D";
  additions?: number;
  deletions?: number;
}

export interface WorkspaceSessionLike<S> {
  id: string;
  title?: string;
  files: ReadonlyArray<WorkspaceFileLike>;
  /** Optional real transcript: one level-2 row per turn instead of one lump. */
  turns?: readonly S[];
}

export function sessionTreeFromProjects<S extends SummaryTurnInput>(
  projects: ReadonlyArray<{ sessions: ReadonlyArray<WorkspaceSessionLike<S>> }>,
  titles?: Readonly<Record<string, string>>,
): SessionTreeNode[] {
  const nodes: SessionTreeNode[] = [];
  for (const project of projects ?? []) {
    for (const session of project?.sessions ?? []) {
      const override = titles?.[session.id];
      const turns = session.turns ?? null;
      const title = clip(override ?? session.title ?? "", SESSION_GLOBAL_TITLE_MAX);
      if (turns && turns.length > 0) {
        const turnNodes = buildSessionTurnNodes(turns);
        nodes.push({
          id: session.id,
          title: title || summarizeWholeSession({ id: session.id, titleLocked: false }, turns),
          turns: turnNodes,
          fileCount: sessionModifiedFileCount(turns),
        });
        continue;
      }
      // No transcript: one synthetic turn holding the session's file list.
      const files = session.files ?? [];
      nodes.push({
        id: session.id,
        title: title || UNTITLED_SESSION,
        turns:
          files.length === 0
            ? []
            : [
                {
                  id: `${session.id}-files`,
                  title: "修改的文件",
                  index: 1,
                  files: files.map((file) => ({
                    path: file.path,
                    status: file.status ?? "M",
                    additions: file.additions ?? 0,
                    deletions: file.deletions ?? 0,
                  })),
                },
              ],
        fileCount: new Set(
          files.map((file) => (file.path ?? "").replace(/\\/g, "/").toLowerCase()).filter(Boolean),
        ).size,
      });
    }
  }
  return nodes;
}
