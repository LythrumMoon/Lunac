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
import { WorkspacePathBar, type WorkspaceFileEntry } from "./WorkspacePathBar";

export interface FileTextReadResult {
  kind: "text" | "binary" | "missing" | "directory";
  content: string;
  size: number;
  truncated: boolean;
}

export type FileTextReader = (path: string) => Promise<FileTextReadResult>;

type BridgeHost = {
  lunac?: {
    readFileText?: FileTextReader;
    /** 预览区「在文件夹中显示」（主进程走原生 `shell.showItemInFolder`）。 */
    revealInFolder?: (path: string) => Promise<boolean>;
  };
};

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

/**
 * 自动美化的触发门槛：文件里**最长的一行**超过它就值得 JSON 美化。
 * 156 KB 的压缩 `.motion3.json` 只有一条几万字符的长行，正是这种情况。
 */
const AUTO_FORMAT_MAX_LINE = 2000;
/**
 * 单行超过它就**必须**开自动换行：Monaco 渲染一行十几万字符会把主线程冻死
 * （用户点开就卡住）。换行只是视图，不改文件内容。
 */
const FORCE_WRAP_MAX_LINE = 4000;
/** 自动美化的体积上限：再大的文件单是 `JSON.parse` 自己就会卡。 */
const AUTO_FORMAT_MAX_BYTES = 2 * 1024 * 1024;

/** 最长一行的字符数（不分配新数组，2 MB 的文件也只扫一遍）。 */
export function longestLineLength(text: string): number {
  let longest = 0;
  let current = 0;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text.charCodeAt(i);
    if (ch === 10 || ch === 13) {
      if (current > longest) {
        longest = current;
      }
      current = 0;
    } else {
      current += 1;
    }
  }
  return current > longest ? current : longest;
}

export interface PreviewTextPlan {
  /** 真正交给编辑器的文本：单行压缩 JSON 会被美化（只读预览，原文件不动）。 */
  text: string;
  /** 是否走了自动美化（界面据此显示「原文件未改动」提示条）。 */
  autoFormatted: boolean;
  /** 是否必须强制换行（超长单行 + 不是合法 JSON）。 */
  forceWrap: boolean;
}

/**
 * 决定「拿什么文本、怎么显示」的纯函数（不碰磁盘、不改文件）。
 *
 *  · `*.json`（含 `.motion3.json` / `.model3.json` / `.vtube.json`）+ 体积 ≤ 2 MB +
 *    最长行 > 2000 ⇒ 尝试 `JSON.stringify(JSON.parse(raw), null, 2)`，成功就用美化后的
 *    多行文本（`autoFormatted`），原文件一个字节都不改；
 *  · 不是 JSON 或解析失败，但最长行 > 4000 ⇒ `forceWrap`（编辑器开 `wordWrap: on`），
 *    否则一行十几万字符点开就冻死主线程。
 */
export function preparePreviewText(path: string, raw: string): PreviewTextPlan {
  const text = raw ?? "";
  const longest = longestLineLength(text);
  const isJson = /\.json$/i.test((path ?? "").trim());
  if (isJson && text.length <= AUTO_FORMAT_MAX_BYTES && longest > AUTO_FORMAT_MAX_LINE) {
    try {
      const pretty = JSON.stringify(JSON.parse(text), null, 2);
      if (typeof pretty === "string" && pretty.length > 0) {
        return { text: pretty, autoFormatted: true, forceWrap: false };
      }
    } catch {
      // 非法 JSON：不美化，落到下面的换行兜底。
    }
  }
  if (longest > FORCE_WRAP_MAX_LINE) {
    return { text, autoFormatted: false, forceWrap: true };
  }
  return { text, autoFormatted: false, forceWrap: false };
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
  /** Workspace root: resolves relative path input and shortens dropdown rows. */
  workspaceRoot?: string;
  /** Enter in the path bar: open this absolute or workspace-relative path. */
  onOpenPath?: (path: string) => void;
  /** Debounced workspace file search for the path bar dropdown (files only). */
  onSearchWorkspaceFiles?: (query: string) => Promise<WorkspaceFileEntry[]>;
  /** F2：写回磁盘。缺省时退回 daemon `/api/core/fs/write`。 */
  writeFile?: (path: string, content: string) => Promise<void>;
}

const NO_BRIDGE_MESSAGE = "当前窗口没有文件读取通道，无法显示文件内容";

