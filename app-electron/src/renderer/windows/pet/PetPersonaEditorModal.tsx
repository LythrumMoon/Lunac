/**
 * Pet V4 切片 A：桌宠专属人格设置弹窗（新增 / 编辑）。
 *
 * 桌宠人格与 AI 设置里的人格彻底解耦：这里只读写 `/api/pet/personas*`，
 * 并把该人格的专属记忆（`GET/POST /api/pet/memory`）一起收进弹窗里编辑。
 */

import { useEffect, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";

import "../../styles/pet.css";

export type PetPersonaReplyLength = "short" | "medium" | "detailed";
export type PetPersonaEffort = "off" | "low" | "medium";

/** `pet_v4::personas_save` 落盘的字段集合（`builtin` 由后端保持）。 */
export interface PetPersonaRecord {
  id: string;
  name: string;
  description?: string;
  address?: string;
  replyLength?: PetPersonaReplyLength;
  thinkingEffort?: PetPersonaEffort;
  prompt?: string;
  memoryEnabled?: boolean;
  builtin?: boolean;
}

export interface PetPersonaEditorModalProps {
  open: boolean;
  /** 传入已有人格 = 编辑；`null` = 新增桌宠人格。 */
  persona?: PetPersonaRecord | null;
  onClose: () => void;
  onSaved?: (persona: PetPersonaRecord) => void;
  onDeleted?: (id: string) => void;
}

const REPLY_LENGTHS: ReadonlyArray<{ id: PetPersonaReplyLength; label: string }> = [
  { id: "short", label: "简短" },
  { id: "medium", label: "适中" },
  { id: "detailed", label: "详尽" },
];

const EFFORTS: ReadonlyArray<{ id: PetPersonaEffort; label: string }> = [
  { id: "off", label: "关闭" },
  { id: "low", label: "低" },
  { id: "medium", label: "中" },
];

/** `pet_v4::safe_id` 只收 `[A-Za-z0-9_-]`，新 id 也照这个字符集生成。 */
function freshPersonaId(): string {
  return `pet-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
}

function blankPersona(): PetPersonaRecord {
  return {
    id: freshPersonaId(),
    name: "",
    description: "",
    address: "",
    replyLength: "short",
    thinkingEffort: "low",
    prompt: "",
    memoryEnabled: true,
    builtin: false,
  };
}

export function PetPersonaEditorModal({
  open,
  persona,
  onClose,
  onSaved,
  onDeleted,
}: PetPersonaEditorModalProps) {
  const [draft, setDraft] = useState<PetPersonaRecord>(blankPersona);
  const [memory, setMemory] = useState("");
  const [memoryLoading, setMemoryLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const personaId = persona?.id ?? "";

  useEffect(() => {
    if (!open) {
      return;
    }
    const base: PetPersonaRecord = persona
      ? {
          ...persona,
          description: persona.description ?? "",
          address: persona.address ?? "",
          replyLength: persona.replyLength ?? "short",
          thinkingEffort: persona.thinkingEffort ?? "low",
          prompt: persona.prompt ?? "",
        }
      : blankPersona();
    setDraft(base);
    setMemory("");
    setNotice("");
    setBusy(false);
    let cancelled = false;
    setMemoryLoading(true);
    daemonGetJson<{ content?: string }>(
      `/api/pet/memory?personaId=${encodeURIComponent(base.id)}`,
    )
      .then((payload) => {
        if (!cancelled) {
          setMemory(typeof payload?.content === "string" ? payload.content : "");
        }
      })
      .catch(() => {
        if (!cancelled) {
          setMemory("");
        }
      })
      .finally(() => {
        if (!cancelled) {
          setMemoryLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [open, personaId]);

  if (!open) {
    return null;
  }

  const save = async () => {
    if (busy) {
      return;
    }
    setBusy(true);
    setNotice("");
    const payload: PetPersonaRecord = {
      id: draft.id,
      name: draft.name.trim() || "未命名人格",
      description: (draft.description ?? "").trim(),
      address: (draft.address ?? "").trim(),
      replyLength: draft.replyLength ?? "short",
      thinkingEffort: draft.thinkingEffort ?? "low",
      prompt: (draft.prompt ?? "").trim(),
      memoryEnabled: draft.memoryEnabled !== false,
      builtin: Boolean(draft.builtin),
    };
    try {
      const saved = await daemonPostJson<{
        ok?: boolean;
        error?: string;
        persona?: PetPersonaRecord;
      }>("/api/pet/personas/save", payload);
      if (saved?.ok === false) {
        setNotice(saved.error || "保存桌宠人格失败");
        return;
      }
      const memorySaved = await daemonPostJson<{ ok?: boolean; error?: string }>(
        "/api/pet/memory",
        { personaId: payload.id, content: memory },
      );
      if (memorySaved?.ok === false) {
        setNotice(`人格已保存，但专属记忆写入失败：${memorySaved.error ?? ""}`);
        return;
      }
      onSaved?.(saved?.persona ?? payload);
      onClose();
    } catch (error) {
      setNotice(`保存失败：${(error as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  const clearMemory = async () => {
    if (busy) {
      return;
    }
    setMemory("");
    try {
      const cleared = await daemonPostJson<{ ok?: boolean; error?: string }>(
        "/api/pet/memory",
        { personaId: draft.id, content: "" },
      );
      setNotice(cleared?.ok === false ? cleared.error || "清空记忆失败" : "已清空该人格专属记忆");
    } catch (error) {
      setNotice(`清空记忆失败：${(error as Error).message}`);
    }
  };

  const remove = async () => {
    if (busy || draft.builtin) {
      return;
    }
    setBusy(true);
    setNotice("");
    try {
      const removed = await daemonPostJson<{ ok?: boolean; error?: string }>(
        "/api/pet/personas/delete",
        { id: draft.id },
      );
      if (removed?.ok === false) {
        setNotice(removed.error || "删除桌宠人格失败");
        return;
      }
      onDeleted?.(draft.id);
      onClose();
    } catch (error) {
      setNotice(`删除失败：${(error as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className="lunac-pet-persona-modal"
      role="presentation"
      onClick={onClose}
    >
      <div
        className="lunac-pet-persona-modal__card"
        role="dialog"
        aria-modal="true"
        aria-label={persona ? "编辑桌宠人格" : "新增桌宠人格"}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="lunac-pet-persona-modal__head">
          <span className="lunac-pet-persona-modal__title">
            {persona ? "编辑桌宠人格" : "新增桌宠人格"}
          </span>
          <button
            type="button"
            className="lunac-pet-persona-modal__btn"
            onClick={onClose}
          >
            取消
          </button>
        </div>

        <div className="lunac-pet-persona-modal__row">
          <label className="lunac-pet-persona-modal__field">
            <span className="lunac-pet-persona-modal__label">名称</span>
            <input
              className="lunac-pet-persona-modal__input"
              aria-label="桌宠人格名称"
              placeholder="例如：温柔陪伴"
              value={draft.name}
              onChange={(event) => setDraft({ ...draft, name: event.target.value })}
            />
          </label>
          <label className="lunac-pet-persona-modal__field">
            <span className="lunac-pet-persona-modal__label">简介</span>
            <input
              className="lunac-pet-persona-modal__input"
              aria-label="桌宠人格简介"
              placeholder="一句话说明这个人格的语气"
              value={draft.description ?? ""}
              onChange={(event) =>
                setDraft({ ...draft, description: event.target.value })
              }
            />
          </label>
        </div>

        <label className="lunac-pet-persona-modal__field">
          <span className="lunac-pet-persona-modal__label">称呼我为</span>
          <input
            className="lunac-pet-persona-modal__input"
            aria-label="桌宠称呼我为"
            placeholder="例如：老板 / 指挥官 / 你的昵称"
            value={draft.address ?? ""}
            onChange={(event) => setDraft({ ...draft, address: event.target.value })}
          />
        </label>

        <div className="lunac-pet-persona-modal__field">
          <span className="lunac-pet-persona-modal__label">回复篇幅</span>
          <div
            className="lunac-pet-persona-modal__pills"
            role="group"
            aria-label="回复篇幅"
          >
            {REPLY_LENGTHS.map((item) => (
              <button
                key={item.id}
                type="button"
                className="lunac-pet-persona-modal__pill"
                data-active={draft.replyLength === item.id ? "true" : "false"}
                aria-pressed={draft.replyLength === item.id}
                onClick={() => setDraft({ ...draft, replyLength: item.id })}
              >
                {item.label}
              </button>
            ))}
          </div>
        </div>

        <div className="lunac-pet-persona-modal__field">
          <span className="lunac-pet-persona-modal__label">思考力度</span>
          <div
            className="lunac-pet-persona-modal__pills"
            role="group"
            aria-label="思考力度"
          >
            {EFFORTS.map((item) => (
              <button
                key={item.id}
                type="button"
                className="lunac-pet-persona-modal__pill"
                data-active={draft.thinkingEffort === item.id ? "true" : "false"}
                aria-pressed={draft.thinkingEffort === item.id}
                onClick={() => setDraft({ ...draft, thinkingEffort: item.id })}
              >
                {item.label}
              </button>
            ))}
          </div>
        </div>

        <label className="lunac-pet-persona-modal__field">
          <span className="lunac-pet-persona-modal__label">提示词描述</span>
          <textarea
            className="lunac-pet-persona-modal__textarea"
            aria-label="桌宠人格提示词描述"
            rows={5}
            placeholder="这个人格怎么说话、关注什么、不要做什么"
            value={draft.prompt ?? ""}
            onChange={(event) => setDraft({ ...draft, prompt: event.target.value })}
          />
        </label>

        <div className="lunac-pet-persona-modal__memory">
          <div className="lunac-pet-persona-modal__memory-bar">
            <span className="lunac-pet-persona-modal__label">该人格专属记忆</span>
            <button
              type="button"
              className="lunac-pet-persona-modal__btn"
              aria-label="清空该人格专属记忆"
              onClick={() => void clearMemory()}
            >
              一键清空
            </button>
          </div>
          <textarea
            className="lunac-pet-persona-modal__textarea"
            aria-label="该人格专属记忆"
            rows={5}
            placeholder={memoryLoading ? "正在读取该人格的记忆…" : "这个人格独立记住的事情（Markdown 文本）"}
            value={memory}
            onChange={(event) => setMemory(event.target.value)}
          />
          <span className="lunac-pet-persona-modal__note">
            记忆按人格隔离存放在 state/pet-memory/&lt;id&gt;.md，与其他桌宠人格互不影响。
          </span>
        </div>

        {notice ? (
          <div className="lunac-pet-persona-modal__notice" role="status">
            {notice}
          </div>
        ) : null}

        <div className="lunac-pet-persona-modal__foot">
          {persona && !draft.builtin ? (
            <button
              type="button"
              className="lunac-pet-persona-modal__btn lunac-pet-persona-modal__btn--danger"
              aria-label="删除该桌宠人格"
              disabled={busy}
              onClick={() => void remove()}
            >
              删除人格
            </button>
          ) : null}
          <span className="lunac-pet-persona-modal__spacer" />
          <button
            type="button"
            className="lunac-pet-persona-modal__btn"
            onClick={onClose}
          >
            取消
          </button>
          <button
            type="button"
            className="lunac-pet-persona-modal__btn lunac-pet-persona-modal__btn--primary"
            disabled={busy}
            onClick={() => void save()}
          >
            {busy ? "保存中" : "保存"}
          </button>
        </div>
      </div>
    </div>
  );
}
