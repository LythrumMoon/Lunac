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

/**
 * 修复 2.1-C：把相对路径（`hello-lunac.md`）用当前会话工作区规范拼成绝对路径。
 * 已经是绝对路径的输入原样返回；没有工作区可拼时返回原值，让上层照旧尝试。
 */
export function absolutizeAgainstWorkspace(path: string, workspace?: string): string {
  const raw = (path ?? "").trim();
  if (!raw) {
    return raw;
  }
  const root = (workspace ?? "").trim().replace(/[\\/]+$/, "");
  if (!root) {
    return raw;
  }
  // Windows drive, UNC or POSIX absolute: never rewrite.
  if (/^[a-zA-Z]:[\\/]/.test(raw) || raw.startsWith("\\\\") || raw.startsWith("/")) {
    return raw;
  }
  const separator = root.includes("\\") ? "\\" : "/";
  const relative = raw.replace(/^[\\/]+/, "").replace(/[\\/]+/g, separator);
  return `${root}${separator}${relative}`;
}

/**
 * 修复 2.1-C：daemon 的 `POST /api/core/fs/read` 读取器。无论路径是相对还是绝对
 * 都把 `workspace` 透传下去，服务端在相对路径时按它解析。
 */
export function daemonFileTextReader(workspace?: string): FileTextReader | undefined {
  if (
    typeof window === "undefined" ||
    typeof (window as unknown as { lunac?: { getDaemon?: unknown } }).lunac?.getDaemon !==
      "function"
  ) {
    return undefined;
  }
  return async (path: string): Promise<FileTextReadResult> => {
    try {
      const response = await daemonPostJson<{
        ok?: boolean;
        kind?: string;
        content?: string;
        size?: number;
        truncated?: boolean;
        error?: string;
      }>("/api/core/fs/read", {
        path,
        workspace: workspace || undefined,
      });
      const kind = response?.kind;
      if (kind === "text" || kind === "binary" || kind === "directory") {
        return {
          kind,
          content: typeof response?.content === "string" ? response.content : "",
          size: typeof response?.size === "number" ? response.size : 0,
          truncated: Boolean(response?.truncated),
        };
      }
      if (response?.ok === false || kind === "missing") {
        return {
          kind: "missing",
          content: typeof response?.error === "string" ? response.error : "",
          size: 0,
          truncated: false,
        };
      }
      return {
        kind: "missing",
        content: typeof response?.error === "string" ? response.error : "",
        size: 0,
        truncated: false,
      };
    } catch (error) {
      return {
        kind: "missing",
        content: error instanceof Error ? error.message : "",
        size: 0,
        truncated: false,
      };
    }
  };
}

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
  /**
   * 修复 2.1-C：当前会话工作区。相对路径（`hello-lunac.md`）先按它拼成绝对
   * 路径再读；同时作为 `workspace` 参数透传给 `/api/core/fs/read`。
   */
  workspace?: string;
}

const NO_BRIDGE_MESSAGE = "当前窗口没有文件读取通道，无法显示文件内容";

export function TextFilePreview({
  path,
  className,
  readFile,
  resolvePath,
  onResolved,
  workspace,
}: TextFilePreviewProps) {
  const [state, setState] = useState<LoadState>({ status: "loading" });
  const [reloadToken, setReloadToken] = useState(0);
  /**
   * 修复 2.1-C：宿主可以注入读取器；否则优先用 daemon `/api/core/fs/read`
   * （带 `workspace` 透传），最后才退回预加载桥的 `readFileText`。
   */
  const reader = useMemo(
    () => readFile ?? bridgeFileTextReader() ?? daemonFileTextReader(workspace),
    [readFile, workspace],
  );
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
        // 修复 2.1-C：相对路径先按当前会话工作区拼成绝对路径再读。
        let target = absolutizeAgainstWorkspace(path, workspace);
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
  }, [path, reader, reloadToken, workspace]);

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
