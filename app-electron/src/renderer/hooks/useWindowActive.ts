import { useEffect, useState } from "react";

/**
 * Batch P2: global window-active hook.
 *
 * Combines Chromium's `document.hidden` (`visibilitychange`) with the main
 * process `window:visibility` push (show / hide / minimize / restore) so
 * renderer windows can stop polling and animation work the instant they are
 * hidden or minimized. It also mirrors the state onto
 * `document.documentElement.dataset.windowHidden` so global CSS can pause
 * animations for every window.
 */
function readDocumentHidden(): boolean {
  return typeof document !== "undefined" && document.hidden === true;
}

export function useWindowActive(): boolean {
  const [documentHidden, setDocumentHidden] = useState(readDocumentHidden);
  const [ipcVisible, setIpcVisible] = useState(true);

  useEffect(() => {
    if (typeof document === "undefined") {
      return;
    }
    const onVisibility = () => setDocumentHidden(document.hidden === true);
    onVisibility();
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, []);

  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    const bridge = window.lunac;
    const off = bridge?.onWindowVisibility?.((payload) => {
      if (!payload || typeof payload.visible !== "boolean") {
        return;
      }
      // Some windows (pet-console) also receive pet-display visibility pushes;
      // only react to our own window kind when both sides know it.
      const currentKind = bridge?.windowKind;
      if (payload.kind && currentKind && payload.kind !== currentKind) {
        return;
      }
      setIpcVisible(payload.visible);
    });
    return () => off?.();
  }, []);

  const active = !documentHidden && ipcVisible;

  useEffect(() => {
    if (typeof document === "undefined") {
      return;
    }
    document.documentElement.dataset.windowHidden = active ? "false" : "true";
  }, [active]);

  return active;
}
