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
import { MonacoContextMenu, type MonacoMenuAction } from "./MonacoContextMenu";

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
  /** F2：把选中代码引用进对话输入框（含路径与行号）。 */
  onQuoteSelection?: (payload: { path: string; text: string; from: number; to: number }) => void;
  /** F2：把选中代码交给 AI（解释 / 重构）。 */
  onAskAi?: (
    payload: { path: string; text: string; from: number; to: number },
    intent: "explain" | "refactor",
  ) => void;
  /** F2：在资源管理器中打开当前文件。 */
  onRevealInExplorer?: (path: string) => void;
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
  onQuoteSelection,
  onAskAi,
  onRevealInExplorer,
}: MonacoFileViewProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const editorRef = useRef<Monaco.editor.IStandaloneCodeEditor | null>(null);
  const valueRef = useRef(value);
  valueRef.current = value;
  const forceWrapRef = useRef(forceWrap);
  forceWrapRef.current = forceWrap;
  const [monacoReady, setMonacoReady] = useState(false);
  const [failed, setFailed] = useState(monacoLoader === null);
  /** F2：自绘中文右键菜单的视口坐标；`null` = 关闭。 */
  const [menu, setMenu] = useState<{ x: number; y: number; hasSelection: boolean } | null>(null);
  /** 最新回调，键盘 / 事件监听不必每次渲染重挂。 */
  const handlersRef = useRef({
    onQuoteSelection,
    onAskAi,
    onRevealInExplorer,
    onSave,
  });
  handlersRef.current = { onQuoteSelection, onAskAi, onRevealInExplorer, onSave };

  useEffect(() => {
    if (!monacoLoader) {
      setFailed(true);
      return;
    }
    let disposed = false;
    let editor: Monaco.editor.IStandaloneCodeEditor | null = null;
    let model: Monaco.editor.ITextModel | null = null;
    let unsubscribeTheme: (() => void) | null = null;
    let disposeContext: (() => void) | null = null;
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
          // F2：关掉 Monaco 自带的英文菜单，换成 Lunac 的中文玻璃菜单。
          contextmenu: false,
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
          guides: { indentation: true, bracketPairs: false, highlightActiveIndentation: true },
          bracketPairColorization: { enabled: false },
          overviewRulerBorder: false,
          wordWrap: forceWrapRef.current ? "on" : "off",
        });
        // 注册 Ctrl+S / Cmd+S 保存快捷键（Monaco 默认不透传 keydown 到外层表单）
        const keyMod = (monaco as unknown as { KeyMod?: { CtrlCmd: number }; KeyCode?: { KeyS: number } }).KeyMod;
        const keyCode = (monaco as unknown as { KeyMod?: { CtrlCmd: number }; KeyCode?: { KeyS: number } }).KeyCode;
        if (keyMod && keyCode && typeof (editor as unknown as { addCommand?: (kb: number, fn: () => void) => void }).addCommand === "function") {
          (editor as unknown as { addCommand: (kb: number, fn: () => void) => void }).addCommand(
            keyMod.CtrlCmd | keyCode.KeyS,
            () => {
              onSave?.(model?.getValue() ?? valueRef.current);
            },
          );
        }
        editor.onDidChangeModelContent(() => {
          onChange?.(model?.getValue() ?? "");
        });
        /**
         * F2：`contextmenu: false` 之后 Monaco 不再响应右键，我们在宿主元素上
         * 自己接 `contextmenu`，弹出 Lunac 菜单。
         */
        const onContext = (event: MouseEvent) => {
          const target = event.target as HTMLElement | null;
          if (!hostRef.current?.contains(target)) {
            return;
          }
          event.preventDefault();
          const selection = editorRef.current?.getSelection();
          const selected = selection
            ? (editorRef.current?.getModel()?.getValueInRange(selection) ?? "")
            : "";
          setMenu({
            x: event.clientX,
            y: event.clientY,
            hasSelection: selected.trim().length > 0,
          });
        };
        const hostEl = hostRef.current;
        hostEl.addEventListener("contextmenu", onContext);
        // F2：编辑器一滚动就收起菜单，避免菜单与代码行错位。
        const scrollSub = editor.onDidScrollChange(() => setMenu(null));
        disposeContext = () => {
          hostEl.removeEventListener("contextmenu", onContext);
          scrollSub.dispose();
        };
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
      disposeContext?.();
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

  /**
   * F2：菜单动作。所有「选中代码」相关的动作都把 `path` + 1 起始行号范围
   * 一起带上，AI 侧拿到的引用自带出处，用户不用再手打文件名。
   */
  const runMenuAction = (action: MonacoMenuAction) => {
    const editor = editorRef.current;
    const model = editor?.getModel();
    const selection = editor?.getSelection() ?? null;
    const from = selection ? selection.startLineNumber : 1;
    const to = selection ? selection.endLineNumber : 1;
    const text = selection && model ? model.getValueInRange(selection) : "";
    const handlers = handlersRef.current;
    switch (action) {
      case "quote":
        handlers.onQuoteSelection?.({ path, text, from, to });
        return;
      case "explain":
        handlers.onAskAi?.({ path, text, from, to }, "explain");
        return;
      case "refactor":
        handlers.onAskAi?.({ path, text, from, to }, "refactor");
        return;
      case "copy":
        void navigator.clipboard?.writeText(text).catch(() => {});
        return;
      case "copyRef":
        void navigator.clipboard
          ?.writeText(`${path}:${from}${to > from ? `-${to}` : ""}`)
          .catch(() => {});
        return;
      case "selectAll":
        // Monaco 的 source id 只是触发来源标识，不是 CSS 钩子；用普通标识符
        // 免得跨层门禁把它读成「没有样式定义的类名」。
        editor?.trigger("lunacContextMenu", "editor.action.selectAll", null);
        return;
      case "save":
        handlers.onSave?.(valueRef.current);
        return;
      case "reveal":
        handlers.onRevealInExplorer?.(path);
        return;
      default:
        return;
    }
  };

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
      {menu ? (
        <MonacoContextMenu
          x={menu.x}
          y={menu.y}
          hasSelection={menu.hasSelection}
          editable={!readOnly && Boolean(onChange)}
          dirty={dirty}
          onAction={runMenuAction}
          onClose={() => setMenu(null)}
        />
      ) : null}
    </section>
  );
}
