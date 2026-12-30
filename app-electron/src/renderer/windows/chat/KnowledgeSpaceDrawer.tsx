/**
 * Drop-to-Index Local Knowledge Space Drawer (私人本地资料库).
 *
 * Lets the user drag & drop local PDF / Markdown / TXT / code files into a
 * private offline knowledge space, toggle which files are mounted for the
 * current conversation, and trigger local semantic indexing via the daemon.
 *
 * Strictly linear SVG icons, zero Emoji.
 */

import { useEffect, useState, type DragEvent } from "react";

export interface KnowledgeDoc {
  id: string;
  name: string;
  path: string;
  mounted: boolean;
  addedAt: number;
}

export interface KnowledgeSpaceDrawerProps {
  open: boolean;
  onClose: () => void;
  onInjectDocs?: (docs: readonly KnowledgeDoc[]) => void;
}

const STORAGE_KEY = "lunac.knowledgeSpace.v1";

export function loadKnowledgeDocs(): KnowledgeDoc[] {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as KnowledgeDoc[];
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

function saveKnowledgeDocs(docs: KnowledgeDoc[]): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(docs));
  } catch {
    // Ignore storage quota errors.
  }
}

export function KnowledgeSpaceDrawer({
  open,
  onClose,
  onInjectDocs,
}: KnowledgeSpaceDrawerProps) {
  const [docs, setDocs] = useState<KnowledgeDoc[]>(() => loadKnowledgeDocs());
  const [dragOver, setDragOver] = useState(false);
  const [manualPath, setManualPath] = useState("");
  const [notice, setNotice] = useState("");

  // Esc 关闭抽屉（hooks 必须在提前 return 之前声明）。
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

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
      setNotice(`已加入 ${added.length} 份本地资料`);
      window.setTimeout(() => setNotice(""), 2400);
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
    try {
      const handshake = await window.lunac?.getDaemon?.();
      if (!handshake?.port) {
        setNotice("守护进程未连接");
        return;
      }
      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/mind/semantic/rebuild`, {
        method: "POST",
        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
      });
      setNotice(res.ok ? "已触发本地向量索引重建" : "索引重建请求未就绪");
    } catch {
      setNotice("无法连接索引服务");
    }
    window.setTimeout(() => setNotice(""), 2600);
  };

  const mountedDocs = docs.filter((d) => d.mounted);

  return (
    <div className="lunac-kb-drawer" role="dialog" aria-label="私人本地知识空间">
      <div className="lunac-kb-drawer__head">
        <div className="lunac-kb-drawer__heading">
          <span className="lunac-kb-drawer__title">本地知识空间</span>
          <span className="lunac-kb-drawer__subtitle">离线挂载资料，仅本机检索</span>
        </div>
        <div className="lunac-kb-drawer__head-actions">
          <button type="button" className="lunac-mem-popover__btn" onClick={() => void triggerReindex()}>
            重建索引
          </button>
          <button type="button" className="lunac-mem-popover__close" onClick={onClose}>
            关闭
          </button>
        </div>
      </div>

      <div
        className="lunac-kb-drawer__dropzone"
        data-drag-over={dragOver ? "true" : "false"}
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
          placeholder="或粘贴本地文件 / 目录路径后回车…"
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

      <div className="lunac-kb-drawer__list">
        {docs.length === 0 ? (
          <div className="lunac-kb-drawer__empty">
            <span className="lunac-kb-drawer__empty-title">还没有加入本地资料</span>
            <span className="lunac-kb-drawer__empty-hint">
              拖入文件或粘贴路径后回车，添加完成后即可勾选挂载到当前对话。
            </span>
          </div>
        ) : (
          docs.map((doc) => (
            <div key={doc.id} className="lunac-kb-drawer__row">
              <label className="lunac-kb-drawer__check">
                <input
                  type="checkbox"
                  checked={doc.mounted}
                  onChange={() =>
                    updateDocs(
                      docs.map((d) => (d.id === doc.id ? { ...d, mounted: !d.mounted } : d)),
                    )
                  }
                />
                <span className="lunac-kb-drawer__name" title={doc.path}>
                  {doc.name}
                </span>
              </label>
              <button
                type="button"
                className="lunac-mem-popover__btn lunac-mem-popover__btn--danger"
                onClick={() => updateDocs(docs.filter((d) => d.id !== doc.id))}
              >
                移除
              </button>
            </div>
          ))
        )}
      </div>

      <div className="lunac-kb-drawer__foot">
        <span className="lunac-kb-drawer__hint" data-notice={notice ? "true" : "false"}>
          {notice || `已勾选 ${mountedDocs.length} / ${docs.length} 份资料`}
        </span>
        <button
          type="button"
          className="lunac-kb-drawer__apply"
          disabled={mountedDocs.length === 0}
          onClick={() => {
            onInjectDocs?.(mountedDocs);
            onClose();
          }}
        >
          挂载到当前对话
        </button>
      </div>
    </div>
  );
}
