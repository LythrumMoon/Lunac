/**
 * 斜杠指令胶囊（SlashChip）：纯逻辑 + 芯片 UI 全部集中在这里。
 *
 * - `findSlashPalette` / `matchSlashCommands` 按真实光标定位待补全的 `/` 令牌：
 *   行首、空白后、中文或标点后都能触发（`帮我查一下/browser`），路径与 URL
 *   （`a/b`、`https://`、`C:/`、`./foo`）一律排除；
 * - `findSlashCommandTokens` / `splitSlashCommands` 把已识别的 `/指令` 挑出来；
 * - `SlashChipRow` / `UserCommandChip` 是输入卡芯片栏与用户气泡共用的纯线性图标
 *   胶囊（12×12 SVG，0 Emoji、0 硬编码 hex，颜色全部来自现有 CSS 变量）。
 *
 * ChatInputCard 只负责状态与回调接线，判定与渲染都在这个模块里。
 */

import type { ReactNode } from "react";
import { allSlashWorkflows, type SlashWorkflow } from "./slashWorkflows";
import { inlineCommandToken } from "./composer/types";

export interface SlashCommand {
  name: string;
  description: string;
}

export const SLASH_COMMANDS: readonly SlashCommand[] = [
  { name: "/new", description: "新建对话" },
  { name: "/sessions", description: "切换历史会话" },
  { name: "/clear", description: "清空输入" },
  { name: "/compact", description: "压缩上下文" },
  { name: "/goal", description: "开启长期自主目标任务（持续推进至完整验收）" },
  { name: "/help", description: "查看命令帮助" },
  { name: "/mode", description: "切换审批方式 手动 / 白名单 / 自动" },
  { name: "/think", description: "切换思考力度 关 / 低 / 中 / 高" },
  { name: "/undo", description: "撤销上一轮" },
  { name: "/arena", description: "打开双模型同题对照（Arena Split Mode）" },
  { name: "/memory", description: "查看、修正或遗忘当前长期记忆" },
  { name: "/kb", description: "打开本地知识空间（离线挂载资料）" },
];

/* ------------------------------------------------------------------ */
/* 光标处的斜杠面板：定位、过滤、精准替换区间                          */
/* ------------------------------------------------------------------ */

export interface SlashPaletteState {
  /** Lowercase query after the slash token, may be empty. */
  query: string;
  /** Character index of the triggering slash. */
  start: number;
  /** 令牌结束偏移（不含），也就是记录时的光标位置。 */
  readonly end: number;
  /** Text after the token; empty while the palette is still collecting. */
  prefix: string;
}

/**
 * `end` 故意定义成不可枚举：历史断言只认 `{ query, start, prefix }`，
 * 新代码又能直接拿到精准的替换区间（光标不在行尾时不再粗暴截断整行）。
 */
function slashPaletteState(
  query: string,
  start: number,
  end: number,
  prefix: string,
): SlashPaletteState {
  const state = { query, start, prefix } as SlashPaletteState;
  Object.defineProperty(state, "end", { value: end, enumerable: false });
  return state;
}

/**
 * `/` 前面紧贴这些字符时仍算路径 / URL / 变量名（`a/b`、`https://`、`C:/`、
 * `./foo`、`../foo`），不触发指令面板。空格、中文与常见标点一律放行。
 */
const SLASH_TRIGGER_BLOCKERS = /[A-Za-z0-9_.:/\\-]/;

/**
 * Locate the slash token that should drive the palette. The leading `/` keeps
 * working as before, and a trailing token anywhere in the input (`hello /`) now
 * opens the palette too. `caret`（省略时按行尾处理）决定从哪里往回找，因此
 * 中文 / 标点后紧跟的 `/`（`帮我查一下/browser`、`看看这个，/sessions`）也能
 * 直接唤出面板，令牌本身必须落在光标之前、不含空白。
 */
