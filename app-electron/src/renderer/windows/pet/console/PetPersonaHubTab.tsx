/**
 * 桌宠控制台 · persona 页签。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../../api/daemonBridge";
import { PET_HUB_SUBTABS, PET_THINKING_EFFORTS } from "./types";
import { PencilIcon } from "./ui";
import { PetHistoryPanel } from "../PetHistoryPanel";
import { PetPersonaSuggestions } from "../PetPersonaSuggestions";
import { PetMemoryEvolutionTree } from "./PetMemoryEvolutionTree";
import type { PetConsoleCtx } from "./usePetConsoleCtx";

/* ------------------------------------------------------------------ */
/* 人格语言库（Few-Shot 语料）：后端 /api/pet/persona-corpus 系列接口  */
/* ------------------------------------------------------------------ */

interface PersonaCorpusEntry {
  id: string;
  scene?: string;
  trigger?: string;
  utterance: string;
  tags?: string[];
}

interface PersonaCorpusPayload {
  ok?: boolean;
  imported?: number;
  count?: number;
  entries?: unknown;
}

/** 语料文件后缀（`.jsonl` / `.json` / `.md`，顺带兼容 `.txt`）。 */
const CORPUS_FILE_ACCEPT = ".jsonl,.json,.md,.txt";
const CORPUS_FILE_EXTS = [".jsonl", ".json", ".md", ".txt"];

function normalizeCorpusEntries(payload: PersonaCorpusPayload | null | undefined): PersonaCorpusEntry[] {
  const raw: unknown[] = Array.isArray(payload?.entries) ? (payload?.entries as unknown[]) : [];
  const out: PersonaCorpusEntry[] = [];
  raw.forEach((item, index) => {
    if (!item || typeof item !== "object") {
      return;
    }
    const row = item as Record<string, unknown>;
    const utterance = typeof row.utterance === "string" ? row.utterance.trim() : "";
    if (!utterance) {
      return;
    }
    const rawId = typeof row.id === "string" ? row.id.trim() : "";
    const scene = typeof row.scene === "string" ? row.scene.trim() : "";
    const trigger = typeof row.trigger === "string" ? row.trigger.trim() : "";
    const tags = Array.isArray(row.tags)
      ? row.tags.filter((tag): tag is string => typeof tag === "string" && tag.trim().length > 0)
      : [];
    const entry: PersonaCorpusEntry = { id: rawId || `corpus-${index}`, utterance };
    if (scene) {
      entry.scene = scene;
    }
    if (trigger) {
      entry.trigger = trigger;
    }
    if (tags.length > 0) {
      entry.tags = tags;
    }
    out.push(entry);
  });
  return out;
}

/** 语料面板的共用样式（全部走 --lunac-* 变量，不写死色值）。 */
const CORPUS_BADGE_STYLE = {
  flex: "0 0 auto",
  padding: "1px 6px",
  border: "1px solid var(--lunac-border)",
  borderRadius: 999,
  background: "transparent",
  color: "var(--lunac-text-muted)",
  fontSize: 10,
  lineHeight: "16px",
  whiteSpace: "nowrap",
} as const;

/**
 * 「人格语言库（Few-Shot 语料）」区块：
 * 虚线文件添加槽（预览工作区同款）+ 语料条目的紧凑预览 / 单条删除 / 一键清空。
 */
