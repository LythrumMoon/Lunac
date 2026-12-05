/**
 * Cross-platform path canonicalisation (EM-06).
 *
 * Windows keys are case-insensitive: separators become `\` and every character
 * is lowercased. POSIX keys keep their case and use `/`. The rules are pure
 * (no IO, no symlink resolution) so the same file always produces one key.
 */

export type PathPlatform = "win32" | "posix";

export interface CanonicalPathOptions {
  /** Workspace root used to resolve relative paths. */
  workspace?: string;
  /** Override platform detection (tests / cross-platform comparison). */
  platform?: PathPlatform;
}

const WINDOWS_ABSOLUTE = /^[A-Za-z]:[\\/]/;
const UNC_PREFIX = /^\\\\/;

export function isAbsoluteFilePath(input: string): boolean {
  const path = input.trim();
  return (
    path.startsWith("\\\\") ||
    path.startsWith("//") ||
    WINDOWS_ABSOLUTE.test(path) ||
    path.startsWith("/")
  );
}

export function detectPathPlatform(input: string): PathPlatform {
  const path = input.trim();
  if (WINDOWS_ABSOLUTE.test(path) || UNC_PREFIX.test(path)) {
    return "win32";
  }
  if (path.startsWith("/") && !path.startsWith("//")) {
    return "posix";
  }
  // Relative paths carry no platform marker; Lunac's primary shell is Windows.
  return "win32";
}

function collapseSeparators(path: string, separator: string): string {
  const prefix = separator === "/" ? "//" : "\\\\";
  let body = path;
  let leading = "";
  if (body.startsWith(prefix)) {
    leading = prefix;
    body = body.slice(prefix.length);
  }
  const escaped = separator === "\\" ? /\\{2,}/g : /\/{2,}/g;
  return leading + body.replace(escaped, separator);
}

function trimTrailing(path: string, separator: string): string {
  let text = path;
  while (text.length > 1 && text.endsWith(separator)) {
    // Keep drive roots (`c:\`) and POSIX root (`/`) intact.
    if (separator === "\\" && /^[a-zA-Z]:\\$/.test(text)) {
      break;
    }
    if (separator === "\\" && UNC_PREFIX.test(text) && text.split("\\").length <= 4) {
      break;
    }
    text = text.slice(0, -1);
  }
  return text;
}

function joinWorkspace(path: string, workspace: string, separator: string): string {
  const root = trimTrailing(workspace, separator);
  if (!root || isAbsoluteFilePath(path)) {
    return path;
  }
  return `${root}${separator}${path}`;
}

/** Canonical key used for "is this the same file" comparisons. */
export function canonicalPath(input: string, options: CanonicalPathOptions = {}): string {
  const platform = options.platform ?? detectPathPlatform(input);
  const separator = platform === "win32" ? "\\" : "/";
  let text = input.trim();
  if (!text) {
    return "";
  }

  const workspace = (options.workspace ?? "").trim();
  const normalizedWorkspace = workspace
    ? trimTrailing(collapseSeparators(workspace.replace(/[\\/]/g, separator), separator), separator)
    : "";
  if (normalizedWorkspace) {
    text = joinWorkspace(text, normalizedWorkspace, separator);
  }

  text = collapseSeparators(text.replace(/[\\/]/g, separator), separator);
  text = trimTrailing(text, separator);
  return platform === "win32" ? text.toLowerCase() : text;
}

/** Short path relative to `workspace` for UI labels; falls back to the input. */
export function displayRelativePath(
  input: string,
  workspace = "",
  platform?: PathPlatform,
): string {
  const resolvedPlatform = platform ?? detectPathPlatform(input);
  const key = canonicalPath(input, { workspace, platform: resolvedPlatform });
  const root = canonicalPath(workspace, { platform: resolvedPlatform });
  if (!root || key === root) {
    return input.trim();
  }
  const separator = resolvedPlatform === "win32" ? "\\" : "/";
  const prefix = root.endsWith(separator) ? root : `${root}${separator}`;
  if (!key.startsWith(prefix) || key.length <= prefix.length) {
    return input.trim();
  }
  return input
    .trim()
    .replace(/[\\/]/g, separator)
    .slice(prefix.length);
}

const BUILD_OR_CACHE = new Set([
  "target",
  "build",
  ".git",
  ".dart_tool",
  ".gradle",
  "node_modules",
  "ephemeral",
  ".idea",
  "tool-outputs",
  "scratch",
  "conclusions",
  ".cargo",
  ".rustup",
  ".pub-cache",
  "__pycache__",
  ".venv",
  "venv",
]);

/** True when the path lives inside a build / cache directory. */
export function isBuildOrCachePath(input: string): boolean {
  const key = canonicalPath(input);
  if (!key) {
    return false;
  }
  return key.split("\\").some((segment) => BUILD_OR_CACHE.has(segment));
}
