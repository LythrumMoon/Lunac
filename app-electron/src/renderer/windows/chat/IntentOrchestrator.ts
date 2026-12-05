/**
 * Intent orchestration (EM-09), ported from `intent_orchestrator.dart`.
 *
 * `classifyPromptIntent` is a sub-millisecond pure triage. Multi-intent input is
 * staged into a `ConvergedPlan` with a 5s hover-pausable dispatch window; burst
 * follow-ups are absorbed into the same plan instead of starting a second one.
 */

export type IntentTrack = "direct" | "orchestrated";

export const MULTI_INTENT_CONNECTORS = [
  "并且",
  "还有",
  "顺便",
  "另外",
  "以及",
  "同时",
  "此外",
  "然后",
  "其次",
  "also",
] as const;

export const DIRECT_TRIMMED_LENGTH = 60;
export const LONG_TRIMMED_LENGTH = 100;
export const MAX_SUBTASKS = 8;
export const CONVERGE_COUNTDOWN_SECONDS = 5;
export const MAX_TODO_SEED_BLOCK_CHARS = 1200;
export const MAX_TODO_SEED_ITEM_CHARS = 120;

const SLASH_COMMAND = /^\/[A-Za-z][\w-]*/;
const NUMBERED_DOT = /(?<!\d)1\s*[.、)]/;
const NUMBERED_DOT_2 = /(?<!\d)2\s*[.、)]/;
const CIRCLED_ONE = /[①]/;
const CIRCLED_TWO = /[②]/;
const LIST_PREFIX = /^\s*(?:\d{1,2}\s*[.、)]|[①②③④⑤⑥⑦⑧⑨⑩]|[-*•])\s*/;

export interface ConvergedSubtask {
  id: string;
  title: string;
  detail: string;
  enabled: boolean;
}

export interface ConvergedPlan {
  rawMessages: string[];
  attachments: string[];
  subtasks: ConvergedSubtask[];
}

export interface ConvergedSnapshot {
  plan: ConvergedPlan | null;
  secondsRemaining: number;
  paused: boolean;
  editing: boolean;
  lastDispatchedTodoItems: string[];
  lastDispatchWasOrchestrated: boolean;
  lastDispatchedOriginal: string;
}

export type DispatchHandler = (prompt: string, attachments: string[]) => void;

export function classifyPromptIntent(text: string, attachmentCount = 0): IntentTrack {
  const trimmed = text.trim();
  if (SLASH_COMMAND.test(trimmed)) {
    return "direct";
  }
  const numbered =
    (NUMBERED_DOT.test(trimmed) && NUMBERED_DOT_2.test(trimmed)) ||
    (CIRCLED_ONE.test(trimmed) && CIRCLED_TWO.test(trimmed));
  if (numbered) {
    return "orchestrated";
  }
  if (trimmed.length > LONG_TRIMMED_LENGTH) {
    const hits = MULTI_INTENT_CONNECTORS.filter((connector) =>
      trimmed.toLowerCase().includes(connector),
    ).length;
    if (hits >= 2) {
      return "orchestrated";
    }
  }
  if (attachmentCount >= 2 && trimmed.length > 0) {
    return "orchestrated";
  }
  return "direct";
}

function titleOf(text: string): string {
  const flat = text.replace(/\s+/g, " ").trim();
  return flat.length <= 18 ? flat : `${flat.slice(0, 18)}…`;
}

export function seedItemText(text: string): string {
  const flat = text.replace(/\s+/g, " ").trim();
  return flat.length <= MAX_TODO_SEED_ITEM_CHARS
    ? flat
    : `${flat.slice(0, MAX_TODO_SEED_ITEM_CHARS - 1)}…`;
}

export function splitIntoSubtasks(text: string): ConvergedSubtask[] {
  const raw = text.trim();
  if (!raw) {
    return [];
  }
  const pieces: string[] = [];
  for (const line of raw.split(/\r?\n/)) {
    const stripped = line.trim().replace(LIST_PREFIX, "").trim();
    if (stripped) {
      pieces.push(stripped);
    }
  }
  if (pieces.length <= 1) {
    let working = raw;
    for (const connector of MULTI_INTENT_CONNECTORS) {
      working = working.split(connector).join("\n");
    }
    const split = working
      .split("\n")
      .map((part) => part.trim())
      .filter((part) => part.length > 0);
    if (split.length > 1) {
      pieces.length = 0;
      pieces.push(...split);
    }
  }
  return pieces.slice(0, MAX_SUBTASKS).map((piece, index) => ({
    id: `sub-${index + 1}`,
    title: titleOf(piece),
    detail: piece,
    enabled: true,
  }));
}