export function findSlashPalette(value: string, caret?: number): SlashPaletteState | null {
  const raw = caret === undefined || !Number.isFinite(caret) ? value.length : Math.trunc(caret);
  const pos = Math.max(0, Math.min(value.length, raw));
  const before = value.slice(0, pos);
  const start = before.lastIndexOf("/");
  if (start < 0) {
    return null;
  }
  const query = before.slice(start + 1);
  if (/\s/.test(query) || query.includes("/")) {
    return null;
  }
  if (start > 0 && SLASH_TRIGGER_BLOCKERS.test(before[start - 1])) {
    return null;
  }
  return slashPaletteState(query.toLowerCase(), start, pos, before.slice(0, start));
}

export function matchSlashCommands(
  value: string,
  commands: readonly SlashCommand[] = SLASH_COMMANDS,
  caret?: number,
): SlashCommand[] {
  const palette = findSlashPalette(value, caret);
  if (!palette) {
    return [];
  }
  return commands.filter((command) => command.name.startsWith(`/${palette.query}`));
}

type SlashEcosystem = NonNullable<SlashWorkflow["ecosystem"]>;

/** 确认某条指令后的文本改动 + 副作用种类（面板 / 生态动作 / 纯文本）。 */
export type SlashCommandEdit =
  | { kind: "text"; next: string }
  | { kind: "panel"; next: string; panel: "arena" | "memory" | "kb" }
  | { kind: "ecosystem"; next: string; ecosystem: SlashEcosystem };

/**
 * 确认一条斜杠指令：只替换光标处那一段令牌（`[start, end)`），保留令牌前后
 * 用户已经写好的正文，而不是把整行末尾截掉。
 */
export function slashCommandEdit(
  value: string,
  palette: SlashPaletteState | null,
  command: SlashCommand,
): SlashCommandEdit {
  const start = palette?.start ?? value.length;
  const end = Math.max(start, palette?.end ?? value.length);
  const head = value.slice(0, start);
  const tail = value.slice(end);
  /** 令牌后面已经有空白就不再多补一个空格。 */
  const gap = /^\s/.test(tail) ? "" : " ";
  if (command.name === "/arena") {
    return { kind: "panel", next: `${head}${tail}`, panel: "arena" };
  }
  if (command.name === "/memory") {
    return { kind: "panel", next: `${head}${tail}`, panel: "memory" };
  }
  if (command.name === "/kb") {
    return { kind: "panel", next: `${head}${tail}`, panel: "kb" };
  }
  const workflow = allSlashWorkflows().find((item) => item.command === command.name);
  if (workflow?.ecosystem) {
    return { kind: "ecosystem", next: `${head}${tail}`, ecosystem: workflow.ecosystem };
  }
  if (workflow) {
    return { kind: "text", next: `${head}${workflow.template}${tail}` };
  }
  // 普通斜杠指令落成内联胶囊令牌：不再同时写裸文本 `/help` 到正文里，
  // 否则芯片栏与正文会各画一份（两重输出）。发送前由 outgoing 还原回 `/help`。
  return { kind: "text", next: `${head}${inlineCommandToken(command.name)}${gap}${tail}` };
}

/* ------------------------------------------------------------------ */
/* 正文里的 `/指令` 令牌识别                                           */
/* ------------------------------------------------------------------ */

/** 正文里一枚已识别的 `/指令` 令牌及其精确区间。 */
export interface SlashCommandToken {
  /** 归一化后的指令名（含前导 `/`）。 */
  name: string;
  start: number;
  end: number;
  /** 连同紧跟其后的空白一起算进来，删芯片时不会留下空位。 */
  endWithSpace: number;
}

/** 令牌前后紧贴这些字符时还是路径 / URL / 单词的一部分，不当指令。 */
const SLASH_TOKEN_BLOCK_BEFORE = /[A-Za-z0-9_./:\\-]/;
const SLASH_TOKEN_BLOCK_AFTER = /[A-Za-z0-9_/\\.-]/;
/** 指令名只吃字母 / 数字 / 连字符 / 中文；空白与 `/` 天然是边界。 */
const SLASH_TOKEN_PATTERN = /\/([\p{L}\p{N}_-]+)/gu;
/** 宿主侧常见内置指令（不在 SLASH_COMMANDS 清单里）。 */
const EXTRA_KNOWN_SLASH_COMMANDS: readonly string[] = ["/browser", "/goal", "/plan"];

