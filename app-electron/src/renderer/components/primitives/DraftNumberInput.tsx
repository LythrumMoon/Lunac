/**
 * Unified draft-based numeric input (FE-1 primitive 1/4).
 *
 * Rules that make one input feel the same everywhere:
 *   - `type="text"` + `inputMode="decimal"` (never `type="number"`: it silently
 *     blanks the field on `-` / `.` and reports `""` mid-composition).
 *   - While focused the field owns a raw `draft` string, so `""`, `"-"`, `"+"`,
 *     `"."`, `"-."`, `"-0."` all survive and the value never snaps back to `0`.
 *   - Any legal finite number commits immediately (clamped to `min` / `max`);
 *     Enter commits and normalises, Escape restores the value from focus time,
 *     and blur restores the last valid value when the draft is empty or illegal.
 *
 * The committed value always wins once the field is unfocused, so external
 * updates (slider, store reload) repaint the visible number.
 */

import {
  useEffect,
  useRef,
  useState,
  type ChangeEvent,
  type KeyboardEvent,
} from "react";

export interface DraftNumberInputProps {
  value: number;
  onCommit: (value: number) => void;
  min?: number;
  max?: number;
  /** Called after Escape rolled the field back to its focus-time value. */
  onCancel?: () => void;
  placeholder?: string;
  disabled?: boolean;
  className?: string;
  ariaLabel?: string;
  id?: string;
  /** Element id of an outside description (aria-describedby). */
  describedBy?: string;
}

/**
 * A complete finite numeric literal, or `null` while the draft is still
 * half-typed. `""`, `"-"`, `"+"`, `"."`, `"-."`, `"-0."` and `"5."` all return
 * `null` (a trailing dot is an unfinished fraction), so nothing is committed —
 * and nothing snaps back to `0` — mid-edit.
 */
export function parseDraftNumber(draft: string): number | null {
  const trimmed = draft.trim();
  if (!/^[+-]?(?:\d+(?:\.\d+)?|\.\d+)$/.test(trimmed)) {
    return null;
  }
  const parsed = Number(trimmed);
  return Number.isFinite(parsed) ? parsed : null;
}

/** Clamp into `[min, max]`; missing bounds are left open. */
export function clampDraftNumber(
  value: number,
  min: number | undefined,
  max: number | undefined,
): number {
  let out = value;
  if (min !== undefined && out < min) {
    out = min;
  }
  if (max !== undefined && out > max) {
    out = max;
  }
  // `-0` would render as "-0"; keep the canonical zero.
  return Object.is(out, -0) ? 0 : out;
}

/** Canonical text for a committed value (no float noise, no `-0`). */
export function formatDraftNumber(value: number): string {
  if (!Number.isFinite(value)) {
    return "";
  }
  const normalized = Object.is(value, -0) ? 0 : value;
  return String(normalized);
}

export function DraftNumberInput({
  value,
  onCommit,
  min,
  max,
  onCancel,
  placeholder,
  disabled = false,
  className,
  ariaLabel,
  id,
  describedBy,
}: DraftNumberInputProps) {
  const [draft, setDraft] = useState(() => formatDraftNumber(value));
  const [focused, setFocused] = useState(false);
  /** Value the field held when focus arrived — what Escape rolls back to. */
  const focusValueRef = useRef(value);

  // External updates (slider drag, store reload) repaint the visible text, but
  // never while the user is mid-edit on a draft of their own.
  useEffect(() => {
    if (!focused) {
      setDraft(formatDraftNumber(value));
    }
  }, [focused, value]);

  const commit = (next: number): void => {
    const clamped = clampDraftNumber(next, min, max);
    onCommit(clamped);
    setDraft(formatDraftNumber(clamped));
  };

  const handleChange = (event: ChangeEvent<HTMLInputElement>): void => {
    const next = event.target.value;
    setDraft(next);
    const parsed = parseDraftNumber(next);
    if (parsed === null) {
      // Half-typed (`-`, `.`, `-0.`) or emptied: keep the draft, commit nothing.
      return;
    }
    onCommit(clampDraftNumber(parsed, min, max));
  };

  const handleFocus = (): void => {
    focusValueRef.current = value;
    setFocused(true);
    setDraft(formatDraftNumber(value));
  };

  const handleBlur = (): void => {
    setFocused(false);
    const parsed = parseDraftNumber(draft);
    if (parsed === null) {
      // Empty or illegal: restore the last valid value, never `0`.
      setDraft(formatDraftNumber(value));
      return;
    }
    commit(parsed);
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLInputElement>): void => {
    if (event.key === "Escape") {
      event.preventDefault();
      const original = clampDraftNumber(focusValueRef.current, min, max);
      onCommit(original);
      setDraft(formatDraftNumber(original));
      onCancel?.();
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      const parsed = parseDraftNumber(draft);
      if (parsed === null) {
        setDraft(formatDraftNumber(value));
        return;
      }
      commit(parsed);
    }
  };

  return (
    <input
      id={id}
      type="text"
      inputMode="decimal"
      autoComplete="off"
      spellCheck={false}
      className={
        className ? `lunac-draft-number ${className}` : "lunac-draft-number"
      }
      value={draft}
      placeholder={placeholder}
      disabled={disabled}
      aria-label={ariaLabel}
      aria-describedby={describedBy}
      data-focused={focused ? "true" : "false"}
      onChange={handleChange}
      onFocus={handleFocus}
      onBlur={handleBlur}
      onKeyDown={handleKeyDown}
    />
  );
}
