/**
 * Zero-dependency code highlighting for the process cards.
 *
 * Why not Monaco: the chat stream renders hundreds of short preview lines per
 * turn and a real editor per block would cost megabytes + a worker round-trip.
 * A single-pass lexer over ONE line is linear, allocation-light, and safe to
 * call during streaming repaints.
 *
 * Encoding guarantee: the scanner only ever copies contiguous UTF-16 slices of
 * the source line, so CJK comments / strings, and even astral characters
 * (surrogate pairs) are never re-ordered or split into mojibake.
 */

/** Semantic token buckets rendered through `--lunac-syntax-*` variables. */
export type CodeTokenKind =
  | "comment"
  | "string"
  | "keyword"
  | "type"
  | "function"
  | "number"
  | "variable"
  | "operator"
  | "plain";

export interface CodeToken {
  kind: CodeTokenKind;
  text: string;
}

interface SyntaxSpec {
  lineComments: readonly string[];
  blockComments: readonly (readonly [string, string])[];
  keywords: ReadonlySet<string>;
  types: ReadonlySet<string>;
}

const words = (list: string): ReadonlySet<string> => new Set(list.split(/\s+/).filter(Boolean));

const JS_KEYWORDS = words(`
  as async await break case catch class const continue debugger declare default delete do else
  enum export extends finally for from function get if implements import in instanceof interface
  keyof let new of private protected public readonly return satisfies set static super switch
  this throw try type typeof var void while with yield
`);

const TS_KEYWORDS = words(`
  abstract any as asserts async await break case catch class const constructor continue declare
  default delete do else enum export extends false finally for from function get if implements
  import in infer instanceof interface is keyof let namespace never new null of private
  protected public readonly return satisfies set static super switch symbol this throw true try
  type typeof undefined unique unknown var void while with yield
`);

const JS_TYPES = words(`
  Array Boolean Date Error Map Number Object Promise Record RegExp Set String Symbol WeakMap WeakSet
  HTMLElement JSX Element Event Node Window Document
`);

const RUST_KEYWORDS = words(`
  as async await break const continue crate dyn else enum extern false fn for if impl in let loop
  match mod move mut pub ref return self Self static struct super trait true type unsafe use where
  while
`);

const RUST_TYPES = words(`
  bool char f32 f64 i8 i16 i32 i64 i128 isize str u8 u16 u32 u64 u128 usize String Vec Option
  Result Box Rc Arc HashMap HashSet BTreeMap VecDeque Cow Cell RefCell Mutex<T>
`);

const PY_KEYWORDS = words(`
  and as assert async await break class continue def del elif else except finally for from global
  if import in is lambda nonlocal not or pass raise return try while with yield
`);

const PY_TYPES = words(`bool bytes dict float frozenset int list object set str tuple type`);

const PS_KEYWORDS = words(`
  begin break catch continue data do dynamicparam else elseif end exit filter finally for foreach
  from function if in param process return switch throw trap try until using var while
`);

const PS_TYPES = words(`
  bool byte char decimal double float int long object sbyte short string uint ulong ushort
`);

const JSON_KEYWORDS = words(`true false null`);

const HTML_KEYWORDS = words(`html head body div span script style`);

const CSS_KEYWORDS = words(`
  at import media supports keyframes font-face page charset namespace important
`);

/** Keywords that turn the next identifier into a type reference (`class X`). */
const TYPE_INTRODUCERS: ReadonlySet<string> = words(
  "class interface type enum struct trait impl namespace extends",
);

/** Keywords that turn the next identifier into a function declaration. */
const FUNCTION_INTRODUCERS: ReadonlySet<string> = words("fn def function func");

const TS_LIKE: SyntaxSpec = {
  lineComments: ["//"],
  blockComments: [["/*", "*/"]],
  keywords: TS_KEYWORDS,
  types: JS_TYPES,
};

const JS_LIKE: SyntaxSpec = {
  lineComments: ["//"],
  blockComments: [["/*", "*/"]],
  keywords: JS_KEYWORDS,
  types: JS_TYPES,
};

