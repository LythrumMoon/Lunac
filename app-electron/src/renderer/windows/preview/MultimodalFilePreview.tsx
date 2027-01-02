/**
 * 工作站多模态文件预览路由（MultimodalFilePreview）：
 * 支持 Office（.docx/.pptx/.xlsx）、压缩包（.zip）、嘉立创/硬件工程（.epro/.eprj）、
 * SQLite 数据库（.sqlite/.db）、PDF、音视频，以及富文本双模（.md/.svg/.csv/.log/.html）。
 * 统一提供右上角 `[视图 | 代码]` 切换胶囊；纯 `--lunac-*` 令牌、0 Emoji、0 硬编码色值。
 */

import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { daemonPostJson } from "../../api/daemonBridge";
import { ChatMarkdown } from "../chat/ChatMarkdown";

export type MultimodalKind =
  | "docx"
  | "pptx"
  | "xlsx"
  | "archive"
  | "eda-archive"
  | "sqlite"
  | "pdf"
  | "audio"
  | "video"
  | "markdown"
  | "svg"
  | "csv"
  | "log"
  | "html";

const EXT_MAP: Readonly<Record<string, MultimodalKind>> = {
  docx: "docx",
  pptx: "pptx",
  xlsx: "xlsx",
  zip: "archive",
  epro: "eda-archive",
  eprj: "eda-archive",
  sqlite: "sqlite",
  sqlite3: "sqlite",
  db: "sqlite",
  pdf: "pdf",
  mp3: "audio",
  wav: "audio",
  flac: "audio",
  ogg: "audio",
  m4a: "audio",
  mp4: "video",
  webm: "video",
  md: "markdown",
  mdx: "markdown",
  svg: "svg",
  csv: "csv",
  tsv: "csv",
  log: "log",
  html: "html",
  htm: "html",
};

export function detectMultimodalKind(filePath: string): MultimodalKind | null {
  const clean = filePath.trim().toLowerCase();
  const dot = clean.lastIndexOf(".");
  if (dot < 0) return null;
  return EXT_MAP[clean.slice(dot + 1)] ?? null;
}

function toFileUrl(filePath: string): string {
  const norm = filePath.replace(/\\/g, "/");
  return norm.startsWith("/") ? `file://${encodeURI(norm)}` : `file:///${encodeURI(norm)}`;
}

function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0 B";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

export interface MultimodalFilePreviewProps {
  path: string;
  renderCodeView: () => ReactNode;
}

interface InspectPayload {
  ok?: boolean;
  kind?: string;
  paragraphs?: string[];
  markdown?: string;
  sourceXml?: string;
  slides?: Array<{ index: number; title: string; lines: string[]; xml: string }>;
  sheets?: Array<{ name: string; rows: string[][]; xml: string }>;
  entries?: Array<{ path: string; size: number; compressedSize: number; isDir: boolean }>;
  totalEntries?: number;
  totalSize?: number;
  totalCompressed?: number;
  entryPreview?: { path: string; content: string } | null;
  edaProject?: Record<string, unknown>;
  tables?: Array<{ name: string; ddl: string }>;
  activeTable?: string;
  columns?: string[];
  rows?: string[][];
  error?: string;
}

