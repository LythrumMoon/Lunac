/**
 * Lightweight toast queue for shared chrome. Mirrors the Flutter SnackBar
 * theme (surfaceHover base, hairline border, 8px radius) and auto-dismisses
 * after three seconds unless the caller overrides `duration`.
 */

import { useCallback, useEffect, useRef, useState } from "react";

export type ToastSeverity = "info" | "success" | "warning" | "danger";

export interface ToastItem {
  id: number;
  message: string;
  severity: ToastSeverity;
  duration: number;
}

export interface ToastOptions {
  severity?: ToastSeverity;
  duration?: number;
}

export interface ToastQueue {
  toasts: ToastItem[];
  push: (message: string, options?: ToastOptions) => number;
  dismiss: (id: number) => void;
  clear: () => void;
}

export function useToastQueue(): ToastQueue {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const nextId = useRef(1);

  const dismiss = useCallback((id: number) => {
    setToasts((current) => current.filter((toast) => toast.id !== id));
  }, []);

  const push = useCallback((message: string, options?: ToastOptions) => {
    const id = nextId.current;
    nextId.current += 1;
    const item: ToastItem = {
      id,
      message,
      severity: options?.severity ?? "info",
      duration: options?.duration ?? 3000,
    };
    setToasts((current) => [...current, item]);
    return id;
  }, []);

  const clear = useCallback(() => setToasts([]), []);

  return { toasts, push, dismiss, clear };
}

export interface ToastProps {
  item: ToastItem;
  onDismiss: (id: number) => void;
}

export function Toast({ item, onDismiss }: ToastProps) {
  useEffect(() => {
    if (item.duration <= 0) {
      return;
    }
    const timer = window.setTimeout(() => onDismiss(item.id), item.duration);
    return () => window.clearTimeout(timer);
  }, [item.duration, item.id, onDismiss]);

  return (
    <div className="lunac-toast" data-severity={item.severity} role="status" aria-live="polite">
      <span className="lunac-toast__message">{item.message}</span>
      <button
        type="button"
        className="lunac-toast__dismiss"
        aria-label="关闭提示"
        title="关闭提示"
        onClick={() => onDismiss(item.id)}
      >
        ×
      </button>
    </div>
  );
}

export interface ToastViewportProps {
  toasts: ToastItem[];
  onDismiss: (id: number) => void;
}

export function ToastViewport({ toasts, onDismiss }: ToastViewportProps) {
  return (
    <div className="lunac-toast-viewport">
      {toasts.map((toast) => (
        <Toast key={toast.id} item={toast} onDismiss={onDismiss} />
      ))}
    </div>
  );
}
