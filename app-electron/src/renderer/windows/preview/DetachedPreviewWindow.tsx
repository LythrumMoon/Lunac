/**
 * F4: standalone detached preview window surface.
 *
 * Rendered by `WindowRouter` when `#/preview-detached?path=&title=&kind=&url=`
 * is loaded in a torn-out frameless dark BrowserWindow. Reuses the existing
 * preview renderers; the title bar offers 「收回主窗口」 which hands the tab
 * payload back to the main AI window and closes this window.
 */

import { useEffect, useMemo, useState } from "react";

import {
  parseDetachedPayload,
  type DetachedPreviewPayload,
} from "../../../shared/detachedPreviewPayload";
import { ImagePreview, isPreviewImagePath } from "./ImagePreview";
import { MarkdownPreview } from "./MarkdownPreview";
import { TextFilePreview } from "./TextFilePreview";
import { UrlPreview } from "./UrlPreview";

type LunacBridge = {
  reattachPreviewTab?: (payload: DetachedPreviewPayload) => Promise<boolean>;
  detachedWindowAction?: (action: "minimize" | "close" | "hide") => Promise<boolean>;
  readFileText?: (
    path: string,
  ) => Promise<{ kind: "text" | "binary" | "missing" | "directory"; content: string }>;
};

function bridge(): LunacBridge | undefined {
  return (window as unknown as { lunac?: LunacBridge }).lunac;
}

/** Markdown files render through `MarkdownPreview`, never Monaco. */
export function isMarkdownPath(path: string): boolean {
  const clean = (path ?? "").split(/[?#]/, 1)[0].toLowerCase();
  return clean.endsWith(".md") || clean.endsWith(".markdown") || clean.endsWith(".mdx");
}

/** Read a markdown file's body through the preload bridge (1 MB cap there). */
export function useMarkdownText(path: string, enabled: boolean): string {
  const [text, setText] = useState("");
  useEffect(() => {
    if (!enabled || !path) {
      setText("");
      return;
    }
    let alive = true;
    void bridge()
      ?.readFileText?.(path)
      .then((result) => {
        if (alive && result && (result.kind === "text" || result.kind === "binary")) {
          setText(result.content ?? "");
        }
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [enabled, path]);
  return text;
}

/** Which renderer a payload needs. Pure so the gesture tests can assert it. */
export function detachedBodyKind(
  payload: DetachedPreviewPayload,
): "url" | "image" | "markdown" | "text" {
  if (payload.kind === "url" || payload.url) {
    return "url";
  }
  const path = payload.path ?? "";
  if (isPreviewImagePath(path)) {
    return "image";
  }
  if (isMarkdownPath(path)) {
    return "markdown";
  }
  return "text";
}

export function DetachedPreviewWindow({
  initialHash,
}: {
  initialHash?: string;
} = {}) {
  const payload = useMemo(
    () =>
      parseDetachedPayload(
        initialHash ?? (typeof window !== "undefined" ? window.location.hash : ""),
      ),
    [initialHash],
  );
  const bodyKind = detachedBodyKind(payload);
  const markdownText = useMarkdownText(payload.path ?? "", bodyKind === "markdown");

  // A detached tab is standalone: Esc folds it back into the main window.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        void reattach();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [payload]);

  const reattach = async () => {
    let handled = false;
    try {
      handled = Boolean(
        await bridge()?.reattachPreviewTab?.({
        path: payload.path,
        title: payload.title,
        kind: payload.kind,
        url: payload.url,
        line: payload.line,
        }),
      );
    } catch {
      handled = false;
    }
    // The main process destroys this window on a successful reattach; only
    // fall back to `window.close()` when the bridge could not handle it.
    if (!handled && typeof window !== "undefined" && window.close) {
      window.close();
    }
  };

  const title = payload.title || payload.path || payload.url || "预览";

  return (
    <div className="lunac-detached-preview" data-testid="detached-preview-window">
      <header className="lunac-detached-preview__titlebar" data-testid="detached-preview-titlebar">
        <span className="lunac-detached-preview__glyph" aria-hidden="true">
          <svg
            width="13"
            height="13"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <rect x="3" y="4" width="18" height="16" rx="2" />
            <path d="M3 9h18" />
          </svg>
        </span>
        <span className="lunac-detached-preview__title" title={title}>
          {title}
        </span>
        <button
          type="button"
          className="lunac-detached-preview__reattach"
          data-testid="detached-reattach"
          aria-label="收回主窗口"
          title="收回主窗口"
          onClick={() => void reattach()}
        >
          <svg
            width="13"
            height="13"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M4 4h7v7" />
            <path d="M4 11L13 2" />
            <path d="M20 20h-7v-7" />
            <path d="M20 13l-9 9" />
          </svg>
          <span>收回主窗口</span>
        </button>
        <button
          type="button"
          className="lunac-detached-preview__btn"
          data-testid="detached-minimize"
          aria-label="最小化"
          title="最小化"
          onClick={() => void bridge()?.detachedWindowAction?.("minimize")}
        >
          <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
            <path d="M5 12h14" />
          </svg>
        </button>
        <button
          type="button"
          className="lunac-detached-preview__btn lunac-detached-preview__btn--close"
          data-testid="detached-close"
          aria-label="关闭"
          title="关闭"
          onClick={() => void bridge()?.detachedWindowAction?.("close")}
        >
          <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
            <path d="M6 6l12 12" />
            <path d="M18 6L6 18" />
          </svg>
        </button>
      </header>
      <main className="lunac-detached-preview__body" data-kind={bodyKind}>
        {bodyKind === "url" ? (
          <UrlPreview url={payload.url ?? ""} />
        ) : bodyKind === "image" ? (
          <ImagePreview path={payload.path ?? ""} />
        ) : bodyKind === "markdown" ? (
          <MarkdownPreview text={markdownText} />
        ) : (
          <TextFilePreview path={payload.path ?? ""} />
        )}
      </main>
    </div>
  );
}
