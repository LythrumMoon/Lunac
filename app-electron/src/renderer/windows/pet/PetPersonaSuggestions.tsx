/**
 * 桌宠人格「提示词自举建议」区块（切片 S3）。
 *
 * 后端会攒下若干条待审建议（`GET /api/pet/persona/suggestions`）：用户按自己
 * 的定向微调文本后「采纳到提示词」（`POST .../adopt`），或直接「删除」
 * （`POST .../delete`，真删除）。没有待审条目时只留一行极简提示，不占版面。
 *
 * 从 `PetConsole.tsx`（历史巨石）里抽出来的独立子模块：控制台只留一行挂载。
 * 0 Emoji、0 硬编码 hex，样式全部复用 `styles/pet.css` 的 `lunac-pet-*` 类。
 */

import { useEffect, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";

/**
 * 一条人格提示词自举建议（`GET /api/pet/persona/suggestions` 的条目）。
 */
export interface PetPersonaSuggestion {
  id?: string;
  personaId?: string;
  /** 为什么建议这样改（一句话理由）。 */
  reason?: string;
  /** 建议写入提示词的文本。 */
  suggestion?: string;
  /** `pending` / `adopted` / `deleted`；缺省当待审。 */
  status?: string;
}

export interface PetPersonaSuggestionsProps {
  /** 当前桌宠人格 id：只留属于这个人格的待审建议（没带 personaId 的视为通用）。 */
  personaId: string;
  /** 采纳成功后的回调（宿主用它重拉人格列表）。 */
  onAdopted?: () => void;
  /** 轻提示，接在控制台现有的 `flash` 上。 */
  onNotice?: (text: string, isError?: boolean) => void;
}

/** 把接口回包归一成待审建议列表（兼容直接返回数组的形态）。 */
function pendingSuggestions(payload: unknown, personaId: string): PetPersonaSuggestion[] {
  const envelope = (payload ?? {}) as { suggestions?: unknown };
  const raw: unknown[] = Array.isArray(envelope.suggestions)
    ? envelope.suggestions
    : Array.isArray(payload)
      ? payload
      : [];
  return raw
    .filter((item): item is PetPersonaSuggestion => Boolean(item) && typeof item === "object")
    .filter((item) => {
      const status = typeof item.status === "string" ? item.status.trim().toLowerCase() : "";
      if (status && status !== "pending") {
        return false;
      }
      const owner = typeof item.personaId === "string" ? item.personaId.trim() : "";
      return !owner || !personaId || owner === personaId;
    })
    .filter((item) => typeof item.id === "string" && item.id.trim().length > 0);
}

export function PetPersonaSuggestions({
  personaId,
  onAdopted,
  onNotice,
}: PetPersonaSuggestionsProps) {
  const [items, setItems] = useState<PetPersonaSuggestion[]>([]);
  /** 每条建议的用户可编辑草稿（默认填入后端给的 `suggestion`）。 */
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [busyId, setBusyId] = useState("");
  /** 递增即重新拉一次建议列表（采纳之后）。 */
  const [tick, setTick] = useState(0);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    daemonGetJson<{ suggestions?: unknown }>("/api/pet/persona/suggestions")
      .then((payload) => {
        if (cancelled || !mounted.current) {
          return;
        }
        const list = pendingSuggestions(payload, personaId);
        setItems(list);
        setDrafts((current) => {
          const next: Record<string, string> = {};
          for (const item of list) {
            const id = typeof item.id === "string" ? item.id : "";
            if (!id) {
              continue;
            }
            next[id] = current[id] ?? (typeof item.suggestion === "string" ? item.suggestion : "");
          }
          return next;
        });
      })
      .catch(() => {
        if (!cancelled && mounted.current) {
          setItems([]);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [personaId, tick]);

  /** 采纳一条建议：把用户微调后的文本写进人格提示词，再重拉建议与人格。 */
  const adopt = (id: string) => {
    const editedText = (drafts[id] ?? "").trim();
    if (!editedText) {
      onNotice?.("建议文本为空，无法采纳", true);
      return;
    }
    setBusyId(id);
    daemonPostJson("/api/pet/persona/suggestions/adopt", { id, editedText })
      .then(() => {
        if (!mounted.current) {
          return;
        }
        onNotice?.("已采纳到提示词");
        onAdopted?.();
        setTick((value) => value + 1);
      })
      .catch((cause: unknown) => {
        onNotice?.(cause instanceof Error ? cause.message : "采纳提示词建议失败", true);
      })
      .finally(() => {
        if (mounted.current) {
          setBusyId("");
        }
      });
  };

  /** 删除一条建议（真删除，删完不会再回来）。 */
  const remove = (id: string) => {
    setBusyId(id);
    daemonPostJson("/api/pet/persona/suggestions/delete", { id })
      .then(() => {
        if (!mounted.current) {
          return;
        }
        setItems((current) => current.filter((item) => item.id !== id));
        setDrafts((current) => {
          const next = { ...current };
          delete next[id];
          return next;
        });
        onNotice?.("已删除这条建议");
      })
      .catch((cause: unknown) => {
        onNotice?.(cause instanceof Error ? cause.message : "删除提示词建议失败", true);
      })
      .finally(() => {
        if (mounted.current) {
          setBusyId("");
        }
      });
  };

  return (
    <div className="lunac-pet-rows" data-testid="pet-persona-suggestions">
      {items.length === 0 ? (
        <div className="lunac-pet-note">提示词自举建议：暂无待审条目。</div>
      ) : (
        items.map((item) => {
          const id = typeof item.id === "string" ? item.id : "";
          const busy = busyId === id;
          const reason =
            typeof item.reason === "string" && item.reason.trim()
              ? item.reason.trim()
              : "从最近的对话里学到一条可微调的提示词建议";
          return (
            <div key={id} className="lunac-pet-card">
              <div className="lunac-pet-card__head">
                <h3 className="lunac-pet-card__title">提示词自举建议</h3>
              </div>
              <div className="lunac-pet-note">{reason}</div>
              <textarea
                className="lunac-pet-persona-modal__textarea"
                aria-label="提示词自举建议文本"
                rows={4}
                value={drafts[id] ?? ""}
                onChange={(event) => {
                  const value = event.target.value;
                  setDrafts((current) => ({ ...current, [id]: value }));
                }}
              />
              <div className="lunac-pet-toolbar">
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  disabled={busy}
                  onClick={() => adopt(id)}
                >
                  采纳到提示词
                </button>
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--danger"
                  disabled={busy}
                  onClick={() => remove(id)}
                >
                  删除
                </button>
              </div>
            </div>
          );
        })
      )}
    </div>
  );
}
