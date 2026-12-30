/**
 * Wave 2 Track 2B: 知识空间 as a special preview-workspace tab.
 *
 * Shares the `lunac.knowledgeSpace.v1` store with `KnowledgeSpaceDrawer`, so a
 * file added in the chat drawer shows up here and vice versa. Layout: compact
 * drop zone + manual path row + rebuild button on top, document cards in the
 * middle, mounted summary and apply bar at the bottom. All colors read the
 * existing `--lunac-*` tokens; zero emoji, zero hard-coded hex.
 */

import { useEffect, useRef, useState, type DragEvent } from "react";

import { loadKnowledgeDocs, type KnowledgeDoc } from "../chat/KnowledgeSpaceDrawer";

export interface KnowledgeTabProps {
  /** Open a knowledge file in a normal preview file tab. */
  onOpenFile?: (path: string) => void;
  /** Hand the mounted docs to the current conversation. */
  onInjectDocs?: (docs: readonly KnowledgeDoc[]) => void;
}

const STORAGE_KEY = "lunac.knowledgeSpace.v1";

function saveKnowledgeDocs(docs: KnowledgeDoc[]): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(docs));
  } catch {
    // Ignore storage quota errors.
  }
}

type IndexState = "idle" | "rebuilding" | "ready" | "error";

const indexBadgeText: Record<IndexState, string> = {
  idle: "待索引",
  rebuilding: "索引中",
  ready: "已索引",
  error: "索引失败",
};