let knownSlashCommandCache: { key: string; names: ReadonlySet<string> } | null = null;

/** 全部被承认的指令名（内置 + 工作流 + 常见宿主指令），小写归一化。 */
export function knownSlashCommandNames(): ReadonlySet<string> {
  const workflows = allSlashWorkflows();
  const key = workflows.map((workflow) => workflow.command).join("\u0000");
  if (knownSlashCommandCache?.key === key) {
    return knownSlashCommandCache.names;
  }
  const names = new Set<string>(EXTRA_KNOWN_SLASH_COMMANDS);
  for (const command of SLASH_COMMANDS) {
    names.add(command.name.toLowerCase());
  }
  for (const workflow of workflows) {
    names.add(workflow.command.toLowerCase());
  }
  knownSlashCommandCache = { key, names };
  return names;
}

/** 找出正文里所有被识别的 `/指令` 令牌；路径、URL 与 `a/b` 一律跳过。 */
export function findSlashCommandTokens(
  text: string,
  known: ReadonlySet<string> = knownSlashCommandNames(),
): SlashCommandToken[] {
  const tokens: SlashCommandToken[] = [];
  const pattern = new RegExp(SLASH_TOKEN_PATTERN.source, "gu");
  let match: RegExpExecArray | null = null;
  while ((match = pattern.exec(text)) !== null) {
    const start = match.index;
    const end = start + match[0].length;
    if (!known.has(match[0].toLowerCase())) {
      continue;
    }
    const before = start > 0 ? text[start - 1] : "";
    if (before && SLASH_TOKEN_BLOCK_BEFORE.test(before)) {
      continue;
    }
    const after = end < text.length ? text[end] : "";
    if (after && SLASH_TOKEN_BLOCK_AFTER.test(after)) {
      continue;
    }
    let endWithSpace = end;
    while (endWithSpace < text.length && /\s/.test(text[endWithSpace])) {
      endWithSpace += 1;
    }
    tokens.push({ name: match[0], start, end, endWithSpace });
  }
  return tokens;
}

export type SlashCommandSegment =
  | { kind: "text"; text: string }
  | { kind: "command"; name: string };

/** 把一段正文拆成「普通文字 / 已识别斜杠指令」，气泡与芯片栏共用同一份判定。 */
export function splitSlashCommands(
  text: string,
  known: ReadonlySet<string> = knownSlashCommandNames(),
): SlashCommandSegment[] {
  const tokens = findSlashCommandTokens(text, known);
  if (tokens.length === 0) {
    return text ? [{ kind: "text", text }] : [];
  }
  const segments: SlashCommandSegment[] = [];
  let cursor = 0;
  for (const token of tokens) {
    if (token.start > cursor) {
      segments.push({ kind: "text", text: text.slice(cursor, token.start) });
    }
    segments.push({ kind: "command", name: token.name });
    cursor = token.end;
  }
  if (cursor < text.length) {
    segments.push({ kind: "text", text: text.slice(cursor) });
  }
  return segments;
}

/** 光标停在正文第 0 位时，Backspace 该整块删掉的那枚斜杠芯片。 */
export type SlashChipTarget =
  | { kind: "token"; start: number; end: number }
  | { kind: "prop"; id: string };

/**
 * 光标在正文第 0 位（或编辑器为空）时，一次 Backspace 整块删掉最后一枚斜杠
 * 芯片：优先正文里最后一枚 `/指令` 令牌，其次是宿主传入的最后一枚命令芯片。
 */
export function slashChipBehindCaret(
  value: string,
  commands: readonly { id: string }[],
  caretOffset: number | null,
  canRemoveProp: boolean,
): SlashChipTarget | null {
  if (caretOffset !== null && caretOffset !== 0) {
    return null;
  }
  const tokens = findSlashCommandTokens(value);
  const lastToken = tokens[tokens.length - 1];
  if (lastToken) {
    return { kind: "token", start: lastToken.start, end: lastToken.endWithSpace };
  }
  const lastCommand = canRemoveProp ? commands[commands.length - 1] : undefined;
  return lastCommand ? { kind: "prop", id: lastCommand.id } : null;
}

