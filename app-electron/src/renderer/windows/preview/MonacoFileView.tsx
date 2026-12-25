/**
 * Monaco file editor (EM-13).
 *
 * Loads Monaco lazily and falls back to a plain textarea whenever the loader is
 * unavailable (tests, workers blocked, build without Monaco). Dirty state offers
 * explicit Save / Discard; the `no_snapshot` banner never blocks the file view.
 */

import { useEffect, useRef, useState } from "react";

import type * as Monaco from "monaco-editor";

import {
  LUNAC_MONACO_THEME,
  applyLunacMonacoTheme,
  subscribeLunacMonacoTheme,
} from "./monacoTheme";

export type MonacoModule = typeof Monaco;
export type MonacoLoader = () => Promise<MonacoModule | null>;

export const NO_SNAPSHOT_BANNER = "暂无本次会话 Diff 快照，当前以文件视图展示";

export async function loadMonaco(): Promise<MonacoModule | null> {
  try {
    return await import("monaco-editor");
  } catch {
    return null;
  }
}

const LANGUAGE_BY_EXTENSION: Record<string, string> = {
  ts: "typescript",
  tsx: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  json: "json",
  css: "css",
  scss: "scss",
  less: "less",
  html: "html",
  htm: "html",
  md: "markdown",
  markdown: "markdown",
  rs: "rust",
  py: "python",
  go: "go",
  java: "java",
  c: "c",
  h: "c",
  cpp: "cpp",
  hpp: "cpp",
  sh: "shell",
  bash: "shell",
  ps1: "powershell",
  yml: "yaml",
  yaml: "yaml",
  toml: "toml",
  xml: "xml",
  sql: "sql",
};

export function languageForPath(path: string): string {
  const dot = path.lastIndexOf(".");
  if (dot < 0) {
    return "plaintext";
  }
  return LANGUAGE_BY_EXTENSION[path.slice(dot + 1).toLowerCase()] ?? "plaintext";
}

export interface MonacoFileViewProps {
  path: string;
  value: string;
  dirty?: boolean;
  readOnly?: boolean;
  missingSnapshot?: boolean;
  banner?: string;
  mode?: "edit" | "diff";
  showModeToggle?: boolean;
  showHeader?: boolean;
  /**
   * 强制自动换行（`wordWrap: "on"`）：给「超长单行且不是合法 JSON」的文件用，
   * 否则 Monaco 渲染一行十几万字符会冻死主线程。
   */
  forceWrap?: boolean;
  monacoLoader?: MonacoLoader | null;
  onChange?: (value: string) => void;
  onSave?: (value: string) => void;
  onDiscard?: () => void;
  onModeChange?: (mode: "edit" | "diff") => void;
}

