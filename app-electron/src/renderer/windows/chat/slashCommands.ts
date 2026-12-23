/**
 * Local slash commands for the chat composer.
 *
 * These never reach the LLM: `/help`, `/clear`, `/sessions`, `/mode` and
 * `/think` resolve inside the renderer, while the rest map to one explicit
 * action the chat host performs (new session, compact, undo).
 *
 * Everything here is pure so the reducer is unit-testable without a DOM.
 */

import type { RunMode, ThinkingEffort } from "./ChatInputCard";
import type { ChatTurn } from "./ChatStream";

export type LocalSlashAction =
  | { kind: "new" }
  | { kind: "clear" }
  | { kind: "help"; turnId: string; turn: ChatTurn }
  | { kind: "sessions" }
  | { kind: "compact"; focus?: string }
  | { kind: "undo" }
  | { kind: "mode"; mode: RunMode }
  | { kind: "think"; effort: ThinkingEffort };

export type LocalSlashResult =
  | { handled: false }
  | { handled: true; action: LocalSlashAction; composer: string };

const MODE_ALIASES: Readonly<Record<string, RunMode>> = {
  manual: "manual",
  "手动": "manual",
  "逐次询问": "manual",
  allowlist: "allowlist",
  "白名单": "allowlist",
  auto: "auto",
  "自动": "auto",
  "完全自动": "auto",
};

const EFFORT_ALIASES: Readonly<Record<string, ThinkingEffort>> = {
  off: "off",
  "关": "off",
  low: "low",
  "低": "low",
  medium: "medium",
  "中": "medium",
  high: "high",
  "高": "high",
};

export const HELP_COMMAND_LINES: ReadonlyArray<{ command: string; detail: string }> = [
  { command: "/new", detail: "新建对话，并清空当前回合列表" },
  { command: "/clear", detail: "清空输入框和待发送草稿" },
  { command: "/help", detail: "列出全部可用斜杠命令" },
  { command: "/sessions", detail: "展开左侧会话栏，切换历史会话" },
  { command: "/compact [关注点]", detail: "请求后端压缩当前会话上下文" },
  { command: "/undo", detail: "删掉最近一轮往返" },
  { command: "/mode <manual|allowlist|auto>", detail: "切换审批方式" },
  { command: "/think <off|low|medium|high>", detail: "切换思考力度" },
];

/** Markdown body of the local `/help` turn. */
export function helpTurnText(): string {
  const lines = HELP_COMMAND_LINES.map((item) => `- \`${item.command}\` — ${item.detail}`);
  return ["**可用斜杠命令（本机执行，不会发给我）**", "", ...lines].join("\n");
}

/** A completed, local-only assistant turn carrying the command help. */
export function buildHelpTurn(id: string): ChatTurn {
  return {
    id,
    revision: 0,
    user: "/help",
    answer: helpTurnText(),
    completed: true,
  };
}

/**
 * Parse the focused slash command out of a composer value. Returns `null` when
 * the trailing token is not a command, so ordinary prose still goes to the LLM.
 */
export function parseSlashCommand(text: string): { name: string; arg: string } | null {
  const trimmed = text.trim();
  if (!trimmed.startsWith("/")) {
    return null;
  }
  const match = /^\/([^\s/]+)\s*(.*)$/s.exec(trimmed);
  if (!match) {
    return null;
  }
  return { name: `/${match[1].toLowerCase()}`, arg: match[2].trim() };
}

export interface ResolveOptions {
  /** Prefix kept in front of the composer; the command itself is consumed. */
  composerBefore?: string;
  turnId?: string;
}

export function resolveLocalSlashCommand(
  text: string,
  options: ResolveOptions = {},
): LocalSlashResult {
  const parsed = parseSlashCommand(text.trim());
  const keep = options.composerBefore ?? "";
  if (!parsed) {
    return { handled: false };
  }
  const { name, arg } = parsed;
  switch (name) {
    case "/new":
      return { handled: true, action: { kind: "new" }, composer: "" };
    case "/clear":
      return { handled: true, action: { kind: "clear" }, composer: "" };
    case "/help": {
      const turnId = options.turnId ?? `help-${Date.now()}`;
      return {
        handled: true,
        action: { kind: "help", turnId, turn: buildHelpTurn(turnId) },
        composer: keep,
      };
    }
    case "/sessions":
      return { handled: true, action: { kind: "sessions" }, composer: keep };
    case "/compact": {
      const focus = arg.trim();
      return {
        handled: true,
        action: focus ? { kind: "compact", focus } : { kind: "compact" },
        composer: keep,
      };
    }
    case "/undo":
      return { handled: true, action: { kind: "undo" }, composer: keep };
    case "/mode": {
      const mode = MODE_ALIASES[arg.toLowerCase()];
      if (!mode) {
        return { handled: false };
      }
      return { handled: true, action: { kind: "mode", mode }, composer: keep };
    }
    case "/think": {
      const effort = EFFORT_ALIASES[arg.toLowerCase()];
      if (!effort) {
        return { handled: false };
      }
      return { handled: true, action: { kind: "think", effort }, composer: keep };
    }
    default:
      return { handled: false };
  }
}

/** One-line outcome note appended to the transcript after a local command. */
export function slashOutcomeNote(action: LocalSlashAction): string {
  switch (action.kind) {
    case "mode":
      return action.mode === "manual"
        ? "审批方式已切换为逐次询问。"
        : action.mode === "auto"
          ? "审批方式已切换为完全自动。"
          : "审批方式已切换为白名单。";
    case "think":
      return `思考力度已切换为 ${action.effort}。`;
    case "compact":
      return action.focus
        ? `已发送上下文压缩请求（关注点：${action.focus}）。`
        : "已发送上下文压缩请求。";
    case "undo":
      return "已移除最近一轮往返。";
    case "sessions":
      return "已展开会话栏。";
    case "clear":
      return "输入框已清空。";
    default:
      return "";
  }
}
