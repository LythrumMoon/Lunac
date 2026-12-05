/**
 * Multi-session chat state machine (EM-07).
 *
 * Mirrors Flutter's `ChatModel` + `AgentChannel` split:
 *   - sessions carry `idle / running / waiting_approval / resumable / completed`;
 *   - every session owns a distinct parallel slot (`chat1`, `chat2`, ...);
 *   - switching or creating another session never stops a running one;
 *   - retrying keeps the files already changed on disk (no implicit revert).
 */

import { canonicalPath } from "../api/canonicalPath";

export type SessionStatus =
  | "idle"
  | "running"
  | "waiting_approval"
  | "resumable"
  | "completed";

export type SessionActivity =
  | "idle"
  | "thinking"
  | "editing"
  | "running_cmd"
  | "searching"
  | "waiting_approval";

export interface ChatSessionMeta {
  id: string;
  title: string;
  slot: string;
  status: SessionStatus;
  activity: SessionActivity;
  createdAt: number;
  updatedAt: number;
  messageCount: number;
  workspace: string;
  modifiedFiles: string[];
  interruptedPrompt: string;
  retryCount: number;
}

export interface ChatStoreSnapshot {
  sessions: ChatSessionMeta[];
  activeSessionId: string | null;
  runningSessionIds: string[];
  activities: Record<string, SessionActivity>;
}

export interface CreateSessionOptions {
  id?: string;
  title?: string;
  workspace?: string;
}

export interface ChatStoreOptions {
  now?: () => number;
  initialSessions?: ChatSessionMeta[];
}

export interface StoreListener {
  (): void;
}

const ACTIVITY_LABELS: Record<SessionActivity, string> = {
  idle: "",
  thinking: "思考中",
  editing: "正在编辑",
  running_cmd: "正在执行命令",
  searching: "正在搜索",
  waiting_approval: "等待审批",
};

export function sessionActivityLabel(activity: SessionActivity): string {
  return ACTIVITY_LABELS[activity] ?? "";
}

export function sessionActivityColorToken(activity: SessionActivity): string {
  return activity === "waiting_approval" ? "var(--lunac-warning)" : "var(--lunac-accent)";
}

/** Flutter `_statusOf`: running wins, then waiting, then resumable, then idle. */
export function effectiveSessionStatus(
  session: ChatSessionMeta,
  runningSessionIds: readonly string[],
): SessionStatus {
  if (session.status === "running" || runningSessionIds.includes(session.id)) {
    return "running";
  }
  return session.status;
}

export function activityForSession(
  session: ChatSessionMeta,
  activities: Record<string, SessionActivity>,
): SessionActivity | null {
  const provided = activities[session.id];
  if (provided && provided !== "idle") {
    return provided;
  }
  if (session.status === "waiting_approval") {
    return "waiting_approval";
  }
  if (session.status === "running") {
    return "thinking";
  }
  return null;
}

function cloneSession(session: ChatSessionMeta): ChatSessionMeta {
  return { ...session, modifiedFiles: [...session.modifiedFiles] };
}

export class ChatStore {
  private readonly now: () => number;
  private sessions: ChatSessionMeta[];
  private activeSessionId: string | null;
  private slotCounter = 1;
  private idCounter = 0;
  private readonly listeners = new Set<StoreListener>();
  private snapshot: ChatStoreSnapshot;

  constructor(options: ChatStoreOptions = {}) {
    this.now = options.now ?? (() => Date.now());
    this.sessions = (options.initialSessions ?? []).map(cloneSession);
    this.activeSessionId = this.sessions[0]?.id ?? null;
    for (const session of this.sessions) {
      const numeric = Number(session.slot.replace(/^chat/, ""));
      if (Number.isInteger(numeric)) {
        this.slotCounter = Math.max(this.slotCounter, numeric + 1);
      }
      const numericId = Number(session.id.replace(/^session-/, ""));
      if (Number.isInteger(numericId)) {
        this.idCounter = Math.max(this.idCounter, numericId);
      }
    }
    this.snapshot = this.buildSnapshot();
  }

  getSnapshot = (): ChatStoreSnapshot => this.snapshot;

  subscribe = (listener: StoreListener): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSession(id: string): ChatSessionMeta | null {
    const session = this.sessions.find((item) => item.id === id);
    return session ? cloneSession(session) : null;
  }

  getActiveSession(): ChatSessionMeta | null {
    return this.activeSessionId ? this.getSession(this.activeSessionId) : null;
  }