export function MultimodalFilePreview({ path, renderCodeView }: MultimodalFilePreviewProps) {
  const kind = useMemo(() => detectMultimodalKind(path), [path]);
  const [mode, setMode] = useState<"view" | "code">("view");
  const [data, setData] = useState<InspectPayload | null>(null);
  const [textBody, setTextBody] = useState<string>("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [activeSlide, setActiveSlide] = useState(0);
  const [activeSheet, setActiveSheet] = useState(0);
  const [selectedEntry, setSelectedEntry] = useState<string>("");
  const [activeTable, setActiveTable] = useState<string>("");
  const [archiveFilter, setArchiveFilter] = useState("");
  const [logLevel, setLogLevel] = useState<"ALL" | "ERROR" | "WARN" | "INFO">("ALL");
  const [extractMsg, setExtractMsg] = useState("");
  const [zoom, setZoom] = useState(1);

  const isBackendInspect =
    kind === "docx" ||
    kind === "pptx" ||
    kind === "xlsx" ||
    kind === "archive" ||
    kind === "eda-archive" ||
    kind === "sqlite";

  const isTextDual =
    kind === "markdown" || kind === "svg" || kind === "csv" || kind === "log" || kind === "html";

  const fetchInspect = useCallback(
    async (opts?: { entry?: string; table?: string }) => {
      if (!isBackendInspect) return;
      setLoading(true);
      setError("");
      try {
        const res = await daemonPostJson<InspectPayload>("/api/core/preview/inspect", {
          path,
          entry: opts?.entry || undefined,
          table: opts?.table || undefined,
        });
        if (!res?.ok) {
          setError(res?.error || "文件解析失败");
          setData(null);
        } else {
          setData(res);
          if (res.activeTable) setActiveTable(res.activeTable);
        }
      } catch (err) {
        setError(err instanceof Error ? err.message : "解析请求失败");
      } finally {
        setLoading(false);
      }
    },
    [isBackendInspect, path],
  );

  useEffect(() => {
    setMode("view");
    setActiveSlide(0);
    setActiveSheet(0);
    setSelectedEntry("");
    setExtractMsg("");
    setZoom(1);
    if (isBackendInspect) {
      void fetchInspect();
    } else if (isTextDual) {
      setLoading(true);
      setError("");
      void daemonPostJson<{ content?: string }>("/api/core/fs/read", { path })
        .then((res) => {
          setTextBody(typeof res?.content === "string" ? res.content : "");
        })
        .catch((err) => setError(err instanceof Error ? err.message : "读取失败"))
        .finally(() => setLoading(false));
    }
  }, [path, isBackendInspect, isTextDual, fetchInspect]);

  const openSystemDefault = () => {
    void daemonPostJson("/api/core/fs/open", { path }).catch(() => {});
  };

  const handleExtractArchive = async () => {
    setExtractMsg("正在解压…");
    try {
      const res = await daemonPostJson<{
        ok?: boolean;
        destDir?: string;
        extractedFiles?: number;
        error?: string;
      }>("/api/core/archive/extract", { path });
      if (res?.ok) {
        setExtractMsg(`已解压 ${res.extractedFiles ?? 0} 个文件至 ${res.destDir}`);
      } else {
        setExtractMsg(`解压失败：${res?.error || "未知错误"}`);
      }
    } catch (err) {
      setExtractMsg(`解压失败：${err instanceof Error ? err.message : String(err)}`);
    }
  };

  if (!kind) {
    return <>{renderCodeView()}</>;
  }

  const supportsCodeMode =
    isTextDual ||
    kind === "docx" ||
    kind === "pptx" ||
    kind === "xlsx" ||
    kind === "archive" ||
    kind === "eda-archive" ||
    kind === "sqlite";

  const fileName = path.split(/[\\/]/).pop() || path;

  return (
    <section className="lunac-multimodal" data-testid="multimodal-file-preview" data-kind={kind}>
      <header className="lunac-multimodal__bar">
        <span className="lunac-multimodal__title" title={path}>
          {fileName}
        </span>
        <span className="lunac-multimodal__tag">{kind.toUpperCase()}</span>
        <div className="lunac-multimodal__actions">
          {supportsCodeMode ? (
            <div className="lunac-multimodal__seg" role="tablist" aria-label="预览模式切换">
              <button
                type="button"
                role="tab"
                aria-selected={mode === "view"}
                className="lunac-multimodal__seg-btn"
                data-active={mode === "view" ? "true" : "false"}
                onClick={() => setMode("view")}
              >
                视图
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={mode === "code"}
                className="lunac-multimodal__seg-btn"
                data-active={mode === "code" ? "true" : "false"}
                onClick={() => setMode("code")}
              >
                代码
              </button>
            </div>
          ) : null}
          <button type="button" className="lunac-multimodal__btn" onClick={openSystemDefault}>
            系统打开
          </button>
        </div>
      </header>

      {mode === "code" ? (
        isTextDual ? (
          <div className="lunac-multimodal__code-wrap">{renderCodeView()}</div>
        ) : (
          <pre className="lunac-multimodal__raw">
            {kind === "docx"
              ? data?.markdown || data?.sourceXml || ""
              : kind === "pptx"
                ? data?.markdown || data?.slides?.[activeSlide]?.xml || ""
                : kind === "xlsx"
                  ? data?.sheets?.[activeSheet]?.xml || ""
                  : kind === "sqlite"
                    ? (data?.tables ?? []).map((t) => `${t.ddl};`).join("\n\n")
                    : JSON.stringify(
                        kind === "eda-archive" ? data?.edaProject ?? data?.entries : data?.entries,
                        null,
                        2,
                      )}
          </pre>
        )
      ) : loading ? (
        <div className="lunac-multimodal__notice">正在解析本地文件…</div>
      ) : error ? (
        <div className="lunac-multimodal__notice">{error}</div>
      ) : kind === "docx" ? (
        <article className="lunac-multimodal__paper">
          {(data?.paragraphs ?? []).length === 0 ? (
            <div className="lunac-multimodal__notice">未提取到可显示段落</div>
          ) : (
            (data?.paragraphs ?? []).map((para, i) => (
              <p key={i} className="lunac-multimodal__para">
                {para}
              </p>
            ))
          )}
        </article>
      ) : kind === "pptx" ? (
        <div className="lunac-multimodal__slides">
          <div className="lunac-multimodal__slide-nav">
            {(data?.slides ?? []).map((s, idx) => (
              <button
                key={s.index}
                type="button"
                className="lunac-multimodal__chip"
                data-active={idx === activeSlide ? "true" : "false"}
                onClick={() => setActiveSlide(idx)}
              >
                P{s.index}
              </button>
            ))}
          </div>
          {data?.slides?.[activeSlide] ? (
            <div className="lunac-multimodal__slide-card">
              <h3>{data.slides[activeSlide].title}</h3>
              {data.slides[activeSlide].lines.slice(1).map((line, idx) => (
                <p key={idx}>{line}</p>
              ))}
            </div>
          ) : (
            <div className="lunac-multimodal__notice">无幻灯片内容</div>
          )}
        </div>
      ) : kind === "xlsx" ? (
        <div className="lunac-multimodal__sheet-wrap">
          <div className="lunac-multimodal__slide-nav">
            {(data?.sheets ?? []).map((s, idx) => (
              <button
                key={s.name}
                type="button"
                className="lunac-multimodal__chip"
                data-active={idx === activeSheet ? "true" : "false"}
                onClick={() => setActiveSheet(idx)}
              >
                {s.name}
              </button>
            ))}
          </div>
          <div className="lunac-multimodal__table-scroll">
            <table className="lunac-multimodal__table">
              <tbody>
                {(data?.sheets?.[activeSheet]?.rows ?? []).map((row, rIdx) => (
                  <tr key={rIdx}>
                    {row.map((cell, cIdx) => (
                      <td key={cIdx}>{cell}</td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      ) : kind === "archive" || kind === "eda-archive" ? (
        <div className="lunac-multimodal__archive">
          <div className="lunac-multimodal__archive-bar">
            <span>
              共 {data?.totalEntries ?? 0} 项 · 原始 {formatBytes(data?.totalSize ?? 0)} · 压缩{" "}
              {formatBytes(data?.totalCompressed ?? 0)}
            </span>
            <input
              type="text"
              className="lunac-multimodal__search"
              placeholder="筛选包内路径…"
              value={archiveFilter}
              onChange={(e) => setArchiveFilter(e.target.value)}
            />
            <button type="button" className="lunac-multimodal__btn" onClick={() => void handleExtractArchive()}>
              一键解压
            </button>
          </div>
          {extractMsg ? <div className="lunac-multimodal__status">{extractMsg}</div> : null}
          <div className="lunac-multimodal__archive-split">
            <ul className="lunac-multimodal__entry-list">
              {(data?.entries ?? [])
                .filter((e) => !archiveFilter.trim() || e.path.toLowerCase().includes(archiveFilter.toLowerCase()))
                .map((e) => (
                  <li key={e.path}>
                    <button
                      type="button"
                      className="lunac-multimodal__entry-btn"
                      data-active={selectedEntry === e.path ? "true" : "false"}
                      disabled={e.isDir}
                      onClick={() => {
                        setSelectedEntry(e.path);
                        void fetchInspect({ entry: e.path });
                      }}
                    >
                      <span className="lunac-multimodal__entry-name">{e.path}</span>
                      <span className="lunac-multimodal__entry-size">{e.isDir ? "目录" : formatBytes(e.size)}</span>
                    </button>
                  </li>
                ))}
            </ul>
            <pre className="lunac-multimodal__entry-preview">
              {data?.entryPreview?.content ??
                (kind === "eda-archive" && data?.edaProject
                  ? JSON.stringify(data.edaProject, null, 2)
                  : "点击左侧任意文件免解压预览内容")}
            </pre>
          </div>
        </div>
      ) : kind === "sqlite" ? (
        <div className="lunac-multimodal__sheet-wrap">
          <div className="lunac-multimodal__slide-nav">
            {(data?.tables ?? []).map((t) => (
              <button
                key={t.name}
                type="button"
                className="lunac-multimodal__chip"
                data-active={activeTable === t.name ? "true" : "false"}
                onClick={() => {
                  setActiveTable(t.name);
                  void fetchInspect({ table: t.name });
                }}
              >
                {t.name}
              </button>
            ))}
          </div>
          <div className="lunac-multimodal__table-scroll">
            <table className="lunac-multimodal__table">
              <thead>
                <tr>
                  {(data?.columns ?? []).map((c) => (
                    <th key={c}>{c}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {(data?.rows ?? []).map((row, rIdx) => (
                  <tr key={rIdx}>
                    {row.map((val, cIdx) => (
                      <td key={cIdx}>{val}</td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      ) : kind === "markdown" ? (
        <article className="lunac-multimodal__paper">
          <ChatMarkdown text={textBody} />
        </article>
      ) : kind === "svg" ? (
        <div
          className="lunac-multimodal__svg-stage"
          onWheel={(e) => {
            e.preventDefault();
            setZoom((z) => Math.max(0.25, Math.min(4, +(z + (e.deltaY < 0 ? 0.15 : -0.15)).toFixed(2))));
          }}
        >
          <div
            className="lunac-multimodal__svg-box"
            style={{ transform: `scale(${zoom})` }}
            dangerouslySetInnerHTML={{ __html: textBody }}
          />
        </div>
      ) : kind === "csv" ? (
        <div className="lunac-multimodal__table-scroll">
          <table className="lunac-multimodal__table">
            <tbody>
              {textBody
                .split(/\r?\n/)
                .filter((line) => line.length > 0)
                .slice(0, 300)
                .map((line, rIdx) => (
                  <tr key={rIdx}>
                    {line.split(path.toLowerCase().endsWith(".tsv") ? "\t" : ",").map((cell, cIdx) => (
                      <td key={cIdx}>{cell}</td>
                    ))}
                  </tr>
                ))}
            </tbody>
          </table>
        </div>
      ) : kind === "log" ? (
        <div className="lunac-multimodal__log-wrap">
          <div className="lunac-multimodal__slide-nav">
            {(["ALL", "ERROR", "WARN", "INFO"] as const).map((lvl) => (
              <button
                key={lvl}
                type="button"
                className="lunac-multimodal__chip"
                data-active={logLevel === lvl ? "true" : "false"}
                onClick={() => setLogLevel(lvl)}
              >
                {lvl}
              </button>
            ))}
          </div>
          <pre className="lunac-multimodal__raw">
            {textBody
              .split(/\r?\n/)
              .filter((line) => logLevel === "ALL" || line.toUpperCase().includes(logLevel))
              .slice(-500)
              .join("\n")}
          </pre>
        </div>
      ) : kind === "html" ? (
        <iframe
          className="lunac-multimodal__iframe"
          title={fileName}
          sandbox=""
          srcDoc={textBody}
        />
      ) : kind === "pdf" ? (
        <iframe className="lunac-multimodal__iframe" title={fileName} src={toFileUrl(path)} />
      ) : kind === "audio" ? (
        <div className="lunac-multimodal__media">
          <audio controls src={toFileUrl(path)} />
          <div className="lunac-multimodal__status">{path}</div>
        </div>
      ) : (
        <div className="lunac-multimodal__media">
          <video controls src={toFileUrl(path)} className="lunac-multimodal__video" />
        </div>
      )}
    </section>
  );
}