export function MonacoFileView({
  path,
  value,
  dirty = false,
  readOnly = false,
  missingSnapshot = false,
  banner = NO_SNAPSHOT_BANNER,
  mode = "edit",
  showModeToggle = false,
  showHeader = true,
  forceWrap = false,
  monacoLoader = loadMonaco,
  onChange,
  onSave,
  onDiscard,
  onModeChange,
}: MonacoFileViewProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const editorRef = useRef<Monaco.editor.IStandaloneCodeEditor | null>(null);
  const valueRef = useRef(value);
  valueRef.current = value;
  const forceWrapRef = useRef(forceWrap);
  forceWrapRef.current = forceWrap;
  const [monacoReady, setMonacoReady] = useState(false);
  const [failed, setFailed] = useState(monacoLoader === null);

  useEffect(() => {
    if (!monacoLoader) {
      setFailed(true);
      return;
    }
    let disposed = false;
    let editor: Monaco.editor.IStandaloneCodeEditor | null = null;
    let model: Monaco.editor.ITextModel | null = null;
    let unsubscribeTheme: (() => void) | null = null;
    monacoLoader()
      .then((monaco) => {
        if (disposed || !monaco || !hostRef.current) {
          if (!monaco && !disposed) {
            setFailed(true);
          }
          return;
        }
        applyLunacMonacoTheme(monaco);
        unsubscribeTheme = subscribeLunacMonacoTheme(monaco);
        model = monaco.editor.createModel(valueRef.current, languageForPath(path));
        editor = monaco.editor.create(hostRef.current, {
          model,
          readOnly,
          theme: LUNAC_MONACO_THEME,
          automaticLayout: true,
          smoothScrolling: true,
          scrollBeyondLastLine: false,
          largeFileOptimizations: true,
          // 防卡死（修复 3）：超长单行的 tokenize / 渲染都要有上限，
          // 156 KB 单行点 `Show more` 冻死主线程的就是这两处没有上限。
          maxTokenizationLineLength: 4000,
          stopRenderingLineAfter: 10000,
          minimap: { enabled: false },
          fontSize: 13,
          lineHeight: 20,
          tabSize: 2,
          padding: { top: 12, bottom: 12 },
          lineNumbersMinChars: 4,
          renderLineHighlight: "line",
          guides: { indentation: true, bracketPairs: true },
          bracketPairColorization: { enabled: true },
          overviewRulerBorder: false,
          wordWrap: forceWrapRef.current ? "on" : "off",
        });
        editor.onDidChangeModelContent(() => {
          onChange?.(model?.getValue() ?? "");
        });
        editorRef.current = editor;
        setMonacoReady(true);
        setFailed(false);
      })
      .catch(() => {
        if (!disposed) {
          setFailed(true);
        }
      });
    return () => {
      disposed = true;
      unsubscribeTheme?.();
      editor?.dispose();
      model?.dispose();
      editorRef.current = null;
    };
    // The editor is recreated only when the file or Monaco loader changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [path, monacoLoader]);

  useEffect(() => {
    const model = editorRef.current?.getModel();
    if (model && model.getValue() !== value) {
      model.setValue(value);
    }
  }, [value]);

  useEffect(() => {
    editorRef.current?.updateOptions({ readOnly });
  }, [readOnly]);

  useEffect(() => {
    editorRef.current?.updateOptions({ wordWrap: forceWrap ? "on" : "off" });
  }, [forceWrap]);

  return (
    <section className="lunac-monaco-file" data-dirty={dirty ? "true" : "false"}>
      {missingSnapshot ? (
        <div className="lunac-preview-banner" data-testid="no-snapshot-banner" role="status">
          {banner}
        </div>
      ) : null}

      <header className="lunac-monaco-file__head" hidden={!showHeader}>
        <span className="lunac-monaco-file__path" title={path}>
          {path}
        </span>
        {dirty ? <span className="lunac-monaco-file__dirty">未保存</span> : null}
        <span className="lunac-monaco-file__spacer" />
        {showModeToggle ? (
          <div className="lunac-monaco-file__modes" role="group" aria-label="编辑或差异">
            <button
              type="button"
              data-active={mode === "edit" ? "true" : "false"}
              aria-pressed={mode === "edit"}
              onClick={() => onModeChange?.("edit")}
            >
              编辑
            </button>
            <button
              type="button"
              data-active={mode === "diff" ? "true" : "false"}
              aria-pressed={mode === "diff"}
              onClick={() => onModeChange?.("diff")}
            >
              差异
            </button>
          </div>
        ) : null}
        {dirty && onSave ? (
          <button
            type="button"
            className="lunac-monaco-file__save"
            onClick={() => onSave(valueRef.current)}
          >
            保存
          </button>
        ) : null}
        {dirty && onDiscard ? (
          <button type="button" className="lunac-monaco-file__discard" onClick={onDiscard}>
            放弃
          </button>
        ) : null}
      </header>

      {failed || !monacoReady ? (
        <textarea
          className="lunac-monaco-file__fallback"
          aria-label="代码编辑器"
          data-testid="monaco-fallback"
          spellCheck={false}
          readOnly={readOnly}
          value={value}
          onChange={(event) => onChange?.(event.target.value)}
        />
      ) : null}
      <div
        ref={hostRef}
        className="lunac-monaco-file__host"
        data-testid="monaco-host"
        hidden={failed || !monacoReady}
      />
    </section>
  );
}
