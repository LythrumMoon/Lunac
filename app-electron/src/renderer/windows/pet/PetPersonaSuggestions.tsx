/**
 * 桌宠人格「提示词自举建议」区块（切片 S3 / W5 树画布升级）。
 *
 * 后端会攒下若干条待审建议（`GET /api/pet/persona/suggestions`）：用户按自己
 * 的定向微调文本后「采纳到提示词」（`POST .../adopt`），或直接「删除」
 * （`POST .../delete`，真删除）。没有待审条目时只留一行极简提示，不占版面。
 *
 * W5：从列表升级为**可拖拽平移 + 滚轮光标锚定缩放（0.4x-2.0x）的 SVG 贝塞尔树**
 * ——左侧根节点是当前人格名，向右分叉到每条建议节点；点节点在下方展示详情编辑区。
 * 零重型图库：连线是纯 SVG cubic bezier，节点是 HTML 卡片，平移用
 * `pointerdown/move/up`（按禁令不写 grab / grabbing 光标）。颜色一律走 CSS 变量。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import type {
  PointerEvent as ReactPointerEvent,
  WheelEvent as ReactWheelEvent,
} from "react";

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
  /** 左侧根节点显示的当前人格名（缺省显示「当前人格」）。 */
  personaName?: string;
  /** 采纳成功后的回调（宿主用它重拉人格列表）。 */
  onAdopted?: () => void;
  /** 轻提示，接在控制台现有的 `flash` 上。 */
  onNotice?: (text: string, isError?: boolean) => void;
}

const ZOOM_MIN = 0.4;
const ZOOM_MAX = 2.0;
const ZOOM_STEP = 0.15;

const ROOT_W = 190;
const ROOT_H = 58;
const NODE_W = 236;
const NODE_H = 58;
const COL_GAP = 132;
const ROW_GAP = 16;
const PAD = 32;

interface TreeLayout {
  width: number;
  height: number;
  root: { x: number; y: number };
  nodes: Array<{ id: string; x: number; y: number }>;
}

/** 左侧根节点 -> 右侧一列建议节点的确定性布局。 */
function buildLayout(items: PetPersonaSuggestion[]): TreeLayout {
  const count = items.length;
  const rowsHeight = Math.max(
    NODE_H,
    count * NODE_H + Math.max(0, count - 1) * ROW_GAP,
  );
  const height = rowsHeight + PAD * 2;
  const width = PAD + ROOT_W + COL_GAP + NODE_W + PAD;
  const rootX = PAD;
  const rootY = (height - ROOT_H) / 2;
  const nodeX = PAD + ROOT_W + COL_GAP;
  const nodes = items.map((item, index) => ({
    id: typeof item.id === "string" ? item.id : "",
    x: nodeX,
    y: PAD + index * (NODE_H + ROW_GAP),
  }));
  return { width, height, root: { x: rootX, y: rootY }, nodes };
}

/** 三次贝塞尔：根节点右中点 -> 建议节点左中点。 */
function edgePath(x1: number, y1: number, x2: number, y2: number): string {
  const bend = Math.max(36, (x2 - x1) * 0.5);
  return `M ${x1} ${y1} C ${x1 + bend} ${y1}, ${x2 - bend} ${y2}, ${x2} ${y2}`;
}

/** 一条建议的完整理由（缺省给一句兜底）。 */
function reasonOf(item: PetPersonaSuggestion): string {
  const reason = typeof item.reason === "string" ? item.reason.trim() : "";
  if (reason) {
    return reason;
  }
  const suggestion = typeof item.suggestion === "string" ? item.suggestion.trim() : "";
  return suggestion || "从最近的对话里学到一条可微调的提示词建议";
}

