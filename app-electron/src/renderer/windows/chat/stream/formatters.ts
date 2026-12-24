/**
 * Small pure formatters shared by the chat stream: selection excerpts,
 * action / token / elapsed labels and command path splitting.
 *
 * Extracted verbatim from ChatStream.tsx (Slice M3) as a pure structural
 * split; the moved symbols keep their original names and bodies.
 * selectionFromRange() spells its return shape structurally (it mirrors
 * ChatSelection) so this module never imports ChatStream.tsx.
 */

import { isFatalChatError, type ClassifiedChatError } from "../errorClassification";

/** Longest excerpt kept in a quote chip; the rest is dropped, not truncated mid-glyph. */
export const SELECTION_EXCERPT_MAX = 400;

/** Flat, single-spaced excerpt text for a raw DOM selection. */
export function normalizeSelectionText(text: string, max = SELECTION_EXCERPT_MAX): string {
  const flat = text.replace(/\s+/g, " ").trim();
  if (flat.length <= max) {
    return flat;
  }
  return flat.slice(0, max).trimEnd();
}

/** Clip for the chip label only; the full excerpt still travels with the message. */
export function clipExcerpt(text: string, max = 60): string {
  if (text.length <= max) {
    return text;
  }
  return `${text.slice(0, Math.max(0, max - 3)).trimEnd()}...`;
}

let selectionSequence = 0;

export function selectionFromRange(
  range: Range,
  turnId: string,
  turnIndex: number,
  role: "user" | "assistant",
): { id: string; turnId: string; turnIndex: number; role: "user" | "assistant"; excerpt: string } | null {
  const excerpt = normalizeSelectionText(range.toString());
  if (!excerpt) {
    return null;
  }
  selectionSequence += 1;
  return {
    id: `quote-${turnId}-${selectionSequence}`,
    turnId,
    turnIndex,
    role,
    excerpt,
  };
}

/**
 * A failed turn frequently streams the raw failure text as its answer, so the
 * answer bubble and the error card print the exact same paragraph twice. Hide
 * the bubble when the answer is empty, equals the technical / explanation text,
 * or is wholly contained in the technical text.
 */
export function answerSuppressedByError(
  answer: string,
  error: ClassifiedChatError | undefined,
): boolean {
  const body = (answer ?? "").trim();
  if (!error) {
    return false;
  }
  // Tool / recoverable errors are rendered in the timeline, not as a fatal
  // ChatErrorCard — never swallow a valid assistant answer for them.
  if (!isFatalChatError(error)) {
    return false;
  }
  if (!body) {
    return true;
  }
  const technical = (error.technical ?? "").trim();
  const explanation = (error.explanation ?? "").trim();
  if (body === technical || body === explanation) {
    return true;
  }
  return technical.length > 0 && technical.includes(body);
}

export function formatElapsed(ms: number | undefined): string {
  if (ms === undefined || !Number.isFinite(ms) || ms < 0) {
    return "";
  }
  if (ms < 60_000) {
    return `${(ms / 1000).toFixed(1)}s`;
  }
  const seconds = Math.floor(ms / 1000);
  return `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, "0")}s`;
}

/** Compact token count for the answer toolbar: `850 tok` / `12.4k tok`. */
export function formatTokenCount(tokens: number | undefined): string {
  if (tokens === undefined || !Number.isFinite(tokens)) {
    return "";
  }
  const value = Math.max(0, Math.round(tokens));
  if (value < 1000) {
    return `${value} tok`;
  }
  return `${(value / 1000).toFixed(1)}k tok`;
}

/** One path-shaped token inside a command line (drive path or POSIX segment). */
const COMMAND_PATH_PATTERN =
  /(?:[A-Za-z]:[\\/][^\s"'`<>|]*|(?:\.{0,2}[\\/])?[\w.@-]+(?:[\\/][\w.@-]+)+\.[A-Za-z0-9]{1,8})/g;

/**
 * Split a command line into plain text and path runs so the renderer can color
 * paths semantically (`--lunac-path-yellow`) without touching the raw text.
 */
export function splitCommandPaths(
  command: string,
): Array<{ text: string; isPath: boolean }> {
  const source = command ?? "";
  const parts: Array<{ text: string; isPath: boolean }> = [];
  let cursor = 0;
  for (const match of source.matchAll(COMMAND_PATH_PATTERN)) {
    const start = match.index ?? 0;
    const value = match[0];
    if (start > cursor) {
      parts.push({ text: source.slice(cursor, start), isPath: false });
    }
    parts.push({ text: value, isPath: true });
    cursor = start + value.length;
  }
  if (cursor < source.length) {
    parts.push({ text: source.slice(cursor), isPath: false });
  }
  return parts;
}