export function subtaskBody(subtask: ConvergedSubtask): string {
  return subtask.detail.trim() || subtask.title;
}

export function rawText(plan: ConvergedPlan): string {
  return plan.rawMessages.filter((message) => message.trim()).join("\n");
}

/** Initial TodoWrite seed, computed from the currently enabled subtasks. */
export function seedTodoItems(plan: ConvergedPlan): string[] {
  return plan.subtasks
    .filter((subtask) => subtask.enabled)
    .map((subtask) => seedItemText(subtaskBody(subtask)));
}

/** Deterministic seed block; identical plans always produce identical bytes. */
export function formatTodoSeedBlock(plan: ConvergedPlan): string {
  const items = seedTodoItems(plan);
  if (items.length === 0) {
    return "";
  }
  const kept: string[] = [];
  let used = 0;
  for (const item of items) {
    const cost = item.length + 8;
    if (kept.length > 0 && used + cost > MAX_TODO_SEED_BLOCK_CHARS) {
      break;
    }
    kept.push(item);
    used += cost;
  }
  const lines = ["初始清单（动手前先调用 TodoWrite 建好，逐项推进，别改写措辞）："];
  kept.forEach((item, index) => {
    lines.push(`${index + 1}. [${index === 0 ? "in_progress" : "pending"}] ${item}`);
  });
  if (kept.length < items.length) {
    lines.push(`（其余 ${items.length - kept.length} 项按上面的顺序自行续写）`);
  }
  lines.push("- 每完成一项立刻把该项改成 completed 再动下一项；");
  lines.push("- 清单项与上面的微工单编号一一对应，不增不减。");
  return lines.join("\n").trim();
}

export function formatConvergedPrompt(plan: ConvergedPlan): string {
  const active = plan.subtasks.filter((subtask) => subtask.enabled);
  const lines = ["请按微工单逐项执行，每完成一项先自检再进入下一项："];
  active.forEach((subtask, index) => {
    lines.push(`${index + 1}. ${subtaskBody(subtask)}`);
  });
  lines.push("");
  lines.push("要求：");
  lines.push("- 严格按编号顺序，一项一项做，做完一项再开始下一项；");
  lines.push("- 每项完成后做一次验证（命令 / 读文件 / 跑测试），确认无误再继续；");
  lines.push("- 最后给一份逐项结论，说明每项做了什么、验证结果如何。");
  const seed = formatTodoSeedBlock(plan);
  if (seed) {
    lines.push("");
    lines.push(seed);
  }
  return lines.join("\n").trim();
}

function clonePlan(plan: ConvergedPlan): ConvergedPlan {
  return {
    rawMessages: [...plan.rawMessages],
    attachments: [...plan.attachments],
    subtasks: plan.subtasks.map((subtask) => ({ ...subtask })),
  };
}

export interface ConvergedControllerOptions {
  countdownSeconds?: number;
  onDispatch?: DispatchHandler;
}

export class ConvergedPlanController {
  private readonly countdownSeconds: number;
  private readonly listeners = new Set<() => void>();
  private timer: ReturnType<typeof setInterval> | null = null;
  private dispatch: DispatchHandler | null;
  private state: ConvergedSnapshot;

  constructor(options: ConvergedControllerOptions = {}) {
    this.countdownSeconds = Math.max(1, options.countdownSeconds ?? CONVERGE_COUNTDOWN_SECONDS);
    this.dispatch = options.onDispatch ?? null;
    this.state = {
      plan: null,
      secondsRemaining: this.countdownSeconds,
      paused: false,
      editing: false,
      lastDispatchedTodoItems: [],
      lastDispatchWasOrchestrated: false,
      lastDispatchedOriginal: "",
    };
  }

  getSnapshot = (): ConvergedSnapshot => this.state;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  get hasPlan(): boolean {
    return this.state.plan !== null;
  }

  stage(text: string, attachments: string[], onDispatch?: DispatchHandler): void {
    if (onDispatch) {
      this.dispatch = onDispatch;
    }
    const subtasks = splitIntoSubtasks(text);
    this.state = {
      ...this.state,
      plan: {
        rawMessages: [text],
        attachments: [...attachments],
        subtasks:
          subtasks.length > 0
            ? subtasks
            : [
                {
                  id: "sub-1",
                  title: titleOf(text),
                  detail: text.trim(),
                  enabled: true,
                },
              ],
      },
      secondsRemaining: this.countdownSeconds,
      paused: false,
      editing: false,
    };
    this.restartTimer();
    this.commit();
  }