  createSession(options: CreateSessionOptions = {}): ChatSessionMeta {
    const id = options.id ?? `session-${++this.idCounter}`;
    if (this.sessions.some((session) => session.id === id)) {
      throw new Error(`session already exists: ${id}`);
    }
    const timestamp = this.now();
    const session: ChatSessionMeta = {
      id,
      title: options.title?.trim() || "新对话",
      slot: `chat${this.slotCounter++}`,
      status: "idle",
      activity: "idle",
      createdAt: timestamp,
      updatedAt: timestamp,
      messageCount: 0,
      workspace: options.workspace?.trim() ?? "",
      modifiedFiles: [],
      interruptedPrompt: "",
      retryCount: 0,
    };
    this.sessions = [session, ...this.sessions];
    this.activeSessionId = id;
    this.commit();
    return cloneSession(session);
  }

  selectSession(id: string): boolean {
    if (!this.sessions.some((session) => session.id === id)) {
      return false;
    }
    this.activeSessionId = id;
    this.commit();
    return true;
  }

  deleteSession(id: string): boolean {
    const next = this.sessions.filter((session) => session.id !== id);
    if (next.length === this.sessions.length) {
      return false;
    }
    this.sessions = next;
    if (this.activeSessionId === id) {
      this.activeSessionId = next[0]?.id ?? null;
    }
    this.commit();
    return true;
  }

  startRun(id: string): void {
    this.update(id, (session) => {
      session.status = "running";
      session.activity = "thinking";
      session.interruptedPrompt = "";
    });
  }

  setActivity(id: string, activity: SessionActivity): void {
    this.update(id, (session) => {
      session.activity = activity;
      if (activity === "waiting_approval") {
        session.status = "waiting_approval";
      } else if (session.status === "waiting_approval" && activity !== "idle") {
        session.status = "running";
      }
    });
  }

  requestApproval(id: string): void {
    this.update(id, (session) => {
      session.status = "waiting_approval";
      session.activity = "waiting_approval";
    });
  }

  approve(id: string): void {
    this.update(id, (session) => {
      session.status = "running";
      session.activity = "thinking";
    });
  }

  complete(id: string): void {
    this.update(id, (session) => {
      session.status = "completed";
      session.activity = "idle";
    });
  }

  interrupt(id: string, prompt = ""): void {
    this.update(id, (session) => {
      session.status = "resumable";
      session.activity = "idle";
      session.interruptedPrompt = prompt.trim();
    });
  }

  resume(id: string): void {
    this.update(id, (session) => {
      session.status = "running";
      session.activity = "thinking";
    });
  }

  /**
   * Retry the current turn. Modified files stay exactly as they are: the user
   * already applied those changes and `e57a686` forbids a silent revert.
   */
  retry(id: string): void {
    this.update(id, (session) => {
      session.status = "running";
      session.activity = "thinking";
      session.retryCount += 1;
      session.interruptedPrompt = "";
    });
  }

  addModifiedFile(id: string, path: string): boolean {
    const session = this.sessions.find((item) => item.id === id);
    if (!session || !path.trim()) {
      return false;
    }
    const key = canonicalPath(path, { workspace: session.workspace });
    if (!key || session.modifiedFiles.includes(key)) {
      return false;
    }
    this.update(id, (current) => {
      current.modifiedFiles = [...current.modifiedFiles, key];
    });
    return true;
  }

  setModifiedFiles(id: string, paths: readonly string[]): void {
    this.update(id, (session) => {
      const keys: string[] = [];
      for (const path of paths) {
        const key = canonicalPath(path, { workspace: session.workspace });
        if (key && !keys.includes(key)) {
          keys.push(key);
        }
      }
      session.modifiedFiles = keys;
    });
  }

  setMessageCount(id: string, count: number): void {
    this.update(id, (session) => {
      session.messageCount = Math.max(0, Math.trunc(count));
    });
  }

  setWorkspace(id: string, workspace: string): void {
    this.update(id, (session) => {
      session.workspace = workspace.trim();
    });
  }

  private update(id: string, mutate: (session: ChatSessionMeta) => void): void {
    const index = this.sessions.findIndex((session) => session.id === id);
    if (index < 0) {
      return;
    }
    const next = cloneSession(this.sessions[index]);
    mutate(next);
    next.updatedAt = this.now();
    this.sessions = this.sessions.map((session, position) =>
      position === index ? next : session,
    );
    this.commit();
  }

  private commit(): void {
    this.snapshot = this.buildSnapshot();
    for (const listener of this.listeners) {
      listener();
    }
  }

  private buildSnapshot(): ChatStoreSnapshot {
    const activities: Record<string, SessionActivity> = {};
    for (const session of this.sessions) {
      if (session.activity !== "idle") {
        activities[session.id] = session.activity;
      }
    }
    return {
      sessions: this.sessions.map(cloneSession),
      activeSessionId: this.activeSessionId,
      runningSessionIds: this.sessions
        .filter((session) => session.status === "running")
        .map((session) => session.id),
      activities,
    };
  }
}

export const chatStore = new ChatStore();
