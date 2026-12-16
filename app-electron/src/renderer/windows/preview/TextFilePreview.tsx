/**
 * Text / source file tab for the preview workspace.
 *
 * Opening a file used to leave the pane with nothing but the path printed in a
 * placeholder: `lunac:read-file-preview` truncates at 4 KB because it feeds
 * launcher chips, so the pane never had a body to show. This reads the whole
 * file through `lunac:read-file-text` (1 MB ceiling, truncation flagged) and
 * hands it to `MonacoFileView`, whose plain-textarea fallback still renders the
 * content when Monaco cannot load.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { daemonPostJson } from "../../api/daemonBridge";
import { MonacoFileView } from "./MonacoFileView";

export interface FileTextReadResult {
  kind: "text" | "binary" | "missing" | "directory";
  content: string;
  size: number;
  truncated: boolean;
}

export type FileTextReader = (path: string) => Promise<FileTextReadResult>;

type BridgeHost = { lunac?: { readFileText?: FileTextReader } };

/** Preload bridge reader, or `undefined` in a plain browser / test render. */
export function bridgeFileTextReader(): FileTextReader | undefined {
  if (typeof window === "undefined") {
    return undefined;
  }
  const read = (window as unknown as BridgeHost).lunac?.readFileText;
  return typeof read === "function" ? read : undefined;
}

/** `1.4 KB` / `912 B` / `2.3 MB` -- one decimal only where it helps. */
export function formatFileSize(size: number): string {
  const bytes = Number.isFinite(size) ? Math.max(0, Math.trunc(size)) : 0;
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    const kb = bytes / 1024;
    return `${kb < 10 ? kb.toFixed(1) : Math.round(kb)} KB`;
  }
  const mb = bytes / (1024 * 1024);
  return `${mb < 10 ? mb.toFixed(1) : Math.round(mb)} MB`;
}

function fileNameOf(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : path;
}

type LoadState =
  | { status: "loading" }
  | { status: "ready"; path: string; text: string; size: number; truncated: boolean }
  | { status: "notice"; message: string };

export interface TextFilePreviewProps {
  path: string;
  className?: string;
  /** Injected reader (tests / hosts without the preload bridge). */
  readFile?: FileTextReader;
  /**
   * Legacy `modifiedFiles` rows stored a bare file name (`petWindow.ts`).
   * Reading those fails, so the panel asks the host for the real path once and
   * retries before it reports the file as missing.
   */
  resolvePath?: (bareName: string) => Promise<string | null> | string | null;
  /** Reports the resolved real path so the host can repair its own list. */
  onResolved?: (resolved: string) => void;
}

const NO_BRIDGE_MESSAGE = "当前窗口没有文件读取通道，无法显示文件内容";

export function TextFilePreview({
  path,
  className,
  readFile,
  resolvePath,
  onResolved,
}: TextFilePreviewProps) {
  const [state, setState] = useState<LoadState>({ status: "loading" });
  const [reloadToken, setReloadToken] = useState(0);
  const reader = useMemo(() => readFile ?? bridgeFileTextReader(), [readFile]);
  /**
   * Both callbacks are held in refs: callers pass inline arrows, and keying the
   * read effect on their identity would re-read the file on every render.
   */
  const resolvePathRef = useRef(resolvePath);
  resolvePathRef.current = resolvePath;
  const onResolvedRef = useRef(onResolved);
  onResolvedRef.current = onResolved;

  useEffect(() => {
    let alive = true;
    if (!path) {
      setState({ status: "notice", message: "没有可显示的文件路径" });
      return () => {
        alive = false;
      };
    }
    if (!reader) {
      setState({ status: "notice", message: NO_BRIDGE_MESSAGE });
      return () => {
        alive = false;
      };
    }
    setState({ status: "loading" });
    void (async () => {
      try {
        let target = path;
        let result = await reader(target);
        if (!alive) {
          return;
        }
        // A bare file name can never be read on its own; look the real path up
        // in the workspace once and retry before calling it missing.
        if (result?.kind === "missing" && resolvePathRef.current) {
          const resolved = await resolvePathRef.current(target);
          if (!alive) {
            return;
          }
          if (resolved && resolved !== target) {
            target = resolved;
            result = await reader(target);
            if (!alive) {
              return;
            }
            if (result?.kind === "text") {
              onResolvedRef.current?.(resolved);
            }
          }
        }
        if (result?.kind === "text") {
          setState({
            status: "ready",
            path: target,
            text: result.content,
            size: result.size,
            truncated: Boolean(result.truncated),
          });
          return;
        }
        if (result?.kind === "directory") {
          setState({ status: "notice", message: "这是一个目录，请在文件树中展开" });
          return;
        }
        if (result?.kind === "missing") {
          setState({
            status: "notice",
            message: result.content?.trim() ? result.content : "文件不存在或无法读取",
          });
          return;
        }
        setState({
          status: "notice",
          message: result?.content?.trim() || "此文件是二进制内容，无法按文本显示",
        });
      } catch (error) {
        if (!alive) {
          return;
        }
        setState({
          status: "notice",
          message: error instanceof Error && error.message ? error.message : "无法读取该文件",
        });
      }
    })();
    return () => {
      alive = false;
    };
  }, [path, reader, reloadToken]);

  const reload = useCallback(() => setReloadToken((value) => value + 1), []);
  const ready = state.status === "ready";
  /** The real path once the fallback matched a bare file name. */
  const effectivePath = ready ? state.path : path;
  const reveal = useCallback(() => {
    void daemonPostJson("/api/core/fs/reveal", { path: effectivePath }).catch(() => {});
  }, [effectivePath]);

  return (
    <section
      className={className ? `lunac-text-preview ${className}` : "lunac-text-preview"}
      data-testid="text-file-preview"
      data-path={effectivePath}
      data-status={state.status}
    >
      <header className="lunac-text-preview__bar">
        <span className="lunac-text-preview__name" title={effectivePath}>
          {fileNameOf(effectivePath)}
        </span>
        <span className="lunac-text-preview__size" data-testid="text-file-preview-size">
          {ready ? formatFileSize(state.size) : ""}
        </span>
        <span className="lunac-text-preview__spacer" />
        <button
          type="button"
          className="lunac-text-preview__button"
          onClick={reload}
          disabled={!effectivePath}
        >
          重新载入
        </button>
        <button
          type="button"
          className="lunac-text-preview__button"
          onClick={reveal}
          disabled={!effectivePath}
        >
          在文件夹中显示
        </button>
      </header>

      {ready && state.truncated ? (
        <div className="lunac-preview-banner" role="status">
          文件超过 1 MB，仅显示开头部分
        </div>
      ) : null}

      <div className="lunac-text-preview__body">
        {ready ? (
          <MonacoFileView path={effectivePath} value={state.text} readOnly showHeader={false} />
        ) : state.status === "loading" ? (
          <div className="lunac-text-preview__notice" data-testid="text-file-preview-loading">
            正在读取…
          </div>
        ) : (
          <div className="lunac-text-preview__notice" data-testid="text-file-preview-notice">
            {state.message}
          </div>
        )}
      </div>
    </section>
  );
}