/** 节点上的理由摘要（过长时截断，完整文本留给详情区）。 */
function reasonSummary(item: PetPersonaSuggestion): string {
  const text = reasonOf(item);
  return text.length > 34 ? `${text.slice(0, 34)}…` : text;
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
  personaName,
  onAdopted,
  onNotice,
}: PetPersonaSuggestionsProps) {
  const [items, setItems] = useState<PetPersonaSuggestion[]>([]);
  /** 每条建议的用户可编辑草稿（默认填入后端给的 `suggestion`）。 */
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [busyId, setBusyId] = useState("");
  /** 递增即重新拉一次建议列表（采纳之后）。 */
  const [tick, setTick] = useState(0);
  /** 画布平移 / 缩放（缩放 0.4x-2.0x）。 */
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [zoom, setZoom] = useState(1);
  const [selectedId, setSelectedId] = useState("");
  const dragRef = useRef<{
    x: number;
    y: number;
    panX: number;
    panY: number;
    pointerId: number;
  } | null>(null);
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
        // 默认选中第一条建议；当前选中的还在就保持不变。
        setSelectedId((current) => {
          if (current && list.some((item) => item.id === current)) {
            return current;
          }
          const first = list[0]?.id;
          return typeof first === "string" ? first : "";
        });
      })
      .catch(() => {
        if (!cancelled && mounted.current) {
          setItems([]);
          setSelectedId("");
        }
      });
    return () => {
      cancelled = true;
    };
  }, [personaId, tick]);

  const layout = useMemo(() => buildLayout(items), [items]);
  const selectedItem = items.find((item) => item.id === selectedId) ?? null;
  const rootName = personaName?.trim() || "当前人格";

  // ── 画布拖动（空白处按住平移；按禁令不写 grab / grabbing 光标）──
  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    const target = event.target as HTMLElement | null;
    if (target?.closest?.("[data-pet-tree-node='true']")) {
      return;
    }
    dragRef.current = {
      x: event.clientX,
      y: event.clientY,
      panX: pan.x,
      panY: pan.y,
      pointerId: event.pointerId,
    };
    try {
      event.currentTarget.setPointerCapture?.(event.pointerId);
    } catch {
      // 指针捕获在部分环境不可用；平移仍然靠 move / up 事件工作。
    }
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) {
      return;
    }
    setPan({
      x: drag.panX + (event.clientX - drag.x),
      y: drag.panY + (event.clientY - drag.y),
    });
  };

  const onPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) {
      return;
    }
    dragRef.current = null;
    try {
      event.currentTarget.releasePointerCapture?.(event.pointerId);
    } catch {
      // 同上。
    }
  };

  // 滚轮缩放：以鼠标光标为锚点，光标指向的画布逻辑点保持不动。
  const onWheel = (event: ReactWheelEvent<HTMLDivElement>) => {
    event.preventDefault();
    event.stopPropagation();
    const direction = event.deltaY < 0 ? 1 : -1;
    const rect = event.currentTarget.getBoundingClientRect();
    const mx = event.clientX - rect.left;
    const my = event.clientY - rect.top;
    const nextZoom = Math.min(
      ZOOM_MAX,
      Math.max(ZOOM_MIN, Math.round((zoom + direction * ZOOM_STEP) * 100) / 100),
    );
    if (nextZoom === zoom) {
      return;
    }
    const scale = nextZoom / zoom;
    setZoom(nextZoom);
    setPan((current) => ({
      x: mx - (mx - current.x) * scale,
      y: my - (my - current.y) * scale,
    }));
  };

  const center = () => {
    setPan({ x: 0, y: 0 });
    setZoom(1);
  };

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
        const remaining = items.filter((item) => item.id !== id);
        setItems(remaining);
        setDrafts((current) => {
          const next = { ...current };
          delete next[id];
          return next;
        });
        setSelectedId((current) => {
          if (current !== id) {
            return current;
          }
          const next = remaining[0]?.id;
          return typeof next === "string" ? next : "";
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
    <div className="lunac-pet-card" data-testid="pet-persona-suggestions">
      <div className="lunac-pet-tree__bar">
        <span className="lunac-pet-tree__title">提示词自举树</span>
        <span className="lunac-pet-tree__count">待审 {items.length} 条</span>
        <div className="lunac-pet-tree__zoom" role="group" aria-label="自举树画布缩放">
          <button
            type="button"
            className="lunac-pet-tree__zoom-btn"
            aria-label="缩小自举树画布"
            data-testid="pet-tree-zoom-out"
            onClick={() =>
              setZoom((value) =>
                Math.max(ZOOM_MIN, Math.round((value - ZOOM_STEP) * 100) / 100),
              )
            }
          >
            -
          </button>
          <span className="lunac-pet-tree__zoom-value">{Math.round(zoom * 100)}%</span>
          <button
            type="button"
            className="lunac-pet-tree__zoom-btn"
            aria-label="放大自举树画布"
            data-testid="pet-tree-zoom-in"
            onClick={() =>
              setZoom((value) =>
                Math.min(ZOOM_MAX, Math.round((value + ZOOM_STEP) * 100) / 100),
              )
            }
          >
            +
          </button>
        </div>
        <button
          type="button"
          className="lunac-pet-btn"
          data-testid="pet-tree-center"
          onClick={center}
        >
          一键居中
        </button>
      </div>

      {items.length === 0 ? (
        <div className="lunac-pet-note">提示词自举建议：暂无待审条目。</div>
      ) : (
        <>
          <div
            className="lunac-pet-tree__viewport"
            data-testid="pet-tree-viewport"
            onWheel={onWheel}
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={onPointerUp}
            onPointerCancel={onPointerUp}
          >
            <div
              className="lunac-pet-tree__canvas"
              data-testid="pet-tree-canvas"
              style={{
                width: layout.width,
                height: layout.height,
                transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
              }}
            >
              <svg
                className="lunac-pet-tree__edges"
                width={layout.width}
                height={layout.height}
                aria-hidden="true"
              >
                {layout.nodes.map((node) => (
                  <path
                    key={`edge-${node.id}`}
                    className="lunac-pet-tree__edge"
                    data-active={node.id === selectedId ? "true" : "false"}
                    d={edgePath(
                      layout.root.x + ROOT_W,
                      layout.root.y + ROOT_H / 2,
                      node.x,
                      node.y + NODE_H / 2,
                    )}
                  />
                ))}
              </svg>
              <div
                className="lunac-pet-tree__root"
                style={{
                  left: layout.root.x,
                  top: layout.root.y,
                  width: ROOT_W,
                  height: ROOT_H,
                }}
                title={rootName}
              >
                <span className="lunac-pet-tree__root-label">当前人格</span>
                <span className="lunac-pet-tree__root-name">{rootName}</span>
              </div>
              {items.map((item, index) => {
                const id = typeof item.id === "string" ? item.id : "";
                const node = layout.nodes[index];
                if (!node) {
                  return null;
                }
                return (
                  <button
                    key={id}
                    type="button"
                    className="lunac-pet-tree__node"
                    data-pet-tree-node="true"
                    data-active={selectedId === id ? "true" : "false"}
                    data-testid={`pet-tree-node-${id}`}
                    style={{
                      left: node.x,
                      top: node.y,
                      width: NODE_W,
                      height: NODE_H,
                    }}
                    title={reasonOf(item)}
                    onClick={() => setSelectedId(id)}
                  >
                    <span className="lunac-pet-tree__node-reason">{reasonSummary(item)}</span>
                  </button>
                );
              })}
            </div>
          </div>

          {selectedItem ? (
            <div className="lunac-pet-tree__detail" data-testid="pet-tree-detail">
              <div className="lunac-pet-tree__detail-reason">{reasonOf(selectedItem)}</div>
              <textarea
                className="lunac-pet-persona-modal__textarea"
                aria-label="提示词自举建议文本"
                rows={4}
                value={drafts[selectedId] ?? ""}
                onChange={(event) => {
                  const value = event.target.value;
                  setDrafts((current) => ({ ...current, [selectedId]: value }));
                }}
              />
              <div className="lunac-pet-toolbar">
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  disabled={busyId === selectedId}
                  onClick={() => adopt(selectedId)}
                >
                  采纳到提示词
                </button>
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--danger"
                  disabled={busyId === selectedId}
                  onClick={() => remove(selectedId)}
                >
                  删除
                </button>
              </div>
            </div>
          ) : null}
        </>
      )}
    </div>
  );
}