const RUST_SPEC: SyntaxSpec = {
  lineComments: ["//"],
  blockComments: [["/*", "*/"]],
  keywords: RUST_KEYWORDS,
  types: RUST_TYPES,
};

const PY_SPEC: SyntaxSpec = {
  lineComments: ["#"],
  blockComments: [],
  keywords: PY_KEYWORDS,
  types: PY_TYPES,
};

const PS_SPEC: SyntaxSpec = {
  lineComments: ["#"],
  blockComments: [["<#", "#>"]],
  keywords: PS_KEYWORDS,
  types: PS_TYPES,
};

const JSON_SPEC: SyntaxSpec = {
  lineComments: [],
  blockComments: [],
  keywords: JSON_KEYWORDS,
  types: JS_TYPES,
};

const CSS_SPEC: SyntaxSpec = {
  lineComments: [],
  blockComments: [["/*", "*/"]],
  keywords: CSS_KEYWORDS,
  types: JS_TYPES,
};

const HTML_SPEC: SyntaxSpec = {
  lineComments: [],
  blockComments: [["<!--", "-->"]],
  keywords: HTML_KEYWORDS,
  types: JS_TYPES,
};

/** Plain shell-ish output: only comments, so `# 中文说明` still dims correctly. */
const SHELL_SPEC: SyntaxSpec = {
  lineComments: ["#"],
  blockComments: [],
  keywords: PS_KEYWORDS,
  types: PS_TYPES,
};

const FALLBACK_SPEC: SyntaxSpec = {
  lineComments: ["//", "#"],
  blockComments: [["/*", "*/"]],
  keywords: TS_KEYWORDS,
  types: JS_TYPES,
};

const SPEC_BY_LANG: Record<string, SyntaxSpec> = {
  ts: TS_LIKE,
  tsx: TS_LIKE,
  mts: TS_LIKE,
  cts: TS_LIKE,
  typescript: TS_LIKE,
  js: JS_LIKE,
  jsx: JS_LIKE,
  mjs: JS_LIKE,
  cjs: JS_LIKE,
  javascript: JS_LIKE,
  rs: RUST_SPEC,
  rust: RUST_SPEC,
  py: PY_SPEC,
  python: PY_SPEC,
  ps1: PS_SPEC,
  psm1: PS_SPEC,
  powershell: PS_SPEC,
  pwsh: PS_SPEC,
  json: JSON_SPEC,
  jsonc: JSON_SPEC,
  css: CSS_SPEC,
  scss: CSS_SPEC,
  html: HTML_SPEC,
  htm: HTML_SPEC,
  sh: SHELL_SPEC,
  bash: SHELL_SPEC,
  zsh: SHELL_SPEC,
  cmd: SHELL_SPEC,
  bat: SHELL_SPEC,
  shell: SHELL_SPEC,
  powershell_output: SHELL_SPEC,
  text: SHELL_SPEC,
};

function specFor(lang?: string): SyntaxSpec {
  if (!lang) {
    return FALLBACK_SPEC;
  }
  const key = lang.trim().toLowerCase().replace(/^\./, "");
  return SPEC_BY_LANG[key] ?? FALLBACK_SPEC;
}

const IDENT_START = /[A-Za-z_$\u00C0-\u024F\u3040-\u30FF\u4E00-\u9FFF]/;
const IDENT_PART = /[A-Za-z0-9_$\u00C0-\u024F\u3040-\u30FF\u4E00-\u9FFF]/;
const NUMBER_RE = /^(?:0[xX][0-9A-Fa-f_]+|0[bB][01_]+|\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?)(?:[a-zA-Z_]*)/;
const OPERATORS = "+-*/%=<>!&|^~?";

function isHighSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdbff;
}

/** Accumulates tokens, merging neighbours of the same kind to stay cheap. */
function appendToken(tokens: CodeToken[], kind: CodeTokenKind, text: string): void {
  if (!text) {
    return;
  }
  const last = tokens[tokens.length - 1];
  if (last && last.kind === kind) {
    last.text += text;
    return;
  }
  tokens.push({ kind, text });
}