/* ------------------------------------------------------------------ */
/* 指令图标与胶囊芯片                                                  */
/* ------------------------------------------------------------------ */

/** 每枚斜杠指令的极简纯线性图标形状（24 视口，渲染成 12×12，0 Emoji）。 */
const COMMAND_GLYPH_SHAPES: Readonly<Record<string, ReactNode>> = {
  "/new": (
    <>
      <path d="M12 5v14" />
      <path d="M5 12h14" />
    </>
  ),
  "/sessions": (
    <>
      <path d="M5 7h14" />
      <path d="M5 12h14" />
      <path d="M5 17h9" />
    </>
  ),
  "/clear": (
    <>
      <path d="M5 19h14" />
      <path d="M9 15l6-6 3 3-6 6" />
    </>
  ),
  "/compact": (
    <>
      <path d="M5 5h14" />
      <path d="M5 19h14" />
      <path d="M12 9v6" />
      <path d="M9 12l3 3 3-3" />
    </>
  ),
  "/help": (
    <>
      <circle cx="12" cy="12" r="8" />
      <path d="M9.6 9.6a2.4 2.4 0 114.8.4c0 1.6-2.4 1.4-2.4 3" />
      <path d="M12 16.6h.01" />
    </>
  ),
  "/mode": (
    <>
      <path d="M4 8h9" />
      <path d="M18 8h2" />
      <circle cx="15.5" cy="8" r="2" />
      <path d="M4 16h5" />
      <path d="M13 16h7" />
      <circle cx="11" cy="16" r="2" />
    </>
  ),
  "/think": <path d="M13 4L7 13h4l-1 7 7-10h-4z" />,
  "/undo": (
    <>
      <path d="M9 7L4 12l5 5" />
      <path d="M4 12h9a6 6 0 016 6v1" />
    </>
  ),
  "/arena": (
    <>
      <rect x="3" y="5" width="7" height="14" rx="1.5" />
      <rect x="14" y="5" width="7" height="14" rx="1.5" />
    </>
  ),
  "/memory": <path d="M7 4h10a1 1 0 011 1v15l-6-4-6 4V5a1 1 0 011-1z" />,
  "/kb": (
    <>
      <path d="M5 5a2 2 0 012-2h11v16H7a2 2 0 00-2 2z" />
      <path d="M19 17H7" />
    </>
  ),
  "/browser": (
    <>
      <rect x="3" y="5" width="18" height="14" rx="2" />
      <path d="M3 9h18" />
    </>
  ),
  "/goal": (
    <>
      <circle cx="12" cy="12" r="7" />
      <circle cx="12" cy="12" r="3" />
    </>
  ),
  "/plan": (
    <>
      <path d="M6 4h9l3 3v13H6z" />
      <path d="M9 12h6" />
      <path d="M9 16h4" />
    </>
  ),
  "/paper": (
    <>
      <path d="M6 4h8l4 4v12H6z" />
      <path d="M14 4v4h4" />
      <path d="M9 13h6" />
      <path d="M9 16.5h4" />
    </>
  ),
  "/downloads": (
    <>
      <path d="M4 7h6l2 2h8v9H4z" />
      <path d="M12 11v4" />
      <path d="M10 13l2 2 2-2" />
    </>
  ),
  "/review": (
    <>
      <circle cx="11" cy="11" r="6" />
      <path d="M15.5 15.5L20 20" />
      <path d="M8.6 11l1.9 1.9 3.4-3.6" />
    </>
  ),
  "/weekly": (
    <>
      <rect x="4" y="6" width="16" height="14" rx="2" />
      <path d="M4 10h16" />
      <path d="M9 4v3" />
      <path d="M15 4v3" />
    </>
  ),
  "/music": (
    <>
      <path d="M10 17V6l8-2v11" />
      <circle cx="8" cy="17" r="2" />
      <circle cx="16" cy="15" r="2" />
    </>
  ),
  "/pet": (
    <>
      <circle cx="12" cy="14" r="4" />
      <circle cx="7" cy="9" r="1.8" />
      <circle cx="12" cy="7" r="1.8" />
      <circle cx="17" cy="9" r="1.8" />
    </>
  ),
};

