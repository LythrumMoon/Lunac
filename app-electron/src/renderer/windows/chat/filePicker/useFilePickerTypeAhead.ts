/**
 * Explorer type-ahead state: the rolling key buffer, the floating prefix capsule
 * and the printable-key guard that keeps text fields untouched.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { TYPE_AHEAD_WINDOW_MS } from "./constants";
import { matchTypeAhead } from "./pathUtils";

export function useFilePickerTypeAhead() {
  const [capsule, setCapsule] = useState("");
  const typeAheadRef = useRef<{ buffer: string; at: number }>({ buffer: "", at: 0 });
  const capsuleTimerRef = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (capsuleTimerRef.current !== null) {
        window.clearTimeout(capsuleTimerRef.current);
      }
    },
    [],
  );

  /** Drops the pending buffer and hides the capsule (used when the dialog reopens). */
  const resetTypeAhead = useCallback(() => {
    setCapsule("");
    typeAheadRef.current = { buffer: "", at: 0 };
  }, []);

  /** Floating prefix capsule, hidden again after the type-ahead window. */
  const flashCapsule = useCallback((text: string) => {
    setCapsule(text);
    if (capsuleTimerRef.current !== null) {
      window.clearTimeout(capsuleTimerRef.current);
      capsuleTimerRef.current = null;
    }
    if (!text) {
      return;
    }
    capsuleTimerRef.current = window.setTimeout(() => {
      setCapsule("");
      capsuleTimerRef.current = null;
    }, TYPE_AHEAD_WINDOW_MS);
  }, []);

  const runTypeAhead = useCallback(
    (
      key: string,
      items: readonly { id: string; name: string }[],
      currentId: string | null,
      onMatch: (id: string) => void,
    ) => {
      const now = Date.now();
      const state = typeAheadRef.current;
      const buffer = now - state.at > TYPE_AHEAD_WINDOW_MS ? key : state.buffer + key;
      const result = matchTypeAhead(items, buffer, currentId);
      typeAheadRef.current = { buffer: result.nextBuffer, at: now };
      flashCapsule(result.nextBuffer);
      if (result.matchId) {
        onMatch(result.matchId);
      }
    },
    [flashCapsule],
  );

  /** Type-ahead only reacts to one printable key, never inside a text field. */
  const typeAheadKey = (event: React.KeyboardEvent): string | null => {
    const target = event.target as HTMLElement | null;
    const tag = target?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || target?.isContentEditable) {
      return null;
    }
    if (event.ctrlKey || event.altKey || event.metaKey) {
      return null;
    }
    return /^[a-zA-Z0-9]$/.test(event.key) ? event.key : null;
  };

  return { capsule, resetTypeAhead, runTypeAhead, typeAheadKey };
}
