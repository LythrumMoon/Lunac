/**
 * Card navigation targets: path normalization and typed card routing
 * (Wave 5.3 P-UI-NAV-1).
 *
 * Extracted verbatim from ChatStream.tsx (Slice M3) as a pure structural
 * split; every moved symbol keeps its original name, signature and body.
 */

/* ------------------------------------------------------------------ */
/* Wave 5.3 P-UI-NAV-1: typed card navigation.                         */
/* ------------------------------------------------------------------ */

export type CardTargetType = "file" | "directory" | "symbol" | "command" | "url";

/** One clickable path / action surfaced by a chat card. */
export interface CardTarget {
  type: CardTargetType;
  target: string;
  /** 1-based line inside a file / symbol target. */
  line?: number;
}

/** Slash-normalized path without a trailing separator (Windows drive kept). */
export function normalizeCardPath(value: string): string {
  const flat = (value ?? "").replace(/\\/g, "/");
  if (/^[a-zA-Z]:\/$/.test(flat)) {
    return flat.toLowerCase();
  }
  return flat.replace(/\/+$/, "");
}

function isWindowsPath(value: string): boolean {
  return /^[a-zA-Z]:[\\/]/.test(value) || value.includes("\\");
}

/**
 * Path containment used by the out-of-workspace prompt. Normalizes slashes,
 * compares case-insensitively on Windows, and refuses any `..` traversal.
 */
export function isPathInsideWorkspace(targetPath: string, workspaceRoot: string): boolean {
  const rawTarget = (targetPath ?? "").trim();
  const rawRoot = (workspaceRoot ?? "").trim();
  if (!rawTarget || !rawRoot) {
    return false;
  }
  const target = normalizeCardPath(rawTarget);
  const root = normalizeCardPath(rawRoot);
  if (!target || !root) {
    return false;
  }
  if (target.split("/").some((segment) => segment === "..")) {
    return false;
  }
  const windows = isWindowsPath(rawTarget) || isWindowsPath(rawRoot);
  const compareTarget = windows ? target.toLowerCase() : target;
  const compareRoot = windows ? root.toLowerCase() : root;
  if (compareTarget === compareRoot) {
    return true;
  }
  return compareTarget.startsWith(`${compareRoot}/`);
}

/**
 * Ancestor directories from `root` down to `target`'s parent, both included.
 * The target folder itself is excluded: expanding its parents is what makes it
 * visible. Returns `[]` for a target outside the root.
 */
export function workspaceAncestorDirectories(targetPath: string, workspaceRoot: string): string[] {
  if (!isPathInsideWorkspace(targetPath, workspaceRoot)) {
    return [];
  }
  const root = normalizeCardPath(workspaceRoot);
  const target = normalizeCardPath(targetPath);
  const segments = target.slice(root.length).replace(/^\/+/, "").split("/").filter(Boolean);
  const ancestors = [root];
  let current = root;
  for (const segment of segments.slice(0, -1)) {
    current = `${current}/${segment}`;
    ancestors.push(current);
  }
  return ancestors;
}

function looksLikePath(value: string): boolean {
  const flat = value.replace(/\\/g, "/");
  return (
    /^[a-zA-Z]:\//.test(flat) ||
    flat.startsWith("/") ||
    flat.startsWith("./") ||
    flat.startsWith("../") ||
    flat.includes("/")
  );
}

/**
 * Best-effort type for a bare path emitted by markdown: a trailing separator or
 * an extension-less final segment reads as a directory, everything else as a
 * file. Callers that know the kind (changed files, file_change cards) must pass
 * an explicit `CardTarget` instead.
 */
export function inferCardTarget(targetPath: string, line?: number): CardTarget {
  const value = (targetPath ?? "").trim();
  const flat = value.replace(/\\/g, "/");
  const last = flat.split("/").filter(Boolean).pop() ?? "";
  const trailing = /[\\/]$/.test(value);
  const directory = trailing || (!last.includes(".") && looksLikePath(value));
  return { type: directory ? "directory" : "file", target: value, line };
}

export interface CardNavigationHandlers {
  workspaceRoot?: string;
  onOpenCard?: (target: CardTarget) => void;
  onOpenFile?: (path: string, target?: CardTarget) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenUrl?: (url: string) => void;
  onOpenCommand?: (command: string) => void;
}

/**
 * Routes one typed target: a host that owns Preview (`onOpenCard`) always wins,
 * otherwise the legacy per-kind callbacks keep the old behaviour intact.
 */
export function dispatchCardTarget(
  target: CardTarget,
  handlers: CardNavigationHandlers,
): void {
  if (handlers.onOpenCard) {
    handlers.onOpenCard(target);
    return;
  }
  switch (target.type) {
    case "url":
      if (handlers.onOpenUrl) {
        handlers.onOpenUrl(target.target);
      } else {
        // A typed host (Preview) can still open the URL in its own tab.
        handlers.onOpenFile?.(target.target, target);
      }
      return;
    case "command":
      if (handlers.onOpenCommand) {
        handlers.onOpenCommand(target.target);
      } else {
        handlers.onOpenFile?.(target.target, target);
      }
      return;
    case "symbol":
      if (target.line !== undefined && handlers.onOpenDiff) {
        handlers.onOpenDiff(target.target, target.line);
      } else {
        handlers.onOpenFile?.(target.target);
      }
      return;
    case "directory":
      // The extra argument tells the Preview host this is a folder, not a file.
      handlers.onOpenFile?.(target.target, target);
      return;
    case "file":
    default:
      if (target.line !== undefined && handlers.onOpenDiff) {
        handlers.onOpenDiff(target.target, target.line);
      } else {
        handlers.onOpenFile?.(target.target);
      }
  }
}