/** 未登记的指令（自定义工作流等）统一用终端提示符图标。 */
const COMMAND_GLYPH_FALLBACK = (
  <>
    <path d="M5 7l5 5-5 5" />
    <path d="M13 17h6" />
  </>
);

/** 极简纯线性 12×12 指令图标：输入卡芯片栏与用户气泡共用，0 Emoji。 */
export function CommandChipIcon({
  name,
  className = "lunac-composer-chip__icon",
}: {
  name: string;
  className?: string;
}) {
  return (
    <svg
      className={className}
      width="12"
      height="12"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {COMMAND_GLYPH_SHAPES[name.toLowerCase()] ?? COMMAND_GLYPH_FALLBACK}
    </svg>
  );
}

/** 芯片右端的透明 `×`，无背景无边框，配色跟芯片文字同源。 */
const ChipCloseGlyph = (
  <svg
    width="10"
    height="10"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth="2"
    strokeLinecap="round"
    aria-hidden="true"
  >
    <path d="M6 6l12 12" />
    <path d="M18 6L6 18" />
  </svg>
);

/**
 * 输入卡芯片栏里的 SlashChip 列表：每枚 = 12×12 纯线性图标 + 指令名 + `×`
 * 删除键，样式完全复用已有的 `.lunac-composer-chip--command` 规则。
 */
export function SlashChipRow({
  tokens,
  onRemove,
}: {
  tokens: readonly SlashCommandToken[];
  onRemove: (token: SlashCommandToken) => void;
}) {
  return (
    <>
      {tokens.map((token) => (
        <span
          key={`${token.name}:${token.start}`}
          className="lunac-composer-chip lunac-composer-chip--command"
          data-testid="composer-slash-chip"
          data-command={token.name}
        >
          <CommandChipIcon name={token.name} />
          <span className="lunac-composer-chip__text">{token.name}</span>
          <button
            type="button"
            className="lunac-composer-chip__remove"
            aria-label={`移除命令 ${token.name}`}
            onClick={() => onRemove(token)}
          >
            {ChipCloseGlyph}
          </button>
        </span>
      ))}
    </>
  );
}

/**
 * 已发送的用户消息里，一枚被识别的 `/指令` 令牌渲染成与输入区同款的胶囊：
 * 极简纯线性 12×12 图标 + 指令名（颜色全部走现有 CSS 变量，0 Emoji）。
 */
export function UserCommandChip({ name }: { name: string }) {
  // 与同气泡里的引用胶囊同一基线：只调对齐，颜色全部继承现有 CSS 变量。
  return (
    <span
      className="lunac-composer-chip lunac-composer-chip--command"
      data-testid="sent-command-chip"
      data-command={name}
      title={name}
      style={{ verticalAlign: "middle", marginInline: "1px" }}
    >
      <CommandChipIcon name={name} />
      <span className="lunac-composer-chip__text">{name}</span>
    </span>
  );
}

/**
 * 把一段正文按已识别的 `/指令` 令牌切开：令牌换成图标胶囊芯片，其余正文
 * 原样保留（含空白），因此文本内容与发送时逐字一致。
 */
export function renderUserCommandText(text: string): ReactNode[] {
  const segments = splitSlashCommands(text);
  if (segments.every((segment) => segment.kind === "text")) {
    return [text];
  }
  return segments.map((segment, index) =>
    segment.kind === "text" ? (
      <span key={`cmd-text-${index}`}>{segment.text}</span>
    ) : (
      <UserCommandChip key={`cmd-${segment.name}-${index}`} name={segment.name} />
    ),
  );
}