function PersonaCorpusPanel({
  personaId,
  personaName,
  onNotice,
}: {
  personaId: string;
  personaName?: string;
  onNotice?: (text: string, isError?: boolean) => void;
}) {
  const [entries, setEntries] = useState<PersonaCorpusEntry[]>([]);
  const [count, setCount] = useState(0);
  const [loading, setLoading] = useState(false);
  const [importing, setImporting] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [busyId, setBusyId] = useState("");
  const [dragOver, setDragOver] = useState(false);
  const [collapsed, setCollapsed] = useState(false);
  const [reloadTick, setReloadTick] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const notify = useCallback(
    (text: string, isError = false) => {
      onNotice?.(text, isError);
    },
    [onNotice],
  );

  const applyPayload = useCallback((payload: PersonaCorpusPayload | null | undefined) => {
    const list = normalizeCorpusEntries(payload);
    setEntries(list);
    const nextCount =
      typeof payload?.count === "number" && Number.isFinite(payload.count) ? payload.count : list.length;
    setCount(nextCount);
  }, []);

  // 切换到别的人格时自动拉取该人格的语料库。
  useEffect(() => {
    if (!personaId) {
      setEntries([]);
      setCount(0);
      return;
    }
    let cancelled = false;
    setLoading(true);
    daemonGetJson<PersonaCorpusPayload>(
      `/api/pet/persona-corpus?personaId=${encodeURIComponent(personaId)}`,
    )
      .then((payload) => {
        if (!cancelled && mounted.current) {
          applyPayload(payload);
        }
      })
      .catch(() => {
        if (!cancelled && mounted.current) {
          setEntries([]);
          setCount(0);
        }
      })
      .finally(() => {
        if (!cancelled && mounted.current) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [personaId, reloadTick, applyPayload]);

  /** 逐个文件导入：Electron 下拿得到本地 `file.path` 就直接传 path，否则读文本传 content。 */
  const importFiles = useCallback(
    async (files: File[]) => {
      if (!personaId) {
        notify("请先选择一个人格", true);
        return;
      }
      const accepted = files.filter((file) => {
        const name = (file.name || "").trim().toLowerCase();
        return CORPUS_FILE_EXTS.some((ext) => name.endsWith(ext));
      });
      if (accepted.length === 0) {
        notify("仅支持 .jsonl / .json / .md 语料文件", true);
        return;
      }
      setImporting(true);
      let total = 0;
      let failed = 0;
      for (const file of accepted) {
        const rawPath = (file as File & { path?: unknown }).path;
        const localPath = typeof rawPath === "string" ? rawPath.trim() : "";
        try {
          let payload: PersonaCorpusPayload;
          if (localPath) {
            payload = await daemonPostJson<PersonaCorpusPayload>("/api/pet/persona-corpus/import", {
              personaId,
              path: localPath,
              mode: "append",
            });
          } else {
            const content = await file.text();
            payload = await daemonPostJson<PersonaCorpusPayload>("/api/pet/persona-corpus/import", {
              personaId,
              content,
              mode: "append",
            });
          }
          if (mounted.current) {
            applyPayload(payload);
          }
          if (typeof payload?.imported === "number" && Number.isFinite(payload.imported)) {
            total += payload.imported;
          } else {
            total += normalizeCorpusEntries(payload).length;
          }
        } catch {
          failed += 1;
        }
      }
      if (!mounted.current) {
        return;
      }
      setImporting(false);
      setReloadTick((tick) => tick + 1);
      if (failed > 0 && total === 0) {
        notify("导入语料失败", true);
      } else if (failed > 0) {
        notify(`已导入 ${total} 条语料，${failed} 个文件失败`, true);
      } else {
        notify(`已导入 ${total} 条语料`);
      }
    },
    [applyPayload, notify, personaId],
  );

  const deleteEntry = useCallback(
    async (entry: PersonaCorpusEntry) => {
      if (!personaId) {
        return;
      }
      setBusyId(entry.id);
      try {
        const payload = await daemonPostJson<PersonaCorpusPayload>("/api/pet/persona-corpus/delete", {
          personaId,
          id: entry.id,
          utterance: entry.utterance,
        });
        if (mounted.current) {
          applyPayload(payload);
        }
      } catch {
        if (mounted.current) {
          notify("删除语料失败", true);
        }
      } finally {
        if (mounted.current) {
          setBusyId("");
        }
      }
    },
    [applyPayload, notify, personaId],
  );

  const clearAll = useCallback(async () => {
    if (!personaId) {
      return;
    }
    setClearing(true);
    try {
      const payload = await daemonPostJson<PersonaCorpusPayload>("/api/pet/persona-corpus/clear", {
        personaId,
      });
      if (mounted.current) {
        applyPayload(payload ?? { ok: true, count: 0, entries: [] });
      }
    } catch {
      if (mounted.current) {
        notify("清空语料失败", true);
      }
    } finally {
      if (mounted.current) {
        setClearing(false);
      }
    }
  }, [applyPayload, notify, personaId]);

  const countLabel = loading ? "载入中…" : `已载入 ${count} 条`;
  const ownerLabel = personaName?.trim() || "当前人格";

  return (
    <div
      className="lunac-pet-field lunac-pet-field--spaced"
      data-testid="pet-persona-corpus"
      style={{ display: "flex", flexDirection: "column", gap: 8 }}
    >
      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
        <button
          type="button"
          aria-expanded={!collapsed}
          aria-label="展开或收起人格语言库"
          onClick={() => setCollapsed((value) => !value)}
          style={{
            display: "flex",
            alignItems: "center",
            gap: 6,
            padding: 0,
            border: "none",
            background: "transparent",
            color: "var(--lunac-text)",
            fontFamily: "var(--lunac-font-ui)",
            fontSize: 12,
            fontWeight: 600,
            cursor: "pointer",
          }}
        >
          <svg
            width="12"
            height="12"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
            style={{
              transform: collapsed ? "rotate(-90deg)" : "rotate(0deg)",
              transition: "transform 120ms ease",
            }}
          >
            <path d="M6 9l6 6 6-6" />
          </svg>
          <span>{`人格语言库（Few-Shot 语料）· ${ownerLabel}`}</span>
        </button>
        <span
          data-testid="pet-persona-corpus-count"
          style={{ fontSize: 11, color: "var(--lunac-text-muted)", whiteSpace: "nowrap" }}
        >
          {countLabel}
        </span>
        {count > 0 ? (
          <button
            type="button"
            className="lunac-pet-btn"
            disabled={clearing || loading}
            aria-label="清空当前人格语料库"
            title="清空当前人格的语料库"
            onClick={() => {
              void clearAll();
            }}
            style={{ marginLeft: "auto", fontSize: 11, padding: "2px 10px" }}
          >
            {clearing ? "清空中…" : "清空"}
          </button>
        ) : null}
      </div>

      {collapsed ? null : (
        <>
          <button
            type="button"
            data-testid="pet-persona-corpus-add"
            aria-label="导入语料文件（.jsonl / .json / .md）"
            title="点击选择或直接拖入 .jsonl / .json / .md 语料文件"
            disabled={!personaId || importing}
            onClick={() => inputRef.current?.click()}
            onDragEnter={(event) => {
              event.preventDefault();
              setDragOver(true);
            }}
            onDragOver={(event) => {
              event.preventDefault();
              setDragOver(true);
            }}
            onDragLeave={(event) => {
              const next = event.relatedTarget as Node | null;
              if (!next || !event.currentTarget.contains(next)) {
                setDragOver(false);
              }
            }}
            onDrop={(event) => {
              event.preventDefault();
              setDragOver(false);
              const dropped = Array.from(event.dataTransfer?.files ?? []);
              if (dropped.length > 0) {
                void importFiles(dropped);
              }
            }}
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
              gap: 6,
              flex: "0 0 auto",
              width: "100%",
              boxSizing: "border-box",
              minHeight: 32,
              padding: "6px 10px",
              border: `1px dashed ${
                dragOver ? "rgba(var(--lunac-accent-rgb), 0.6)" : "var(--lunac-border)"
              }`,
              borderRadius: 8,
              background: dragOver ? "rgba(var(--lunac-accent-rgb), 0.1)" : "transparent",
              color: dragOver ? "var(--lunac-text)" : "var(--lunac-text-muted)",
              fontFamily: "var(--lunac-font-ui)",
              fontSize: 12,
              cursor: "pointer",
              transition:
                "border-color 120ms ease, background-color 120ms ease, color 120ms ease",
            }}
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.9"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M12 5v14M5 12h14" />
            </svg>
            <span>{importing ? "正在导入语料…" : "导入语料文件（.jsonl / .json / .md）"}</span>
          </button>
          <input
            ref={inputRef}
            type="file"
            accept={CORPUS_FILE_ACCEPT}
            multiple
            hidden
            aria-label="选择语料文件"
            onChange={(event) => {
              const picked = Array.from(event.target.files ?? []);
              event.target.value = "";
              if (picked.length > 0) {
                void importFiles(picked);
              }
            }}
          />

          {entries.length > 0 ? (
            <div
              data-testid="pet-persona-corpus-list"
              style={{
                display: "flex",
                flexDirection: "column",
                gap: 2,
                maxHeight: 180,
                overflowY: "auto",
                padding: 6,
                border: "1px solid var(--lunac-border)",
                borderRadius: 8,
                background: "var(--lunac-surface)",
                boxSizing: "border-box",
              }}
            >
              {entries.map((entry) => (
                <div
                  key={entry.id}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    gap: 6,
                    padding: "3px 2px",
                    minWidth: 0,
                  }}
                >
                  {entry.scene ? <span style={CORPUS_BADGE_STYLE}>{entry.scene}</span> : null}
                  <span
                    title={entry.trigger ? `${entry.trigger} · ${entry.utterance}` : entry.utterance}
                    style={{
                      flex: "1 1 auto",
                      minWidth: 0,
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                      fontSize: 11,
                      lineHeight: "18px",
                      color: "var(--lunac-text-dim)",
                    }}
                  >
                    {entry.utterance}
                  </span>
                  <button
                    type="button"
                    disabled={busyId === entry.id}
                    aria-label={`删除语料 ${entry.utterance.slice(0, 20)}`}
                    title="删除这条语料"
                    onClick={() => {
                      void deleteEntry(entry);
                    }}
                    style={{
                      flex: "0 0 auto",
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "center",
                      width: 20,
                      height: 20,
                      padding: 0,
                      border: "none",
                      borderRadius: 6,
                      background: "transparent",
                      color: "var(--lunac-text-muted)",
                      cursor: "pointer",
                    }}
                  >
                    <svg
                      width="12"
                      height="12"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="1.9"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      aria-hidden="true"
                    >
                      <path d="M6 6l12 12M18 6L6 18" />
                    </svg>
                  </button>
                </div>
              ))}
            </div>
          ) : (
            <div className="lunac-pet-note" style={{ fontSize: 11 }}>
              {loading
                ? "正在载入语料…"
                : "尚未导入语料文件：点击上方虚线槽选择文件，或把 .jsonl / .json / .md 文件直接拖进来"}
            </div>
          )}
        </>
      )}
    </div>
  );
}