/**
 * Tokenize a single source line. Never throws, never returns null: unparsable
 * characters simply fall through as `plain`, so a half-streamed line still
 * renders.
 */
export function tokenizeCodeLine(line: string, lang?: string): CodeToken[] {
  const tokens: CodeToken[] = [];
  if (!line) {
    return tokens;
  }
  const spec = specFor(lang);
  let expectType = false;
  let expectFunction = false;
  let index = 0;

  while (index < line.length) {
    const char = line[index] ?? "";

    // Block comment: consumed up to the closing marker (or end of line).
    let inBlock = false;
    for (const [open, close] of spec.blockComments) {
      if (line.startsWith(open, index)) {
        const closeAt = line.indexOf(close, index + open.length);
        const end = closeAt === -1 ? line.length : closeAt + close.length;
        appendToken(tokens, "comment", line.slice(index, end));
        index = end;
        inBlock = true;
        break;
      }
    }
    if (inBlock) {
      continue;
    }

    // Line comment: everything left on this line is a comment.
    const lineMarker = spec.lineComments.find((marker) => line.startsWith(marker, index));
    if (lineMarker) {
      appendToken(tokens, "comment", line.slice(index));
      break;
    }

    if (char === '"' || char === "'" || char === "`") {
      let end = index + 1;
      while (end < line.length) {
        const inner = line[end];
        if (inner === "\\") {
          end += 2;
          continue;
        }
        end += 1;
        if (inner === char) {
          break;
        }
      }
      appendToken(tokens, "string", line.slice(index, Math.min(end, line.length)));
      index = Math.min(end, line.length);
      continue;
    }

    const numberMatch = NUMBER_RE.exec(line.slice(index));
    if (numberMatch && (char >= "0" && char <= "9")) {
      appendToken(tokens, "number", numberMatch[0]);
      index += numberMatch[0].length;
      continue;
    }

    if (IDENT_START.test(char)) {
      let end = index + 1;
      while (end < line.length && IDENT_PART.test(line[end] ?? "")) {
        end += 1;
      }
      const word = line.slice(index, end);
      let kind: CodeTokenKind = "variable";
      if (spec.keywords.has(word)) {
        kind = "keyword";
      } else if (spec.types.has(word)) {
        kind = "type";
      } else if (expectFunction) {
        kind = "function";
      } else if (expectType) {
        kind = "type";
      } else if (/^[A-Z]/.test(word)) {
        kind = "type";
      } else {
        // A bare name followed by `(` reads as a call, like an IDE would paint it.
        let look = end;
        while (look < line.length && (line[look] === " " || line[look] === "\t")) {
          look += 1;
        }
        if (line[look] === "(") {
          kind = "function";
        }
      }
      appendToken(tokens, kind, word);
      expectType = kind === "keyword" && TYPE_INTRODUCERS.has(word);
      expectFunction = kind === "keyword" && FUNCTION_INTRODUCERS.has(word);
      index = end;
      continue;
    }

    if (OPERATORS.includes(char)) {
      let end = index + 1;
      while (end < line.length && OPERATORS.includes(line[end] ?? "")) {
        end += 1;
      }
      appendToken(tokens, "operator", line.slice(index, end));
      index = end;
      continue;
    }

    // Anything else (whitespace, punctuation, astral chars) stays plain.
    const code = line.charCodeAt(index);
    const step = isHighSurrogate(code) && index + 1 < line.length ? 2 : 1;
    appendToken(tokens, "plain", line.slice(index, index + step));
    index += step;
  }

  return tokens;
}

/** One rendered row of a code / command preview. */
export interface NumberedCodeLine {
  /** Gutter label (`318`), or null when the source had no line numbers. */
  lineNo: string | null;
  /** The code text with the gutter prefix stripped, so copy stays clean. */
  text: string;
}

