/**
 * 知识空间工作站标签页（Wave 4.3 真后端 + 内容可感知资料卡）：
 * - 对接后端 `/api/kb/{docs,add,mount,delete,reindex}`，支持 `.docx`/`.pptx`/`.xlsx`/`.md`/代码与目录解析；
 * - 虚线拖放区可点击弹系统文件选择器；拖拽使用 Electron 32+ `webUtils.getPathForFile` 拿完整路径；
 * - 右侧按钮不再锁死：空输入时为「选择文件」，填路径后自动切为「添加路径」；
 * - 顶部显示挂载总览带，每张卡片展示单文档状态、明确报错原因与前 2 行初步内容预览（excerpt）。
 */

import { useCallback, useEffect, useRef, useState, type DragEvent } from "react";
import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";
import { loadKnowledgeDocs, type KnowledgeDoc } from "../chat/KnowledgeSpaceDrawer";

export interface KnowledgeTabProps {
  sessionId?: string;
  onOpenFile?: (path: string) => void;
  onInjectDocs?: (docs: readonly KnowledgeDoc[]) => void;
}

interface RichKbDoc extends KnowledgeDoc {
  ext?: string;
  sizeBytes?: number;
  status?: "ready" | "error" | "idle";
  error?: string;
  excerpt?: string;
  charCount?: number;
  chunkCount?: number;
}

interface KbCatalogPayload {
  ok?: boolean;
  docs?: Array<{
    id: string;
    path: string;
    name: string;
    ext?: string;
    sizeBytes?: number;
    status?: "ready" | "error";
    error?: string;
    excerpt?: string;
    charCount?: number;
    chunkCount?: number;
    mounted?: boolean;
    updatedAt?: number;
  }>;
  summary?: {
    total: number;
    mountedCount: number;
    mountedChars: number;
    mountedChunks: number;
  };
}

const STORAGE_KEY = "lunac.knowledgeSpace.v1";

function saveFallback(docs: RichKbDoc[]): void {
  try {
    window.localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify(
        docs.map((d) => ({
          id: d.id,
          name: d.name,
          path: d.path,
          mounted: d.mounted,
          addedAt: d.addedAt,
        })),
      ),
    );
  } catch {
    // ignore
  }
}

function mapServerDocs(payload: KbCatalogPayload | null): RichKbDoc[] {
  if (!payload?.docs || !Array.isArray(payload.docs)) return [];
  return payload.docs.map((d) => ({
    id: d.id,
    path: d.path,
    name: d.name,
    ext: d.ext || d.name.split(".").pop()?.toUpperCase() || "FILE",
    sizeBytes: d.sizeBytes ?? 0,
    status: d.status ?? "ready",
    error: d.error ?? "",
    excerpt: d.excerpt ?? "",
    charCount: d.charCount ?? 0,
    chunkCount: d.chunkCount ?? 0,
    mounted: Boolean(d.mounted),
    addedAt: d.updatedAt ?? Date.now(),
  }));
}