export function KnowledgeTab({ onOpenFile, onInjectDocs }: KnowledgeTabProps) {
  const [docs, setDocs] = useState<KnowledgeDoc[]>(() => loadKnowledgeDocs());
  const [dragOver, setDragOver] = useState(false);
  const [manualPath, setManualPath] = useState("");
  const [notice, setNotice] = useState("");
  const [indexState, setIndexState] = useState<IndexState>("idle");
  const noticeTimer = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (noticeTimer.current !== null) {
        window.clearTimeout(noticeTimer.current);
      }
    },
    [],
  );

  const flashNotice = (text: string) => {
    setNotice(text);
    if (noticeTimer.current !== null) {
      window.clearTimeout(noticeTimer.current);
    }
    noticeTimer.current = window.setTimeout(() => setNotice(""), 2600);
  };

  const updateDocs = (next: KnowledgeDoc[]) => {
    setDocs(next);
    saveKnowledgeDocs(next);
  };

  const addPaths = (paths: string[]) => {
    const clean = paths.map((p) => p.trim()).filter(Boolean);
    if (clean.length === 0) return;
    const seen = new Set(docs.map((d) => d.path));
    const added: KnowledgeDoc[] = [];
    for (const p of clean) {
      if (seen.has(p)) continue;
      seen.add(p);
      const parts = p.split(/[\\/]/).filter(Boolean);
      added.push({
        id: `kb-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        name: parts[parts.length - 1] || p,
        path: p,
        mounted: true,
        addedAt: Date.now(),
      });
    }
    if (added.length > 0) {
      updateDocs([...added, ...docs]);
      flashNotice(`已加入 ${added.length} 份本地资料`);
    }
  };

  const handleDrop = (ev: DragEvent<HTMLDivElement>) => {
    ev.preventDefault();
    setDragOver(false);
    const files = Array.from(ev.dataTransfer?.files ?? []);
    const paths = files
      .map((f) => (f as File & { path?: string }).path || f.name)
      .filter(Boolean);
    addPaths(paths);
  };

  const triggerReindex = async () => {
    setIndexState("rebuilding");
    try {
      const handshake = await window.lunac?.getDaemon?.();
      if (!handshake?.port) {
        setIndexState("error");
        flashNotice("守护进程未连接");
        return;
      }
      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/mind/semantic/rebuild`, {
        method: "POST",
        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
      });
      if (res.ok) {
        setIndexState("ready");
        flashNotice("已触发本地向量索引重建");
      } else {
        setIndexState("error");
        flashNotice("索引重建请求未就绪");
      }
    } catch {
      setIndexState("error");
      flashNotice("无法连接索引服务");
    }
  };

  const mountedDocs = docs.filter((d) => d.mounted);

  const applyMounted = () => {
    onInjectDocs?.(mountedDocs);
    flashNotice(`已应用 ${mountedDocs.length} 份资料挂载到当前对话`);
  };

  const rootStyle = {
    display: "flex",
    flexDirection: "column" as const,
    flex: "1 1 auto",
    minHeight: 0,
    overflowY: "auto" as const,
    gap: 12,
    padding: "14px 16px",
    fontFamily: "var(--lunac-font-ui)",
    color: "var(--lunac-text)",
  };

  const badgeStyle = (doc: KnowledgeDoc) => ({
    display: "inline-flex",
    alignItems: "center",
    height: 18,
    padding: "0 7px",
    borderRadius: 9,
    border: "1px solid var(--lunac-border)",
    background:
      indexState === "ready" || (indexState === "idle" && doc.mounted)
        ? "color-mix(in srgb, var(--lunac-accent) 16%, transparent)"
        : "color-mix(in srgb, var(--lunac-surface-raised) 72%, transparent)",
    color:
      indexState === "error"
        ? "var(--lunac-danger)"
        : indexState === "ready" || (indexState === "idle" && doc.mounted)
          ? "var(--lunac-accent)"
          : "var(--lunac-text-muted)",
    fontSize: 10.5,
    lineHeight: 1,
    whiteSpace: "nowrap" as const,
  });

  return (
    <div className="lunac-knowledge-tab" style={rootStyle} aria-label="知识空间">
      <div className="lunac-kb-drawer__head">
        <div className="lunac-kb-drawer__heading">
          <span className="lunac-kb-drawer__title">知识空间</span>
          <span className="lunac-kb-drawer__subtitle">离线挂载资料，仅本机检索</span>
        </div>
        <div className="lunac-kb-drawer__head-actions">
          <button
            type="button"
            className="lunac-mem-popover__btn"
            disabled={indexState === "rebuilding"}
            onClick={() => void triggerReindex()}
          >
            重建索引
          </button>
        </div>
      </div>

      <div
        className="lunac-kb-drawer__dropzone"
        data-drag-over={dragOver ? "true" : "false"}
        style={{ padding: "10px 12px", gap: 2 }}
        onDragOver={(ev) => {
          ev.preventDefault();
          setDragOver(true);
        }}
        onDragLeave={() => setDragOver(false)}
        onDrop={handleDrop}
      >
        <span className="lunac-kb-drawer__dropzone-title">将资料拖入此处建立本地资料库</span>
        <span className="lunac-kb-drawer__dropzone-hint">
          支持 PDF / Markdown / 文本与代码文件，索引只落在本机
        </span>
      </div>

      <div className="lunac-kb-drawer__manual">
        <input
          type="text"
          className="lunac-kb-drawer__input"
          placeholder="粘贴本地文件或目录路径后回车…"
          value={manualPath}
          onChange={(ev) => setManualPath(ev.target.value)}
          onKeyDown={(ev) => {
            if (ev.key === "Enter" && manualPath.trim()) {
              addPaths([manualPath]);
              setManualPath("");
            }
          }}
        />
        <button
          type="button"
          className="lunac-mem-popover__btn"
          disabled={!manualPath.trim()}
          onClick={() => {
            if (manualPath.trim()) {
              addPaths([manualPath]);
              setManualPath("");
            }
          }}
        >
          添加
        </button>
      </div>

      <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
        {docs.length === 0 ? (
          <div className="lunac-kb-drawer__empty">
            <span className="lunac-kb-drawer__empty-title">还没有加入本地资料</span>
            <span className="lunac-kb-drawer__empty-hint">
              拖入文件或粘贴路径后回车，添加完成后即可一键挂载到当前对话。
            </span>
          </div>
        ) : (
          docs.map((doc) => {
            const badgeLabel =
              indexState === "idle" && !doc.mounted
                ? indexBadgeText.idle
                : indexState === "rebuilding"
                  ? indexBadgeText.rebuilding
                  : indexState === "ready"
                    ? indexBadgeText.ready
                    : indexState === "error"
                      ? indexBadgeText.error
                      : "已挂载";
            return (
              <div
                key={doc.id}
                className="lunac-kb-drawer__row"
                data-mounted={doc.mounted ? "true" : "false"}
                style={{
                  flexDirection: "column",
                  alignItems: "stretch",
                  gap: 8,
                  padding: "9px 11px",
                  borderColor: doc.mounted
                    ? "color-mix(in srgb, var(--lunac-accent) 34%, var(--lunac-border))"
                    : undefined,
                }}
              >
                <div
                  style={{
                    display: "flex",
                    alignItems: "flex-start",
                    justifyContent: "space-between",
                    gap: 10,
                  }}
                >
                  <button
                    type="button"
                    title={doc.path}
                    onClick={() => onOpenFile?.(doc.path)}
                    style={{
                      flex: "1 1 auto",
                      minWidth: 0,
                      padding: 0,
                      border: "none",
                      background: "transparent",
                      color: "inherit",
                      fontFamily: "inherit",
                      textAlign: "left",
                      cursor: "pointer",
                    }}
                  >
                    <span
                      className="lunac-kb-drawer__name"
                      style={{ display: "block", fontWeight: 500 }}
                    >
                      {doc.name}
                    </span>
                    <span
                      style={{
                        display: "block",
                        marginTop: 2,
                        fontSize: 11,
                        color: "var(--lunac-text-muted)",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {doc.path}
                    </span>
                  </button>

                  <div
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 6,
                      flexShrink: 0,
                    }}
                  >
                    <span data-index-status={indexState} style={badgeStyle(doc)}>
                      {badgeLabel}
                    </span>
                    <button
                      type="button"
                      className="lunac-mem-popover__btn"
                      data-active={doc.mounted ? "true" : "false"}
                      aria-pressed={doc.mounted}
                      style={
                        doc.mounted
                          ? {
                              borderColor: "var(--lunac-accent)",
                              background:
                                "color-mix(in srgb, var(--lunac-accent) 16%, transparent)",
                              color: "var(--lunac-accent)",
                            }
                          : undefined
                      }
                      onClick={() =>
                        updateDocs(
                          docs.map((d) =>
                            d.id === doc.id ? { ...d, mounted: !d.mounted } : d,
                          ),
                        )
                      }
                    >
                      {doc.mounted ? "已挂载到当前对话" : "挂载到当前对话"}
                    </button>
                    <button
                      type="button"
                      className="lunac-mem-popover__btn lunac-mem-popover__btn--danger"
                      onClick={() => updateDocs(docs.filter((d) => d.id !== doc.id))}
                    >
                      移除
                    </button>
                  </div>
                </div>
              </div>
            );
          })
        )}
      </div>

      <div className="lunac-kb-drawer__foot" style={{ marginTop: "auto" }}>
        <span className="lunac-kb-drawer__hint" data-notice={notice ? "true" : "false"}>
          {notice || `已挂载 ${mountedDocs.length} / ${docs.length} 份资料`}
        </span>
        <button
          type="button"
          className="lunac-kb-drawer__apply"
          disabled={mountedDocs.length === 0}
          onClick={applyMounted}
        >
          应用挂载到当前对话
        </button>
      </div>
    </div>
  );
}