/**
 * `318\tconst x = 1` (Read tool) and `1460: const x = 1` (grep / editor
 * dumps) both carry their line number inside the payload. Split it out so the
 * number can live in its own `user-select: none` gutter instead of leaking
 * into the user's clipboard. Plain command output stays untouched.
 */
const NUMBERED_LINE_RE = /^(\s*)(\d{1,7})(\t|:\s?|\s\|\s|→| {2,})(.*)$/;

export function parseNumberedCodeLines(raw: string): NumberedCodeLine[] {
  if (!raw) {
    return [];
  }
  const lines = raw.split(/\r?\n/);
  // A single stray `12: something` is more likely a timestamp than a gutter, so
  // only treat the payload as numbered when every non-blank line agrees.
  const numbered = lines.every((line) => line.trim().length === 0 || NUMBERED_LINE_RE.test(line));
  return lines.map((line) => {
    if (!numbered) {
      return { lineNo: null, text: line };
    }
    const match = NUMBERED_LINE_RE.exec(line);
    if (!match) {
      return { lineNo: null, text: line };
    }
    return { lineNo: match[2] ?? null, text: match[4] ?? "" };
  });
}

/** The slice of a chat action the intent header needs. */
export interface ActionIntentSource {
  kind?: string;
  tool?: string;
  target?: string;
  summary?: string;
}

const READ_TOOLS: ReadonlySet<string> = new Set(["read", "readfile", "view", "open"]);
const SEARCH_TOOLS: ReadonlySet<string> = new Set([
  "grep",
  "glob",
  "search",
  "ripgrep",
  "find",
  "websearch",
  "webfetch",
]);
const SHELL_TOOLS: ReadonlySet<string> = new Set([
  "cmd",
  "powershell",
  "pwsh",
  "bash",
  "shell",
  "terminal",
  "sandboxexec",
]);

/** `第 300–509 行` from a `path:300-509` / `path#L300-L509` style target. */
const LINE_RANGE_RE = /^(.*?)(?:[:#]L?)(\d+)(?:\s*[-–~]\s*L?(\d+))?$/;

function splitLineRange(target: string): { file: string; range: string } {
  const match = LINE_RANGE_RE.exec(target.trim());
  if (!match || !match[1]) {
    return { file: target.trim(), range: "" };
  }
  const from = match[2];
  const to = match[3];
  if (to && to !== from) {
    return { file: match[1], range: `第 ${from}–${to} 行` };
  }
  return { file: match[1], range: `第 ${from} 行` };
}

function baseName(path: string): string {
  const cleaned = path.replace(/[\\/]+$/, "");
  const parts = cleaned.split(/[\\/]/);
  return parts[parts.length - 1] || cleaned;
}

/**
 * Human intent for a process card header — `读取 petWindow.ts · 第 300–509 行`
 * instead of a bare filename, so the collapsed card explains itself.
 */
export function formatActionIntent(action: ActionIntentSource): string {
  const summary = (action.summary ?? "").trim();
  const tool = (action.tool ?? "").trim().toLowerCase();
  const kind = (action.kind ?? "").trim().toLowerCase();
  const target = (action.target ?? "").trim();

  if (summary) {
    return summary;
  }

  const isShell = SHELL_TOOLS.has(tool) || kind === "run";
  const isRead =
    !isShell && (READ_TOOLS.has(tool) || (kind === "analyze" && !SEARCH_TOOLS.has(tool)));
  if (isRead && target) {
    const { file, range } = splitLineRange(target);
    const label = `读取 ${baseName(file)}`;
    return range ? `${label} · ${range}` : label;
  }

  if (SEARCH_TOOLS.has(tool)) {
    return target ? `搜索代码 · ${target}` : "搜索代码";
  }

  if (isShell) {
    return target ? `执行命令 · ${target}` : "执行命令";
  }

  if (kind === "edit" && target) {
    return `修改 ${baseName(target)}`;
  }

  if (kind === "think") {
    return target ? `思考 · ${target}` : "思考";
  }

  return target || tool || "处理中";
}