export function KnowledgeTab({ sessionId = "default", onOpenFile, onInjectDocs }: KnowledgeTabProps) {
  const [docs, setDocs] = useState<RichKbDoc[]>(() =>
    loadKnowledgeDocs().map((d) => ({ ...d, status: "idle" })),
  );
  const [dragOver, setDragOver] = useState(false);
  const [manualPath, setManualPath] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const noticeTimer = useRef<number | null>(null);

  const flashNotice = useCallback((text: string) => {
    setNotice(text);
    if (noticeTimer.current !== null) {
      window.clearTimeout(noticeTimer.current);
    }
    noticeTimer.current = window.setTimeout(() => setNotice(""), 3200);
  }, []);

  useEffect(
    () => () => {
      if (noticeTimer.current !== null) window.clearTimeout(noticeTimer.current);
    },
    [],
  );

  const syncFromDaemon = useCallback(async () => {
    try {
      const res = await daemonGetJson<KbCatalogPayload>(
        `/api/kb/docs?sessionId=${encodeURIComponent(sessionId)}`,
      );
      if (res?.ok && Array.isArray(res.docs)) {
        const mapped = mapServerDocs(res);
        setDocs(mapped);
        saveFallback(mapped);
      }
    } catch {
      // 无 daemon 时保持本地回退列表
    }
  }, [sessionId]);

  useEffect(() => {
    void syncFromDaemon();
  }, [syncFromDaemon]);

  const addPaths = useCallback(
    async (paths: string[]) => {
      const clean = paths.map((p) => p.trim()).filter(Boolean);
      if (clean.length === 0) return;
      setBusy(true);
      let okAdded = 0;
      let errMsg = "";
      try {
        for (const p of clean) {
          try {
            const res = await daemonPostJson<{
              ok?: boolean;
              doc?: { status?: string; error?: string };
              catalog?: KbCatalogPayload;
            }>("/api/kb/add", { path: p, sessionId });
            if (res?.catalog?.ok) {
              const mapped = mapServerDocs(res.catalog);
              setDocs(mapped);
              saveFallback(mapped);
            }
            if (res?.doc?.status === "error" && res.doc.error) {
              errMsg = res.doc.error;
            } else {
              okAdded += 1;
            }
          } catch (err) {
            errMsg = err instanceof Error ? err.message : "添加失败";
          }
        }
        if (okAdded > 0 && !errMsg) {
          flashNotice(`已索引并挂载 ${okAdded} 份本地资料`);
        } else if (errMsg) {
          flashNotice(`部分资料需注意：${errMsg}`);
        }
      } finally {
        setBusy(false);
      }
    },
    [sessionId, flashNotice],
  );

  const pickNativeFiles = useCallback(async () => {
    try {
      const picked = await daemonPostJson<{
        ok?: boolean;
        path?: string;
        paths?: string[];
      }>("/api/core/fs/pick-native", { mode: "file", multiple: true });
      const list = Array.isArray(picked?.paths)
        ? picked.paths
        : picked?.path
          ? [picked.path]
          : [];
      if (list.length > 0) {
        await addPaths(list);
      }
    } catch {
      flashNotice("无法唤起系统文件选择器，可直接拖入文件或粘贴路径");
    }
  }, [addPaths, flashNotice]);

  const handleDrop = (ev: DragEvent<HTMLDivElement>) => {
    ev.preventDefault();
    ev.stopPropagation();
    setDragOver(false);
    const files = Array.from(ev.dataTransfer?.files ?? []);
    const paths = files
      .map((f) => {
        const bridged = (window.lunac as { getPathForFile?: (file: File) => string } | undefined)?.getPathForFile?.(f);
        const legacy = (f as File & { path?: string }).path;
        return (bridged || legacy || "").trim();
      })
      .filter(Boolean);
    if (paths.length === 0) {
      flashNotice("未能读取拖入文件的完整路径，请点击虚线区选择文件");
      return;
    }
    void addPaths(paths);
  };

  const toggleMount = async (doc: RichKbDoc) => {
    const nextMounted = !doc.mounted;
    try {
      const res = await daemonPostJson<KbCatalogPayload>("/api/kb/mount", {
        id: doc.id,
        sessionId,
        mounted: nextMounted,
      });
      if (res?.ok) {
        const mapped = mapServerDocs(res);
        setDocs(mapped);
        saveFallback(mapped);
        onInjectDocs?.(mapped.filter((d) => d.mounted && d.status !== "error"));
        return;
      }
    } catch {
      // fallback local toggle
    }
    const localNext = docs.map((d) => (d.id === doc.id ? { ...d, mounted: nextMounted } : d));
    setDocs(localNext);
    saveFallback(localNext);
  };

  const removeDoc = async (doc: RichKbDoc) => {
    try {
      const res = await daemonPostJson<KbCatalogPayload>("/api/kb/delete", {
        id: doc.id,
        sessionId,
      });
      if (res?.ok) {
        const mapped = mapServerDocs(res);
        setDocs(mapped);
        saveFallback(mapped);
        flashNotice(`已移除 ${doc.name}`);
        return;
      }
    } catch {
      // fallback local
    }
    const localNext = docs.filter((d) => d.id !== doc.id);
    setDocs(localNext);
    saveFallback(localNext);
  };

  const triggerReindex = async () => {
    setBusy(true);
    try {
      const res = await daemonPostJson<KbCatalogPayload & { reindexed?: number; failed?: number }>(
        "/api/kb/reindex",
        { sessionId },
      );
      if (res?.ok) {
        const mapped = mapServerDocs(res);
        setDocs(mapped);
        saveFallback(mapped);
        flashNotice(
          `重建完成：成功 ${res.reindexed ?? mapped.length} 份${
            res.failed ? `，异常 ${res.failed} 份` : ""
          }`,
        );
      } else {
        flashNotice("重建索引失败");
      }
    } catch (err) {
      flashNotice(`无法连接知识库索引服务：${err instanceof Error ? err.message : ""}`);
    } finally {
      setBusy(false);
    }
  };

  const mountedReady = docs.filter((d) => d.mounted && d.status !== "error");
  const totalChars = mountedReady.reduce((sum, d) => sum + (d.charCount ?? 0), 0);
  const totalChunks = mountedReady.reduce((sum, d) => sum + (d.chunkCount ?? 0), 0);

  return (
    <div className="lunac-knowledge-tab lunac-kb-v2" aria-label="知识空间">
      <header className="lunac-kb-v2__head">
        <div>
          <div className="lunac-kb-v2__title">知识空间</div>
          <div className="lunac-kb-v2__summary">
            当前对话已挂载 {mountedReady.length} 份 · 共 {(totalChars / 1000).toFixed(1)} 千字 ·{" "}
            {totalChunks} 检索片段
          </div>
        </div>
        <button
          type="button"
          className="lunac-mem-popover__btn"
          disabled={busy}
          onClick={() => void triggerReindex()}
        >
          {busy ? "处理中…" : "重建索引"}
        </button>
      </header>

      <div
        role="button"
        tabIndex={0}
        className="lunac-kb-drawer__dropzone lunac-kb-v2__dropzone"
        data-drag-over={dragOver ? "true" : "false"}
        onClick={() => void pickNativeFiles()}
        onKeyDown={(ev) => {
          if (ev.key === "Enter" || ev.key === " ") {
            ev.preventDefault();
            void pickNativeFiles();
          }
        }}
        onDragOver={(ev) => {
          ev.preventDefault();
          setDragOver(true);
        }}
        onDragLeave={() => setDragOver(false)}
        onDrop={handleDrop}
      >
        <span className="lunac-kb-drawer__dropzone-title">
          点击选择文件，或将资料拖入此处建立本地知识库
        </span>
        <span className="lunac-kb-drawer__dropzone-hint">
          原生支持 DOCX / PPTX / XLSX / Markdown / 代码与目录，索引与预览全部离线驻留本机
        </span>
      </div>

      <div className="lunac-kb-drawer__manual">
        <input
          type="text"
          className="lunac-kb-drawer__input"
          placeholder="粘贴本地文件或目录绝对路径后回车，或直接点右侧选择文件…"
          value={manualPath}
          onChange={(ev) => setManualPath(ev.target.value)}
          onKeyDown={(ev) => {
            if (ev.key === "Enter" && manualPath.trim()) {
              void addPaths([manualPath]);
              setManualPath("");
            }
          }}
        />
        <button
          type="button"
          className="lunac-mem-popover__btn"
          disabled={busy}
          onClick={() => {
            if (manualPath.trim()) {
              void addPaths([manualPath]);
              setManualPath("");
            } else {
              void pickNativeFiles();
            }
          }}
        >
          {manualPath.trim() ? "添加路径" : "选择文件"}
        </button>
      </div>

      {notice ? (
        <div className="lunac-kb-v2__notice" role="status">
          {notice}
        </div>
      ) : null}

      <div className="lunac-kb-v2__list">
        {docs.length === 0 ? (
          <div className="lunac-kb-drawer__empty">
            <span className="lunac-kb-drawer__empty-title">还没有加入本地资料</span>
            <span className="lunac-kb-drawer__empty-hint">
              点击上方虚线区或直接拖入文档，即可查看初步内容预览并挂载到当前对话。
            </span>
          </div>
        ) : (
          docs.map((doc) => {
            const isError = doc.status === "error";
            const statusText = isError
              ? `异常：${doc.error || "无法读取"}`
              : doc.mounted
                ? `已挂载 · ${doc.chunkCount ?? 0} 片段`
                : `已就绪 · ${doc.chunkCount ?? 0} 片段`;
            return (
              <article
                key={doc.id}
                className="lunac-kb-v2__card"
                data-mounted={doc.mounted ? "true" : "false"}
                data-error={isError ? "true" : "false"}
              >
                <div className="lunac-kb-v2__card-top">
                  <span className="lunac-kb-v2__ext">{doc.ext || "FILE"}</span>
                  <span className="lunac-kb-v2__name" title={doc.path}>
                    {doc.name}
                  </span>
                  <span className="lunac-kb-v2__status" data-error={isError ? "true" : "false"}>
                    {statusText}
                  </span>
                </div>
                {doc.excerpt ? (
                  <p className="lunac-kb-v2__excerpt">{doc.excerpt}</p>
                ) : isError ? (
                  <p className="lunac-kb-v2__excerpt lunac-kb-v2__excerpt--err">{doc.error}</p>
                ) : null}
                <div className="lunac-kb-v2__card-foot">
                  <span className="lunac-kb-v2__path" title={doc.path}>
                    {doc.path}
                  </span>
                  <div className="lunac-kb-v2__card-actions">
                    <button
                      type="button"
                      className="lunac-kb-v2__link"
                      onClick={() => onOpenFile?.(doc.path)}
                    >
                      预览全文
                    </button>
                    <button
                      type="button"
                      className="lunac-kb-v2__link"
                      onClick={() => void toggleMount(doc)}
                    >
                      {doc.mounted ? "取消挂载" : "挂载"}
                    </button>
                    <button
                      type="button"
                      className="lunac-kb-v2__link lunac-kb-v2__link--danger"
                      onClick={() => void removeDoc(doc)}
                    >
                      移除
                    </button>
                  </div>
                </div>
              </article>
            );
          })
        )}
      </div>

      {mountedReady.length > 0 && onInjectDocs ? (
        <footer className="lunac-kb-v2__foot">
          <button
            type="button"
            className="lunac-mem-popover__btn"
            onClick={() => {
              onInjectDocs(mountedReady);
              flashNotice(`已应用 ${mountedReady.length} 份资料挂载到当前对话`);
            }}
          >
            应用挂载到当前对话（{mountedReady.length}）
          </button>
        </footer>
      ) : null}
    </div>
  );
}