export function PetPersonaHubTab({ ctx }: { ctx: PetConsoleCtx }) {
  const {
    hubTab, setHubTab, personaId, petMemory, setPetMemory, petMemoryLoading, petMemorySaving,
    setPersonaEditor, petEffort, flash, commitPetEffort, savePetMemory, clearPetMemory,
    commitPersona, mergedPersonas, activePersona, reloadPetPersonas,
  } = ctx;

  return (
          <div className="lunac-pet-hub" data-testid="pet-persona-hub">
            <aside className="lunac-pet-hub__rail" aria-label="桌宠人格列表">
              <button
                type="button"
                className="lunac-pet-btn lunac-pet-btn--primary"
                aria-label="新增桌宠人格预设"
                onClick={() => setPersonaEditor({ persona: null })}
              >
                + 新增预设
              </button>
              <div className="lunac-pet-hub__rail-list">
                {mergedPersonas.map((persona) => (
                  <div key={persona.id} className="lunac-pet-hub__rail-item">
                    <button
                      type="button"
                      className="lunac-pet-hub__rail-btn"
                      data-active={personaId === persona.id ? "true" : "false"}
                      aria-label={`切换到桌宠人格 ${persona.name}`}
                      aria-pressed={personaId === persona.id}
                      onClick={() => commitPersona(persona.id)}
                    >
                      <span className="lunac-pet-hub__rail-name" title={persona.name}>
                        {persona.name}
                      </span>
                    </button>
                    <button
                      type="button"
                      className="lunac-pet-hub__rail-edit"
                      aria-label={`编辑桌宠人格 ${persona.name}`}
                      title="编辑桌宠人格"
                      onClick={(event) => {
                        event.stopPropagation();
                        setPersonaEditor({ persona });
                      }}
                    >
                      <PencilIcon />
                    </button>
                  </div>
                ))}
              </div>
            </aside>
            <section className="lunac-pet-hub__main">
              <div
                className="lunac-pet-hub__subtabs"
                role="tablist"
                aria-label="人格与对话子页签"
              >
                {PET_HUB_SUBTABS.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    role="tab"
                    className="lunac-pet-hub__subtab"
                    data-active={hubTab === item.id ? "true" : "false"}
                    aria-selected={hubTab === item.id}
                    onClick={() => setHubTab(item.id)}
                  >
                    {item.label}
                  </button>
                ))}
              </div>
              {hubTab === "profile" ? (
                <div className="lunac-pet-hub__pane" data-testid="pet-hub-profile">
                  <div className="lunac-pet-hub__persona-head">
                    <h3 className="lunac-pet-hub__persona-name">
                      {activePersona?.name ?? "跟随当前 AI 人格"}
                    </h3>
                    <button
                      type="button"
                      className="lunac-pet-btn lunac-pet-btn--primary"
                      aria-label="编辑当前人格"
                      disabled={!activePersona}
                      onClick={() => {
                        if (activePersona) {
                          setPersonaEditor({ persona: activePersona });
                        }
                      }}
                    >
                      编辑当前人格
                    </button>
                  </div>
                  <div className="lunac-pet-note">
                    {activePersona?.description?.trim() || "暂无简介"}
                  </div>
                  <div className="lunac-pet-field">
                    <span className="lunac-pet-field__label">提示词摘要</span>
                    <div className="lunac-pet-hub__prompt">
                      {activePersona?.prompt?.trim() || "尚未填写人格提示词"}
                    </div>
                  </div>
                  <div className="lunac-pet-field lunac-pet-field--spaced">
                    <span className="lunac-pet-field__label">桌宠思考力度</span>
                    <div
                      className="lunac-pet-pills"
                      role="group"
                      aria-label="桌宠思考力度"
                      data-effort={petEffort}
                    >
                      {PET_THINKING_EFFORTS.map((item) => (
                        <button
                          key={item.id}
                          type="button"
                          className="lunac-pet-pill"
                          data-active={petEffort === item.id ? "true" : "false"}
                          aria-pressed={petEffort === item.id}
                          onClick={() => commitPetEffort(item.id)}
                        >
                          {item.label}
                        </button>
                      ))}
                    </div>
                  </div>
                  <PersonaCorpusPanel
                    personaId={personaId}
                    personaName={activePersona?.name}
                    onNotice={flash}
                  />
                </div>
              ) : null}
              {hubTab === "history" ? (
                <div
                  className="lunac-pet-hub__pane lunac-pet-hub__pane--fill"
                  data-testid="pet-hub-history"
                >
                  <PetHistoryPanel personaId={personaId} embedded onNotice={flash} />
                </div>
              ) : null}
              {hubTab === "memory" ? (
                <div
                  className="lunac-pet-hub__pane lunac-pet-hub__pane--fill"
                  data-testid="pet-hub-memory"
                >
                  <PetMemoryEvolutionTree
                    personaId={personaId}
                    personaName={activePersona?.name}
                    memory={petMemory}
                    memoryLoading={petMemoryLoading}
                    memorySaving={petMemorySaving}
                    personas={mergedPersonas}
                    onMemoryChange={setPetMemory}
                    onSaveMemory={savePetMemory}
                    onClearMemory={clearPetMemory}
                    onAdopted={reloadPetPersonas}
                    onNotice={flash}
                  />
                </div>
              ) : null}
              {hubTab === "evolve" ? (
                <div className="lunac-pet-hub__pane" data-testid="pet-hub-evolve">
                  <PetPersonaSuggestions
                    personaId={personaId}
                    personaName={activePersona?.name}
                    onNotice={flash}
                    onAdopted={reloadPetPersonas}
                  />
                </div>
              ) : null}
            </section>
          </div>
  );
}
