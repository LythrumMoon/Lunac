/**
 * 桌宠控制台「挂件」页签：独立挂件（Live2D 模型 / 静态贴图）的导入、位置跟随、
 * 动作表情、动态参数驱动规则与主模型事件联动。
 *
 * 对接 `/api/pet/accessories`（GET / POST）、`/api/pet/accessories/scan` 与
 * `/api/pet/accessories/trigger`；数值改动防抖 320ms 落盘并实时同步显示窗。
 * 无 Emoji、无原生 select、无硬编码 hex、无 grab 光标。
 */

import { useEffect, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../../api/daemonBridge";

import type {
  PetAccessoryDynamicRule,
  PetAccessoryEventLink,
  PetAccessoryItem,
} from "./types";
import { Card, PlusIcon, RangeSlider, TrashIcon, ToggleSwitch } from "./ui";

interface PetAccessoryTabProps {
  /** 轻提示（保存 / 扫描失败等），接在控制台现有的 `flash` 上。 */
  onNotice?: (text: string, isError?: boolean) => void;
}

interface AccessoryScanResult {
  ok?: boolean;
  kind?: "live2d" | "image";
  path?: string;
  name?: string;
  motions?: string[];
  expressions?: string[];
  error?: string;
}

interface AccessoryListResponse {
  ok?: boolean;
  accessories?: unknown;
  error?: string;
}

interface AccessorySaveResponse {
  ok?: boolean;
  accessories?: unknown;
  error?: string;
}

interface AccessoryTriggerResponse {
  ok?: boolean;
  error?: string;
}

interface NativePickResponse {
  ok?: boolean;
  cancelled?: boolean;
  path?: string;
  paths?: string[];
}

const SAVE_DEBOUNCE_MS = 320;

const ANCHOR_MODES: ReadonlyArray<{ id: PetAccessoryItem["anchor"]; label: string }> = [
  { id: "followMain", label: "跟随主模型" },
  { id: "independent", label: "独立定位" },
];

const LAYER_MODES: ReadonlyArray<{ id: PetAccessoryItem["layer"]; label: string }> = [
  { id: "front", label: "前层" },
  { id: "back", label: "后层" },
];

const RULE_MODES: ReadonlyArray<{ id: PetAccessoryDynamicRule["mode"]; label: string }> = [
  { id: "sine", label: "正弦呼吸" },
  { id: "followHead", label: "跟随头部" },
  { id: "followMouth", label: "跟随口型" },
  { id: "followMouse", label: "跟随鼠标" },
];

const EVENT_KINDS: ReadonlyArray<{ id: PetAccessoryEventLink["event"]; label: string }> = [
  { id: "touch", label: "被触摸" },
  { id: "speak", label: "开口说话" },
  { id: "motion", label: "播放动作" },
];

const DEFAULT_TRANSFORM = {
  offsetX: 0,
  offsetY: 0,
  scale: 1,
  rotation: 0,
  opacity: 1,
} as const;

function numberOr(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function stringListOf(value: unknown): string[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value.filter(
    (item): item is string => typeof item === "string" && item.trim().length > 0,
  );
}

function normalizeRules(value: unknown): PetAccessoryDynamicRule[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value
    .filter((item): item is Record<string, unknown> => Boolean(item) && typeof item === "object")
    .map((raw) => ({
      paramId: typeof raw.paramId === "string" ? raw.paramId : "",
      mode:
        typeof raw.mode === "string" && RULE_MODES.some((mode) => mode.id === raw.mode)
          ? (raw.mode as PetAccessoryDynamicRule["mode"])
          : "sine",
      amplitude: numberOr(raw.amplitude, 0.5),
      speed: numberOr(raw.speed, 1),
    }));
}

function normalizeLinks(value: unknown): PetAccessoryEventLink[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value
    .filter((item): item is Record<string, unknown> => Boolean(item) && typeof item === "object")
    .map((raw) => {
      const link: PetAccessoryEventLink = {
        event:
          typeof raw.event === "string" && EVENT_KINDS.some((kind) => kind.id === raw.event)
            ? (raw.event as PetAccessoryEventLink["event"])
            : "touch",
      };
      if (typeof raw.motion === "string" && raw.motion.trim()) {
        link.motion = raw.motion.trim();
      }
      if (typeof raw.expression === "string" && raw.expression.trim()) {
        link.expression = raw.expression.trim();
      }
      return link;
    });
}

function normalizeAccessory(raw: unknown, index: number): PetAccessoryItem | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const record = raw as Record<string, unknown>;
  const params: Record<string, number> = {};
  if (record.params && typeof record.params === "object") {
    for (const [key, value] of Object.entries(record.params as Record<string, unknown>)) {
      if (typeof value === "number" && Number.isFinite(value)) {
        params[key] = value;
      }
    }
  }
  const item: PetAccessoryItem = {
    id:
      typeof record.id === "string" && record.id.trim()
        ? record.id.trim()
        : `acc-${index + 1}`,
    name:
      typeof record.name === "string" && record.name.trim()
        ? record.name.trim()
        : `挂件 ${index + 1}`,
    kind: record.kind === "image" ? "image" : "live2d",
    path: typeof record.path === "string" ? record.path : "",
    visible: record.visible !== false,
    layer: record.layer === "back" ? "back" : "front",
    anchor: record.anchor === "independent" ? "independent" : "followMain",
    offsetX: numberOr(record.offsetX, DEFAULT_TRANSFORM.offsetX),
    offsetY: numberOr(record.offsetY, DEFAULT_TRANSFORM.offsetY),
    scale: numberOr(record.scale, DEFAULT_TRANSFORM.scale),
    rotation: numberOr(record.rotation, DEFAULT_TRANSFORM.rotation),
    opacity: numberOr(record.opacity, DEFAULT_TRANSFORM.opacity),
    motions: stringListOf(record.motions),
    expressions: stringListOf(record.expressions),
    params,
    dynamicRules: normalizeRules(record.dynamicRules),
    eventLinks: normalizeLinks(record.eventLinks),
  };
  if (typeof record.idleMotion === "string" && record.idleMotion.trim()) {
    item.idleMotion = record.idleMotion.trim();
  }
  return item;
}

function normalizeAccessoryList(value: unknown): PetAccessoryItem[] {
  if (!Array.isArray(value)) {
    return [];
  }
  const out: PetAccessoryItem[] = [];
  value.forEach((raw, index) => {
    const item = normalizeAccessory(raw, index);
    if (item) {
      out.push(item);
    }
  });
  return out;
}

function kindLabelOf(kind: PetAccessoryItem["kind"]): string {
  return kind === "live2d" ? "Live2D" : "贴图";
}

export function PetAccessoryTab({ onNotice }: PetAccessoryTabProps) {
  const [items, setItems] = useState<PetAccessoryItem[]>([]);
  const [selectedId, setSelectedId] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [scanPath, setScanPath] = useState("");
  const [scanning, setScanning] = useState(false);
  const [picking, setPicking] = useState(false);
  const [triggering, setTriggering] = useState(false);

  const itemsRef = useRef<PetAccessoryItem[]>(items);
  const saveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const noticeRef = useRef(onNotice);

  itemsRef.current = items;
  noticeRef.current = onNotice;

  const reportError = (message: string) => {
    setError(message);
    noticeRef.current?.(message, true);
  };

  /* ---------------- 读取 / 防抖保存 ---------------- */

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    void daemonGetJson<AccessoryListResponse>("/api/pet/accessories")
      .then((payload) => {
        if (cancelled) {
          return;
        }
        const list = normalizeAccessoryList(payload?.accessories);
        setItems(list);
        setSelectedId((current) => {
          if (current && list.some((item) => item.id === current)) {
            return current;
          }
          return list[0]?.id ?? "";
        });
        setError("");
      })
      .catch((err: unknown) => {
        if (cancelled) {
          return;
        }
        setError(err instanceof Error ? err.message : "读取挂件配置失败");
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const persistAccessories = async (list: PetAccessoryItem[]) => {
    try {
      const payload = await daemonPostJson<AccessorySaveResponse>("/api/pet/accessories", {
        accessories: list,
      });
      if (payload?.ok === false) {
        throw new Error(payload.error || "保存挂件配置失败");
      }
      setError("");
    } catch (err: unknown) {
      reportError(err instanceof Error ? err.message : "保存挂件配置失败");
    }
  };

  const cancelPendingSave = () => {
    if (saveTimer.current !== null) {
      clearTimeout(saveTimer.current);
      saveTimer.current = null;
    }
  };

  // 切页签 / 关窗卸掉组件前，把还没等到的防抖落盘立刻补发。
  useEffect(
    () => () => {
      if (saveTimer.current !== null) {
        clearTimeout(saveTimer.current);
        saveTimer.current = null;
        void daemonPostJson<AccessorySaveResponse>("/api/pet/accessories", {
          accessories: itemsRef.current,
        }).catch(() => undefined);
      }
    },
    [],
  );

  const scheduleSave = () => {
    cancelPendingSave();
    saveTimer.current = setTimeout(() => {
      saveTimer.current = null;
      void persistAccessories(itemsRef.current);
    }, SAVE_DEBOUNCE_MS);
  };

  /** 立即提交（导入 / 删除这类结构性改动不等防抖）。 */
  const commitList = (next: PetAccessoryItem[]) => {
    cancelPendingSave();
    itemsRef.current = next;
    setItems(next);
    void persistAccessories(next);
  };

  type ItemMutator = Partial<PetAccessoryItem> | ((current: PetAccessoryItem) => PetAccessoryItem);

  const updateItem = (id: string, mutator: ItemMutator) => {
    // 同步更新 ref：防抖保存、紧随其后的删除 / 再次编辑都基于同一份最新列表，
    // 不会因为 React 还没重渲染而丢掉上一笔改动。
    const next = itemsRef.current.map((item) => {
      if (item.id !== id) {
        return item;
      }
      return typeof mutator === "function" ? mutator(item) : { ...item, ...mutator };
    });
    itemsRef.current = next;
    setItems(next);
    scheduleSave();
  };

  /* ---------------- 导入 ---------------- */

  const runScan = async (rawPath?: string) => {
    const target = (rawPath ?? scanPath).trim();
    if (!target) {
      setError("请先选择挂件目录 / 图片，或填写挂件路径");
      return;
    }
    setScanning(true);
    setError("");
    try {
      const result = await daemonPostJson<AccessoryScanResult>("/api/pet/accessories/scan", {
        path: target,
      });
      if (!result || result.ok === false) {
        throw new Error(result?.error || "扫描挂件失败");
      }
      const kind: PetAccessoryItem["kind"] = result.kind === "image" ? "image" : "live2d";
      const motions = stringListOf(result.motions);
      const expressions = stringListOf(result.expressions);
      const fallbackName = target.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || "未命名挂件";
      const scannedName = typeof result.name === "string" && result.name.trim() ? result.name.trim() : "";
      const scannedPath =
        typeof result.path === "string" && result.path.trim() ? result.path.trim() : target;
      const item: PetAccessoryItem = {
        id: `acc-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`,
        name: scannedName || fallbackName,
        kind,
        path: scannedPath,
        visible: true,
        layer: "front",
        anchor: "followMain",
        offsetX: DEFAULT_TRANSFORM.offsetX,
        offsetY: DEFAULT_TRANSFORM.offsetY,
        scale: DEFAULT_TRANSFORM.scale,
        rotation: DEFAULT_TRANSFORM.rotation,
        opacity: DEFAULT_TRANSFORM.opacity,
        motions,
        expressions,
        params: {},
        dynamicRules: [],
        eventLinks: [],
      };
      if (motions.length > 0) {
        item.idleMotion = motions[0];
      }
      commitList([...itemsRef.current, item]);
      setSelectedId(item.id);
      setScanPath("");
      noticeRef.current?.(`已导入挂件「${item.name}」`);
    } catch (err: unknown) {
      reportError(err instanceof Error ? err.message : "扫描挂件失败");
    } finally {
      setScanning(false);
    }
  };

  /**
   * 打开系统文件 / 目录选择器。渲染层没有通用的 `window.lunac` 文件框，
   * 这里沿用全仓库统一的 daemon 原生选择通道 `/api/core/fs/pick-native`。
   */
  const pickNative = async (mode: "directory" | "file") => {
    setPicking(true);
    setError("");
    try {
      const payload = await daemonPostJson<NativePickResponse>("/api/core/fs/pick-native", {
        mode,
        multiple: false,
      });
      if (!payload || payload.ok === false || payload.cancelled) {
        return;
      }
      const picked = (payload.paths?.[0] || payload.path || "").trim();
      if (!picked) {
        return;
      }
      setScanPath(picked);
      await runScan(picked);
    } catch (err: unknown) {
      reportError(err instanceof Error ? err.message : "打开路径选择器失败");
    } finally {
      setPicking(false);
    }
  };

  /* ---------------- 列表 / 规则操作 ---------------- */

  const removeItem = (id: string) => {
    const next = itemsRef.current.filter((item) => item.id !== id);
    commitList(next);
    if (selectedId === id) {
      setSelectedId(next[0]?.id ?? "");
    }
  };

  const trigger = async (payload: {
    id: string;
    motion?: string;
    expression?: string;
    paramId?: string;
    value?: number;
  }) => {
    setTriggering(true);
    try {
      const result = await daemonPostJson<AccessoryTriggerResponse>(
        "/api/pet/accessories/trigger",
        payload,
      );
      if (result?.ok === false) {
        throw new Error(result.error || "触发挂件失败");
      }
    } catch (err: unknown) {
      reportError(err instanceof Error ? err.message : "触发挂件失败");
    } finally {
      setTriggering(false);
    }
  };

  const addRule = (item: PetAccessoryItem) => {
    updateItem(item.id, (current) => ({
      ...current,
      dynamicRules: [
        ...(current.dynamicRules ?? []),
        { paramId: "", mode: "sine", amplitude: 0.5, speed: 1 },
      ],
    }));
  };

  const patchRule = (
    item: PetAccessoryItem,
    index: number,
    patch: Partial<PetAccessoryDynamicRule>,
  ) => {
    updateItem(item.id, (current) => ({
      ...current,
      dynamicRules: (current.dynamicRules ?? []).map((rule, i) =>
        i === index ? { ...rule, ...patch } : rule,
      ),
    }));
  };

  const removeRule = (item: PetAccessoryItem, index: number) => {
    updateItem(item.id, (current) => ({
      ...current,
      dynamicRules: (current.dynamicRules ?? []).filter((_, i) => i !== index),
    }));
  };

  const addLink = (item: PetAccessoryItem) => {
    updateItem(item.id, (current) => ({
      ...current,
      eventLinks: [...(current.eventLinks ?? []), { event: "touch" }],
    }));
  };

  const patchLink = (
    item: PetAccessoryItem,
    index: number,
    patch: Partial<PetAccessoryEventLink>,
  ) => {
    updateItem(item.id, (current) => ({
      ...current,
      eventLinks: (current.eventLinks ?? []).map((link, i) =>
        i === index ? { ...link, ...patch } : link,
      ),
    }));
  };

  const removeLink = (item: PetAccessoryItem, index: number) => {
    updateItem(item.id, (current) => ({
      ...current,
      eventLinks: (current.eventLinks ?? []).filter((_, i) => i !== index),
    }));
  };

  const setIdleMotion = (item: PetAccessoryItem, motion: string) => {
    updateItem(item.id, (current) => {
      const next: PetAccessoryItem = { ...current };
      if (motion) {
        next.idleMotion = motion;
      } else {
        delete next.idleMotion;
      }
      return next;
    });
  };

  const resetTransform = (item: PetAccessoryItem) => {
    updateItem(item.id, { ...DEFAULT_TRANSFORM });
  };

  const selected = items.find((item) => item.id === selectedId) ?? null;
  const selectedMotions = selected?.motions ?? [];
  const selectedExpressions = selected?.expressions ?? [];

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
      <Card title="导入挂件">
        <div className="lunac-pet-toolbar">
          <button
            type="button"
            className="lunac-pet-btn"
            disabled={picking || scanning}
            onClick={() => void pickNative("directory")}
          >
            选择挂件目录
          </button>
          <button
            type="button"
            className="lunac-pet-btn"
            disabled={picking || scanning}
            onClick={() => void pickNative("file")}
          >
            选择图片贴图
          </button>
          <input
            className="lunac-pet-input lunac-pet-field--grow"
            aria-label="挂件路径"
            placeholder="或粘贴 Live2D 模型目录 / 图片路径"
            value={scanPath}
            onChange={(event) => setScanPath(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && !scanning) {
                void runScan();
              }
            }}
          />
          <button
            type="button"
            className="lunac-pet-btn lunac-pet-btn--primary"
            disabled={scanning || !scanPath.trim()}
            onClick={() => void runScan()}
          >
            {scanning ? "扫描中…" : "扫描导入"}
          </button>
        </div>
        <div className="lunac-pet-note">
          自动识别 Live2D 模型目录（.model3.json）或静态图片贴图；导入后立即同步到桌宠显示窗。
        </div>
        {error ? (
          <div className="lunac-pet-note" role="alert">
            {error}
          </div>
        ) : null}
      </Card>

      <div
        style={{
          display: "grid",
          gridTemplateColumns: "minmax(220px, 1fr) minmax(320px, 2fr)",
          gap: 12,
          alignItems: "start",
        }}
      >
        <Card title={`挂件列表（${items.length}）`}>
          {loading ? (
            <div className="lunac-pet-empty">读取挂件配置中…</div>
          ) : items.length === 0 ? (
            <div className="lunac-pet-empty">还没有挂件，从上方导入</div>
          ) : (
            <div className="lunac-pet-rows">
              {items.map((item) => {
                const active = item.id === selectedId;
                return (
                  <div
                    key={item.id}
                    className="lunac-pet-row"
                    data-playing={active ? "true" : "false"}
                    style={{ flexWrap: "wrap", gap: 6 }}
                  >
                    <button
                      type="button"
                      className="lunac-pet-btn lunac-pet-btn--ghost"
                      aria-pressed={active}
                      aria-label={`选中挂件 ${item.name}`}
                      style={{
                        flex: "1 1 90px",
                        minWidth: 0,
                        justifyContent: "flex-start",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                      }}
                      onClick={() => setSelectedId(item.id)}
                    >
                      {item.name}
                    </button>
                    <span
                      className="lunac-pet-status"
                      data-ready={item.kind === "live2d" ? "true" : "false"}
                    >
                      {kindLabelOf(item.kind)}
                    </span>
                    <div className="lunac-pet-pills" role="group" aria-label={`${item.name} 图层`}>
                      {LAYER_MODES.map((layer) => (
                        <button
                          key={layer.id}
                          type="button"
                          className="lunac-pet-pill"
                          data-active={item.layer === layer.id ? "true" : "false"}
                          aria-pressed={item.layer === layer.id}
                          onClick={() => updateItem(item.id, { layer: layer.id })}
                        >
                          {layer.label}
                        </button>
                      ))}
                    </div>
                    <ToggleSwitch
                      on={item.visible}
                      hideLabel
                      label={`${item.name} 显示`}
                      onChange={(next) => updateItem(item.id, { visible: next })}
                    />
                    <button
                      type="button"
                      className="lunac-pet-icon-btn lunac-pet-icon-btn--danger"
                      aria-label={`删除挂件 ${item.name}`}
                      onClick={() => removeItem(item.id)}
                    >
                      <TrashIcon />
                    </button>
                  </div>
                );
              })}
            </div>
          )}
          <div className="lunac-pet-note">
            点击挂件名称进入右侧详情；显隐与图层切换实时生效并自动保存。
          </div>
        </Card>

        {selected ? (
          <div style={{ display: "flex", flexDirection: "column", gap: 10, minWidth: 0 }}>
            <Card title={`位置与跟随 · ${selected.name}`}>
              <div className="lunac-pet-field">
                <span className="lunac-pet-field__label">锚定</span>
                <div className="lunac-pet-pills" role="group" aria-label="锚定模式">
                  {ANCHOR_MODES.map((mode) => (
                    <button
                      key={mode.id}
                      type="button"
                      className="lunac-pet-pill"
                      data-active={selected.anchor === mode.id ? "true" : "false"}
                      aria-pressed={selected.anchor === mode.id}
                      onClick={() => updateItem(selected.id, { anchor: mode.id })}
                    >
                      {mode.label}
                    </button>
                  ))}
                </div>
              </div>
              <div className="lunac-pet-grid">
                <RangeSlider
                  label="水平偏移"
                  value={selected.offsetX}
                  min={-2000}
                  max={2000}
                  step={1}
                  digits={0}
                  onChange={(next) => updateItem(selected.id, { offsetX: next })}
                />
                <RangeSlider
                  label="垂直偏移"
                  value={selected.offsetY}
                  min={-2000}
                  max={2000}
                  step={1}
                  digits={0}
                  onChange={(next) => updateItem(selected.id, { offsetY: next })}
                />
                <RangeSlider
                  label="缩放"
                  value={selected.scale}
                  min={0.1}
                  max={5}
                  step={0.01}
                  digits={2}
                  onChange={(next) => updateItem(selected.id, { scale: next })}
                />
                <RangeSlider
                  label="旋转"
                  value={selected.rotation}
                  min={-180}
                  max={180}
                  step={1}
                  digits={0}
                  onChange={(next) => updateItem(selected.id, { rotation: next })}
                />
                <RangeSlider
                  label="不透明度"
                  value={selected.opacity}
                  min={0}
                  max={1}
                  step={0.01}
                  digits={2}
                  onChange={(next) => updateItem(selected.id, { opacity: next })}
                />
              </div>
              <div className="lunac-pet-toolbar">
                <button
                  type="button"
                  className="lunac-pet-btn"
                  onClick={() => resetTransform(selected)}
                >
                  一键复位
                </button>
                <span className="lunac-pet-note lunac-pet-note--inline">
                  数值改动会防抖保存并同步到桌宠显示窗。
                </span>
              </div>
            </Card>

            {selected.kind === "live2d" ? (
              <>
                <Card title="动作与表情">
                  <div className="lunac-pet-field">
                    <span className="lunac-pet-field__label">常驻动作</span>
                    {selectedMotions.length === 0 ? (
                      <span className="lunac-pet-note">
                        扫描结果未提供动作列表，可重新扫描模型目录。
                      </span>
                    ) : (
                      <div
                        className="lunac-pet-pills"
                        role="group"
                        aria-label="常驻循环动作"
                      >
                        <button
                          type="button"
                          className="lunac-pet-pill"
                          data-active={!selected.idleMotion ? "true" : "false"}
                          aria-pressed={!selected.idleMotion}
                          onClick={() => setIdleMotion(selected, "")}
                        >
                          无
                        </button>
                        {selectedMotions.map((motion) => (
                          <button
                            key={motion}
                            type="button"
                            className="lunac-pet-pill"
                            data-active={selected.idleMotion === motion ? "true" : "false"}
                            aria-pressed={selected.idleMotion === motion}
                            onClick={() => setIdleMotion(selected, motion)}
                          >
                            {motion}
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                  <div className="lunac-pet-toolbar">
                    <button
                      type="button"
                      className="lunac-pet-btn"
                      disabled={triggering || !selected.idleMotion}
                      onClick={() => {
                        const motion = selected.idleMotion;
                        if (motion) {
                          void trigger({ id: selected.id, motion });
                        }
                      }}
                    >
                      试播
                    </button>
                    <span className="lunac-pet-note lunac-pet-note--inline">
                      试播只在显示窗临时播放一次，不改常驻设置。
                    </span>
                  </div>
                  {selectedExpressions.length > 0 ? (
                    <div className="lunac-pet-field">
                      <span className="lunac-pet-field__label">表情</span>
                      <div className="lunac-pet-pills" role="group" aria-label="表情试播">
                        {selectedExpressions.map((expression) => (
                          <button
                            key={expression}
                            type="button"
                            className="lunac-pet-pill"
                            disabled={triggering}
                            onClick={() => void trigger({ id: selected.id, expression })}
                          >
                            {expression}
                          </button>
                        ))}
                      </div>
                    </div>
                  ) : (
                    <div className="lunac-pet-note">扫描结果未提供表情列表。</div>
                  )}
                </Card>

                <Card title="动态参数驱动规则">
                  <div className="lunac-pet-toolbar">
                    <button
                      type="button"
                      className="lunac-pet-btn"
                      onClick={() => addRule(selected)}
                    >
                      <PlusIcon />
                      <span>新增规则</span>
                    </button>
                    <span className="lunac-pet-note lunac-pet-note--inline">
                      把挂件的参数绑定到正弦呼吸或主模型姿态上。
                    </span>
                  </div>
                  {(selected.dynamicRules ?? []).length === 0 ? (
                    <div className="lunac-pet-empty">还没有动态规则</div>
                  ) : (
                    <div className="lunac-pet-rows">
                      {(selected.dynamicRules ?? []).map((rule, index) => (
                        <div
                          key={index}
                          className="lunac-pet-row"
                          style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}
                        >
                          <div className="lunac-pet-field">
                            <span className="lunac-pet-field__label">参数 ID</span>
                            <input
                              className="lunac-pet-input lunac-pet-field--grow"
                              aria-label={`规则 ${index + 1} 参数 ID`}
                              placeholder="如 ParamAngleZ"
                              value={rule.paramId}
                              onChange={(event) =>
                                patchRule(selected, index, { paramId: event.target.value })
                              }
                            />
                            <button
                              type="button"
                              className="lunac-pet-icon-btn lunac-pet-icon-btn--danger"
                              aria-label={`删除规则 ${index + 1}`}
                              onClick={() => removeRule(selected, index)}
                            >
                              <TrashIcon />
                            </button>
                          </div>
                          <div className="lunac-pet-pills" role="group" aria-label="驱动模式">
                            {RULE_MODES.map((mode) => (
                              <button
                                key={mode.id}
                                type="button"
                                className="lunac-pet-pill"
                                data-active={rule.mode === mode.id ? "true" : "false"}
                                aria-pressed={rule.mode === mode.id}
                                onClick={() => patchRule(selected, index, { mode: mode.id })}
                              >
                                {mode.label}
                              </button>
                            ))}
                          </div>
                          <RangeSlider
                            label="振幅"
                            value={rule.amplitude}
                            min={0}
                            max={2}
                            step={0.01}
                            digits={2}
                            onChange={(next) =>
                              patchRule(selected, index, { amplitude: next })
                            }
                          />
                          <RangeSlider
                            label="速度"
                            value={rule.speed}
                            min={0.1}
                            max={4}
                            step={0.05}
                            digits={2}
                            onChange={(next) => patchRule(selected, index, { speed: next })}
                          />
                        </div>
                      ))}
                    </div>
                  )}
                </Card>

                <Card title="主模型事件联动">
                  <div className="lunac-pet-toolbar">
                    <button
                      type="button"
                      className="lunac-pet-btn"
                      onClick={() => addLink(selected)}
                    >
                      <PlusIcon />
                      <span>新增联动</span>
                    </button>
                    <span className="lunac-pet-note lunac-pet-note--inline">
                      主模型被触摸 / 开口说话 / 播放动作时，同步触发挂件的动作或表情。
                    </span>
                  </div>
                  {(selected.eventLinks ?? []).length === 0 ? (
                    <div className="lunac-pet-empty">还没有事件联动</div>
                  ) : (
                    <div className="lunac-pet-rows">
                      {(selected.eventLinks ?? []).map((link, index) => (
                        <div
                          key={index}
                          className="lunac-pet-row"
                          style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}
                        >
                          <div className="lunac-pet-pills" role="group" aria-label="触发事件">
                            {EVENT_KINDS.map((kind) => (
                              <button
                                key={kind.id}
                                type="button"
                                className="lunac-pet-pill"
                                data-active={link.event === kind.id ? "true" : "false"}
                                aria-pressed={link.event === kind.id}
                                onClick={() =>
                                  patchLink(selected, index, { event: kind.id })
                                }
                              >
                                {kind.label}
                              </button>
                            ))}
                            <button
                              type="button"
                              className="lunac-pet-icon-btn lunac-pet-icon-btn--danger"
                              aria-label={`删除联动 ${index + 1}`}
                              style={{ marginLeft: "auto" }}
                              onClick={() => removeLink(selected, index)}
                            >
                              <TrashIcon />
                            </button>
                          </div>
                          <div className="lunac-pet-field">
                            <span className="lunac-pet-field__label">触发动作</span>
                            {selectedMotions.length > 0 ? (
                              <div
                                className="lunac-pet-pills"
                                role="group"
                                aria-label="联动动作"
                              >
                                <button
                                  type="button"
                                  className="lunac-pet-pill"
                                  data-active={!link.motion ? "true" : "false"}
                                  aria-pressed={!link.motion}
                                  onClick={() =>
                                    patchLink(selected, index, { motion: undefined })
                                  }
                                >
                                  不指定
                                </button>
                                {selectedMotions.map((motion) => (
                                  <button
                                    key={motion}
                                    type="button"
                                    className="lunac-pet-pill"
                                    data-active={link.motion === motion ? "true" : "false"}
                                    aria-pressed={link.motion === motion}
                                    onClick={() =>
                                      patchLink(selected, index, { motion })
                                    }
                                  >
                                    {motion}
                                  </button>
                                ))}
                              </div>
                            ) : (
                              <input
                                className="lunac-pet-input lunac-pet-field--grow"
                                aria-label="联动动作名"
                                placeholder="动作名（如 TapBody）"
                                value={link.motion ?? ""}
                                onChange={(event) =>
                                  patchLink(selected, index, {
                                    motion: event.target.value || undefined,
                                  })
                                }
                              />
                            )}
                          </div>
                          <div className="lunac-pet-field">
                            <span className="lunac-pet-field__label">触发表情</span>
                            {selectedExpressions.length > 0 ? (
                              <div
                                className="lunac-pet-pills"
                                role="group"
                                aria-label="联动表情"
                              >
                                <button
                                  type="button"
                                  className="lunac-pet-pill"
                                  data-active={!link.expression ? "true" : "false"}
                                  aria-pressed={!link.expression}
                                  onClick={() =>
                                    patchLink(selected, index, { expression: undefined })
                                  }
                                >
                                  不指定
                                </button>
                                {selectedExpressions.map((expression) => (
                                  <button
                                    key={expression}
                                    type="button"
                                    className="lunac-pet-pill"
                                    data-active={
                                      link.expression === expression ? "true" : "false"
                                    }
                                    aria-pressed={link.expression === expression}
                                    onClick={() =>
                                      patchLink(selected, index, { expression })
                                    }
                                  >
                                    {expression}
                                  </button>
                                ))}
                              </div>
                            ) : (
                              <input
                                className="lunac-pet-input lunac-pet-field--grow"
                                aria-label="联动表情名"
                                placeholder="表情名（如 F01）"
                                value={link.expression ?? ""}
                                onChange={(event) =>
                                  patchLink(selected, index, {
                                    expression: event.target.value || undefined,
                                  })
                                }
                              />
                            )}
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </Card>
              </>
            ) : (
              <Card title="贴图挂件">
                <div className="lunac-pet-note">
                  当前是静态图片贴图，只支持位置、缩放、旋转与不透明度调节；动作、动态参数与事件联动仅对 Live2D 挂件生效。
                </div>
              </Card>
            )}
          </div>
        ) : (
          <Card title="挂件详情">
            <div className="lunac-pet-empty">选择左侧挂件后编辑位置、动作与联动</div>
          </Card>
        )}
      </div>
    </div>
  );
}