export function TextFilePreview({
  path,
  className,
  readFile,
  resolvePath,
  onResolved,
  workspace,
  workspaceRoot,
  onOpenPath,
  onSearchWorkspaceFiles,
  writeFile,
}: TextFilePreviewProps) {
  const [state, setState] = useState<LoadState>({ status: "loading" });
  const [reloadToken, setReloadToken] = useState(0);
  /** F2：编辑默认开启；只有「编辑 / 只读」开关把它关掉才只读。 */
  const [editing, setEditing] = useState(true);
  /** 编辑中的草稿与脏标记。 */
  const [draft, setDraft] = useState<string | null>(null);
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

  const [saveFeedback, setSaveFeedback] = useState<{ kind: "ok" | "error"; text: string } | null>(null);
  const reload = useCallback(() => setReloadToken((value) => value + 1), []);
  const ready = state.status === "ready";
  /** The real path once the fallback matched a bare file name. */
  const effectivePath = ready ? state.path : path;
  /** F2：保存到磁盘。优先用宿主注入的写入器，否则走 daemon 的写文件路由。 */
  const save = useCallback(() => {
    if (!ready || draft === null) {
      return;
    }
    if (state.status === "ready" && state.truncated) {
      setSaveFeedback({ kind: "error", text: "文件超过 1 MB 已截断预览，禁止覆盖保存原文件" });
      return;
    }
    const content = draft;
    setSaveFeedback(null);
    void (writeFile
      ? writeFile(effectivePath, content)
      : daemonPostJson("/api/core/fs/write", { path: effectivePath, content })
    )
      .then(() => {
        setDraft(null);
        setState((current) =>
          current.status === "ready"
            ? { ...current, text: content, size: content.length }
            : current,
        );
        setSaveFeedback({ kind: "ok", text: "已保存到磁盘" });
        window.setTimeout(() => {
          setSaveFeedback((prev) => (prev?.kind === "ok" ? null : prev));
        }, 2400);
        setReloadToken((value) => value + 1);
      })
      .catch((error: unknown) => {
        const reason = error instanceof Error && error.message ? error.message : "写入失败，请检查文件是否只读或被占用";
        setSaveFeedback({ kind: "error", text: `保存失败：${reason}` });
      });
  }, [ready, draft, writeFile, effectivePath, state]);

  useEffect(() => {
    const onExternalSave = () => save();
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s") {
        if (draft !== null && ready) {
          event.preventDefault();
          save();
        }
      }
    };
    window.addEventListener("lunac:preview-save-active", onExternalSave);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("lunac:preview-save-active", onExternalSave);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [save, draft, ready]);

  /**
   * 切文件 / 重读之后草稿作废：否则上一个文件的改动会显示在新文件标签上。
   */
  useEffect(() => {
    setDraft(null);
  }, [path, reloadToken]);
  /**
   * 修复 3：单行压缩 JSON 的只读预览美化 + 超长单行的换行兜底。纯函数，不改原文件。
   */
  const plan = useMemo(
    () => (state.status === "ready" ? preparePreviewText(effectivePath, state.text) : null),
    [state, effectivePath],
  );
  /**
   * F2：编辑用的是**原文件内容**（`plan.text` 可能是美化 / 截断后的预览），
   * 否则一保存就会把压缩 JSON 改写成美化版本，等于改了用户的文件。
   */
  const editText = draft ?? (ready ? state.text : "");
  const dirty = draft !== null && ready && draft !== state.text;
  const reveal = useCallback(() => {
    // 修复 2：优先走 preload 桥 → 主进程原生 `shell.showItemInFolder`
    // （Windows 底层 `SHOpenFolderAndSelectItems`，带空格 / 中文 / `+` 号的路径也精准选中）。
    const bridge =
      typeof window === "undefined" ? undefined : (window as unknown as BridgeHost).lunac?.revealInFolder;
    if (typeof bridge === "function") {
      void bridge(effectivePath).catch(() => {});
      return;
    }
    // 没有 preload 桥（浏览器 / 测试）才回落 daemon 的 `/api/core/fs/reveal`。
    void daemonPostJson("/api/core/fs/reveal", { path: effectivePath }).catch(() => {});
  }, [effectivePath]);

  return (
    <section
      className={className ? `lunac-text-preview ${className}` : "lunac-text-preview"}
      data-testid="text-file-preview"
      data-path={effectivePath}
      data-status={state.status}
    >
      <WorkspacePathBar
        path={effectivePath}
        workspaceRoot={workspaceRoot ?? workspace}
        fileSize={ready ? formatFileSize(state.size) : ""}
        editing={editing}
        dirty={dirty}
        onEditingChange={setEditing}
        onSave={save}
        onReload={reload}
        onRevealInFolder={reveal}
        actionDisabled={!effectivePath}
        onOpenPath={onOpenPath}
        onSearchWorkspaceFiles={onSearchWorkspaceFiles}
      />

      {saveFeedback ? (
        <div
          className="lunac-preview-banner"
          data-testid="text-file-save-feedback"
          data-kind={saveFeedback.kind}
          role="status"
        >
          {saveFeedback.text}
        </div>
      ) : null}

      {ready && state.truncated ? (
        <div className="lunac-preview-banner" role="status">
          文件超过 1 MB，仅显示开头部分
        </div>
      ) : null}

      {ready && plan?.autoFormatted ? (
        <div className="lunac-preview-banner" data-testid="auto-format-banner" role="status">
          已自动格式化预览 · 原文件未改动
        </div>
      ) : null}

      <div className="lunac-text-preview__body">
        {ready && plan ? (
          <MonacoFileView
            path={effectivePath}
            value={editText}
            dirty={dirty}
            readOnly={!editing}
            showHeader={false}
            forceWrap={plan.forceWrap}
            onChange={(next) => setDraft(next)}
            onSave={() => save()}
          />
        ) : state.status === "loading" ? (
          <div className="lunac-text-preview__notice" data-testid="text-file-preview-loading">
            正在读取…
          </div>
        ) : (
          <div className="lunac-text-preview__notice" data-testid="text-file-preview-notice">
            {state.status === "notice" ? state.message : ""}
          </div>
        )}
      </div>
    </section>
  );
}