  /** Absorb a burst follow-up into the existing plan and reset the window. */
  absorbFollowUp(text: string, attachments: string[]): boolean {
    const plan = this.state.plan;
    if (!plan) {
      return false;
    }
    const incoming = text.trim();
    if (incoming) {
      plan.rawMessages.push(incoming);
      const fresh = splitIntoSubtasks(incoming);
      const seen = new Set(plan.subtasks.map((subtask) => subtask.detail.trim()));
      for (const item of fresh) {
        if (seen.add(item.detail.trim())) {
          plan.subtasks.push({
            id: `sub-${plan.subtasks.length + 1}`,
            title: item.title,
            detail: item.detail,
            enabled: true,
          });
        }
      }
      if (plan.subtasks.length > MAX_SUBTASKS) {
        plan.subtasks.length = MAX_SUBTASKS;
      }
    }
    for (const attachment of attachments) {
      if (!plan.attachments.includes(attachment)) {
        plan.attachments.push(attachment);
      }
    }
    this.state = {
      ...this.state,
      plan,
      secondsRemaining: this.countdownSeconds,
      paused: false,
    };
    this.restartTimer();
    this.commit();
    return true;
  }

  pauseCountdown(): void {
    if (this.state.paused || !this.state.plan) {
      return;
    }
    this.stopTimer();
    this.state = { ...this.state, paused: true };
    this.commit();
  }

  resumeCountdown(): void {
    if (!this.state.paused || !this.state.plan) {
      return;
    }
    this.state = { ...this.state, paused: false };
    this.restartTimer();
    this.commit();
  }

  toggleEditing(): void {
    if (!this.state.plan) {
      return;
    }
    this.state = { ...this.state, editing: !this.state.editing };
    this.commit();
  }

  toggleSubtask(id: string): void {
    const plan = this.state.plan;
    if (!plan) {
      return;
    }
    for (const subtask of plan.subtasks) {
      if (subtask.id === id) {
        subtask.enabled = !subtask.enabled;
      }
    }
    this.commit();
  }

  updateSubtaskDetail(id: string, detail: string): void {
    const plan = this.state.plan;
    if (!plan) {
      return;
    }
    for (const subtask of plan.subtasks) {
      if (subtask.id === id) {
        subtask.detail = detail;
        subtask.title = titleOf(detail);
      }
    }
    this.commit();
  }

  executeNow(): { prompt: string; attachments: string[] } | null {
    const plan = this.state.plan;
    if (!plan) {
      return null;
    }
    const prompt = formatConvergedPrompt(plan);
    const attachments = [...plan.attachments];
    const todos = seedTodoItems(plan);
    const original = rawText(plan);
    this.finishDispatch();
    this.state = {
      ...this.state,
      lastDispatchedTodoItems: todos,
      lastDispatchWasOrchestrated: true,
      lastDispatchedOriginal: original,
    };
    this.commit();
    this.dispatch?.(prompt, attachments);
    return { prompt, attachments };
  }

  sendRawNow(): { prompt: string; attachments: string[] } | null {
    const plan = this.state.plan;
    if (!plan) {
      return null;
    }
    const prompt = rawText(plan);
    const attachments = [...plan.attachments];
    this.finishDispatch();
    this.state = {
      ...this.state,
      lastDispatchedTodoItems: [],
      lastDispatchWasOrchestrated: false,
      lastDispatchedOriginal: "",
    };
    this.commit();
    this.dispatch?.(prompt, attachments);
    return { prompt, attachments };
  }

  cancel(): void {
    this.finishDispatch();
    this.commit();
  }

  dispose(): void {
    this.stopTimer();
    this.listeners.clear();
    this.dispatch = null;
  }

  private finishDispatch(): void {
    this.stopTimer();
    this.state = {
      ...this.state,
      plan: null,
      secondsRemaining: this.countdownSeconds,
      paused: false,
      editing: false,
    };
  }

  private restartTimer(): void {
    this.stopTimer();
    this.timer = setInterval(() => {
      const current = this.state;
      if (!current.plan) {
        this.stopTimer();
        return;
      }
      if (current.paused) {
        return;
      }
      const next = Math.max(0, current.secondsRemaining - 1);
      this.state = { ...current, secondsRemaining: next };
      this.commit();
      if (next === 0) {
        this.executeNow();
      }
    }, 1000);
  }

  private stopTimer(): void {
    if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }

  private commit(): void {
    const plan = this.state.plan;
    this.state = {
      ...this.state,
      plan: plan ? clonePlan(plan) : null,
      lastDispatchedTodoItems: [...this.state.lastDispatchedTodoItems],
    };
    for (const listener of this.listeners) {
      listener();
    }
  }
}
