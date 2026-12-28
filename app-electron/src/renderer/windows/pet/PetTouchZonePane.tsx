/**
 * 桌宠控制台「触碰」分页（Pet V5 切片 5 → 切片 P2 从「外观」拆出独立分页）。
 *
 * 左栏 = 宽幅模型热区画布：
 *  - 选中热区置顶高亮并显示 8 向缩放手柄（四角 + 四边中点）与框内平移，
 *    左上角标出层级序号；未选中热区半透明弱化并隐藏手柄；
 *  - 多个热区重叠处支持「连续点击 / 滚轮」切层，被压住的热区也能选到；
 *  - 拖动 / 缩放与右栏 2 × 2 网格（X / Y · 宽 / 高）数值框双向实时同步，画布边界夹取 +
 *    最小 6% × 6% 保护。
 * 右栏 = 热区参数（名称、删除、优先级）与轻点 / 抚摸 / 连点 3 次的动作绑定，
 * 改动经防抖自动 `POST /api/pet/touch-profile` 落盘（模型同目录 `lunac-touch.json`）。
 *
 * 颜色一律用 `styles/pet.css` 的 `--lunac-pet-*` 变量，不写死 hex；无原生 `<select>`、无 Emoji。
 */

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";

/** 模型专属触碰规范（`lunac-touch.json`）：每项 = 一个热区 + 三种手势绑定。 */
export type PetTouchGesture = "tap" | "stroke" | "combo3";

export interface PetTouchStep {
  motion?: string;
  expression?: string;
  say?: string;
  followCursor?: boolean;
  params?: Record<string, number>;
}

export interface PetTouchZone {
  id: string;
  label: string;
  hitArea?: string;
  rect: [number, number, number, number];
  tap?: PetTouchStep;
  stroke?: PetTouchStep;
  combo3?: PetTouchStep;
}

export interface PetTouchProfile {
  version: number;
  zones: PetTouchZone[];
}

/** 热区最小边长（占画布 6%）：手柄怎么拖都不会缩成一条缝。 */
const MIN_RECT = 0.06;

/** 8 个预置快捷部位：坐标互不重叠，整幅画面从上到下依次铺开。 */
const TOUCH_AREA_PRESETS: { id: string; label: string; rect: [number, number, number, number] }[] = [
  { id: "head", label: "头顶", rect: [0.3, 0, 0.4, 0.12] },
  { id: "ears", label: "耳朵", rect: [0.18, 0.12, 0.64, 0.1] },
  { id: "face", label: "脸颊", rect: [0.32, 0.22, 0.36, 0.12] },
  { id: "shoulder", label: "肩部", rect: [0.16, 0.34, 0.68, 0.1] },
  { id: "chest", label: "胸口", rect: [0.34, 0.44, 0.32, 0.12] },
  { id: "hand", label: "手部", rect: [0.08, 0.56, 0.28, 0.12] },
  { id: "body", label: "身体", rect: [0.36, 0.56, 0.28, 0.28] },
  { id: "tail", label: "尾巴", rect: [0.7, 0.68, 0.24, 0.2] },
];

const TOUCH_GESTURES: { id: PetTouchGesture; label: string }[] = [
  { id: "tap", label: "轻点" },
  { id: "stroke", label: "抚摸" },
  { id: "combo3", label: "连点3次" },
];

const TOUCH_RECT_LABELS = ["X", "Y", "宽", "高"];

/** 8 向缩放手柄：四角 + 四边中点。 */
type HandleId = "nw" | "n" | "ne" | "e" | "se" | "s" | "sw" | "w";

const TOUCH_HANDLES: HandleId[] = ["nw", "n", "ne", "e", "se", "s", "sw", "w"];

/** 宿主桥：截图 + 消息派发（preload 没预留时全部走可选链）。 */
interface TouchBridge {
  dispatchPetMessage?: (message: {
    type: string;
    id?: string;
    text?: string;
  }) => Promise<boolean>;
  capturePetPreview?: () => Promise<string | null>;
}

function touchBridge(): TouchBridge | undefined {
  if (typeof window === "undefined") {
    return undefined;
  }
  return (window as unknown as { lunac?: TouchBridge }).lunac;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function round3(value: number): number {
  return Math.round(value * 1000) / 1000;
}

function numField(raw: unknown, fallback: number, min: number, max: number): number {
  const value = Number(raw);
  if (!Number.isFinite(value)) {
    return fallback;
  }
  return clamp(value, min, max);
}

/** 一个手势绑定只留非空字段（空的成员直接摘掉，磁盘上不写一堆空串）。 */
function normalizePetTouchStep(raw: unknown): PetTouchStep | undefined {
  const source = (raw ?? {}) as Record<string, unknown>;
  const step: PetTouchStep = {};
  if (typeof source.motion === "string" && source.motion.trim()) {
    step.motion = source.motion.trim();
  }
  if (typeof source.expression === "string" && source.expression.trim()) {
    step.expression = source.expression.trim();
  }
  if (typeof source.say === "string" && source.say.trim()) {
    step.say = source.say.trim();
  }
  if (source.followCursor === true) {
    step.followCursor = true;
  }
  if (source.params && typeof source.params === "object") {
    const params: Record<string, number> = {};
    for (const [id, value] of Object.entries(source.params as Record<string, unknown>)) {
      const num = Number(value);
      if (Number.isFinite(num) && num) {
        params[id] = num;
      }
    }
    if (Object.keys(params).length) {
      step.params = params;
    }
  }
  return Object.keys(step).length ? step : undefined;
}

/** 把 daemon 回的 `profile` 收成一份完整规范。 */
export function normalizePetTouchProfile(raw: unknown): PetTouchProfile {
  const source = (raw ?? {}) as Record<string, unknown>;
  const list = Array.isArray(source.zones) ? source.zones : [];
  const zones: PetTouchZone[] = [];
  for (const item of list.slice(0, 48)) {
    const zone = (item ?? {}) as Record<string, unknown>;
    const rect = Array.isArray(zone.rect) ? zone.rect : [];
    const id = String(zone.id ?? "").trim() || `zone-${zones.length + 1}`;
    const label = String(zone.label ?? "").trim() || id;
    zones.push({
      id,
      label,
      hitArea:
        typeof zone.hitArea === "string" && zone.hitArea.trim() ? zone.hitArea.trim() : undefined,
      rect: [
        numField(rect[0], 0.3, 0, 1),
        numField(rect[1], 0, 0, 1),
        numField(rect[2], 0.4, MIN_RECT, 1),
        numField(rect[3], 0.24, MIN_RECT, 1),
      ],
      tap: normalizePetTouchStep(zone.tap),
      stroke: normalizePetTouchStep(zone.stroke),
      combo3: normalizePetTouchStep(zone.combo3),
    });
  }
  return { version: 1, zones };
}

/** `GET /api/pet/touch-profile` → 当前模型同目录下的 `lunac-touch.json`。 */
export async function loadPetTouchProfile(): Promise<PetTouchProfile> {
  const payload = await daemonGetJson<{ ok?: boolean; profile?: unknown }>("/api/pet/touch-profile");
  return normalizePetTouchProfile(payload?.profile);
}

/** `POST /api/pet/touch-profile` → 落盘到当前模型同目录的 `lunac-touch.json`。 */
export async function savePetTouchProfile(profile: PetTouchProfile): Promise<PetTouchProfile> {
  const payload = await daemonPostJson<{ ok?: boolean; profile?: unknown; error?: string }>(
    "/api/pet/touch-profile",
    profile,
  );
  if (payload?.ok === false) {
    throw new Error(payload.error || "保存触碰规范失败");
  }
  return normalizePetTouchProfile(payload?.profile ?? profile);
}

/** 自定义下拉（0 原生 `<select>`）：选当前模型已扫描出的动作，空值 = 不绑定。 */
function TouchPick({
  value,
  options,
  label,
  onChange,
}: {
  value: string;
  options: string[];
  label: string;
  onChange: (next: string) => void;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div className="lunac-pet-pick" data-open={open ? "true" : "false"}>
      <button
        type="button"
        className="lunac-pet-pick__btn"
        aria-label={label}
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        <span className="lunac-pet-pick__value">{value || "不绑定"}</span>
        <svg className="lunac-pet-pick__caret" viewBox="0 0 12 12" aria-hidden="true">
          <path
            d="M2.5 4.5 L6 8 L9.5 4.5"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
            strokeLinecap="round"
          />
        </svg>
      </button>
      {open ? (
        <div className="lunac-pet-pick__panel" role="listbox" aria-label={label}>
          {options.map((option) => (
            <button
              key={option || "__none"}
              type="button"
              role="option"
              aria-selected={option === value}
              className="lunac-pet-pick__opt"
              data-on={option === value ? "true" : "false"}
              onClick={() => {
                onChange(option);
                setOpen(false);
              }}
            >
              {option || "不绑定"}
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

/** 热区矩形：`[x, y, w, h]`，全部归一化到 0..1。 */
type Rect = [number, number, number, number];

/** 点是否落在热区里（左闭右闭）。 */
function rectHas(rect: Rect, px: number, py: number): boolean {
  return px >= rect[0] && px <= rect[0] + rect[2] && py >= rect[1] && py <= rect[1] + rect[3];
}

/**
 * 拖动 / 缩放的唯一收口：平移或者拖 8 个手柄之一，结果统一做画布边界夹取
 * 与最小 `6% × 6%` 保护，不给调用方任何越界的机会。
 */
function applyZoneDrag(start: Rect, mode: "move" | HandleId, dx: number, dy: number): Rect {
  const [x, y, w, h] = start;
  if (mode === "move") {
    return [
      round3(clamp(x + dx, 0, Math.max(0, 1 - w))),
      round3(clamp(y + dy, 0, Math.max(0, 1 - h))),
      round3(w),
      round3(h),
    ];
  }
  let left = x;
  let top = y;
  let right = x + w;
  let bottom = y + h;
  if (mode.includes("w")) {
    left = clamp(x + dx, 0, right - MIN_RECT);
  }
  if (mode.includes("e")) {
    right = clamp(x + w + dx, left + MIN_RECT, 1);
  }
  if (mode.includes("n")) {
    top = clamp(y + dy, 0, bottom - MIN_RECT);
  }
  if (mode.includes("s")) {
    bottom = clamp(y + h + dy, top + MIN_RECT, 1);
  }
  return [round3(left), round3(top), round3(right - left), round3(bottom - top)];
}

export interface PetTouchZonePaneProps {
  /** 轻提示，接在控制台现有的 `flash` 上。 */
  onNotice?: (text: string, isError?: boolean) => void;
}

export function PetTouchZonePane({ onNotice }: PetTouchZonePaneProps) {
  const [profile, setProfile] = useState<PetTouchProfile>({ version: 1, zones: [] });
  const [zoneId, setZoneId] = useState("");
  const [motionNames, setMotionNames] = useState<string[]>([]);
  const [petPreview, setPetPreview] = useState("");
  const [previewBusy, setPreviewBusy] = useState(false);
  const [saving, setSaving] = useState(false);
  const [renamingId, setRenamingId] = useState("");
  const [readout, setReadout] = useState("");
  const boardRef = useRef<HTMLDivElement | null>(null);
  const profileRef = useRef<PetTouchProfile>(profile);
  const zoneIdRef = useRef(zoneId);
  const noticeRef = useRef(onNotice);
  const autoSaveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const dragRef = useRef<{
    zoneId: string;
    mode: "move" | HandleId;
    px: number;
    py: number;
    w: number;
    h: number;
    rect: Rect;
  } | null>(null);

  noticeRef.current = onNotice;
  zoneIdRef.current = zoneId;

  /** 落盘 + 通知显示窗热刷新；`silent` = 自动保存不弹提示。 */
  const persist = async (next: PetTouchProfile, silent: boolean) => {
    try {
      const saved = await savePetTouchProfile(next);
      if (profileRef.current === next) {
        profileRef.current = saved;
        setProfile(saved);
      }
      const bridge = touchBridge();
      // 宿主 IPC 只透传 type / id / text：规范塞进 `text`（JSON），显示窗收到即热刷新。
      const dispatched = await (
        bridge?.dispatchPetMessage?.({ type: "touch-profile-updated", text: JSON.stringify(saved) }) ??
        Promise.resolve(false)
      ).catch(() => false);
      if (!silent) {
        noticeRef.current?.(
          dispatched ? "触碰规范已保存并生效" : "已保存（桌宠显示窗未打开，下次启动生效）",
        );
      }
    } catch (err: unknown) {
      noticeRef.current?.(err instanceof Error ? err.message : "保存触碰规范失败", true);
    }
  };

  /** 改动后 400ms 防抖自动落盘。 */
  const scheduleSave = () => {
    if (autoSaveTimer.current !== null) {
      clearTimeout(autoSaveTimer.current);
    }
    autoSaveTimer.current = setTimeout(() => {
      autoSaveTimer.current = null;
      void persist(profileRef.current, true);
    }, 400);
  };

  /** 所有规范改动的唯一入口：同步 ref + state + 防抖落盘。 */
  const commit = (updater: (current: PetTouchProfile) => PetTouchProfile) => {
    const next = updater(profileRef.current);
    profileRef.current = next;
    setProfile(next);
    scheduleSave();
  };

  // 载入当前模型的触碰规范 + 已扫描出的动作清单（下拉用）。
  useEffect(() => {
    let cancelled = false;
    void loadPetTouchProfile()
      .then((next) => {
        if (cancelled) {
          return;
        }
        profileRef.current = next;
        setProfile(next);
        setZoneId((current) => current || next.zones[0]?.id || "");
      })
      .catch(() => undefined);
    void daemonGetJson<{ config?: { motionList?: { name?: string }[] } }>("/api/pet/config")
      .then((payload) => {
        if (cancelled) {
          return;
        }
        setMotionNames(
          (payload?.config?.motionList ?? [])
            .map((item) => String(item?.name ?? "").trim())
            .filter(Boolean),
        );
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, []);

  // 卸载前把还没等到防抖的改动补发一次。
  useEffect(
    () => () => {
      if (autoSaveTimer.current !== null) {
        clearTimeout(autoSaveTimer.current);
        autoSaveTimer.current = null;
        void savePetTouchProfile(profileRef.current).catch(() => undefined);
      }
    },
    [],
  );

  // 画布拖拽 / 8 向缩放：归一化后写回 rect，与右栏数值框同一份数据。
  useEffect(() => {
    const move = (event: PointerEvent) => {
      const drag = dragRef.current;
      if (!drag || drag.w <= 0 || drag.h <= 0) {
        return;
      }
      const dx = (event.clientX - drag.px) / drag.w;
      const dy = (event.clientY - drag.py) / drag.h;
      const rect = applyZoneDrag(drag.rect, drag.mode, dx, dy);
      setReadout(`${Math.round(rect[2] * drag.w)} × ${Math.round(rect[3] * drag.h)} px`);
      commit((current) => ({
        ...current,
        zones: current.zones.map((zone) => (zone.id === drag.zoneId ? { ...zone, rect } : zone)),
      }));
    };
    const up = () => {
      if (!dragRef.current) {
        return;
      }
      dragRef.current = null;
      setReadout("");
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
    };
  }, []);

  /** 光标所在的全部热区（数组顺序 = 层级，越靠后越在上面）。 */
  const zonesAt = (clientX: number, clientY: number): PetTouchZone[] => {
    const board = boardRef.current;
    if (!board) {
      return [];
    }
    const box = board.getBoundingClientRect();
    if (box.width <= 0 || box.height <= 0) {
      return [];
    }
    const px = (clientX - box.left) / box.width;
    const py = (clientY - box.top) / box.height;
    return profileRef.current.zones.filter((zone) => rectHas(zone.rect, px, py));
  };

  // 滚轮切层：重叠处滚一下就轮到被压住的那一个（非 passive，才能 preventDefault）。
  useEffect(() => {
    const board = boardRef.current;
    if (!board) {
      return;
    }
    const onWheel = (event: WheelEvent) => {
      const candidates = zonesAt(event.clientX, event.clientY);
      if (candidates.length < 2) {
        return;
      }
      event.preventDefault();
      const order = candidates.findIndex((zone) => zone.id === zoneIdRef.current);
      if (order < 0) {
        setZoneId(candidates[0].id);
        return;
      }
      const step = event.deltaY >= 0 ? 1 : candidates.length - 1;
      setZoneId(candidates[(order + step) % candidates.length].id);
    };
    board.addEventListener("wheel", onWheel, { passive: false });
    return () => board.removeEventListener("wheel", onWheel);
  }, []);

  const refreshPetPreview = async () => {
    const capture = touchBridge()?.capturePetPreview;
    if (typeof capture !== "function") {
      setPetPreview("");
      return;
    }
    setPreviewBusy(true);
    try {
      const shot = await capture();
      setPetPreview(typeof shot === "string" ? shot : "");
    } catch {
      setPetPreview("");
    } finally {
      setPreviewBusy(false);
    }
  };

  useEffect(() => {
    void refreshPetPreview();
  }, []);

  const addZone = (preset: {
    id: string;
    label: string;
    rect: [number, number, number, number];
  }) => {
    const used = new Set(profileRef.current.zones.map((zone) => zone.id));
    let id = preset.id;
    let count = 1;
    while (used.has(id)) {
      count += 1;
      id = `${preset.id}-${count}`;
    }
    const zone: PetTouchZone = {
      id,
      label: count === 1 ? preset.label : `${preset.label} ${count}`,
      hitArea: count === 1 ? preset.id : undefined,
      rect: [preset.rect[0], preset.rect[1], preset.rect[2], preset.rect[3]],
    };
    commit((current) => ({ ...current, zones: [...current.zones, zone] }));
    setZoneId(id);
  };

  /** 新建一个自定义热区（默认落在画面中央的空位）。 */
  const addCustomZone = () => {
    const used = new Set(profileRef.current.zones.map((zone) => zone.id));
    let index = used.size + 1;
    while (used.has(`zone-${index}`)) {
      index += 1;
    }
    const id = `zone-${index}`;
    const x = round3(clamp(0.3 + (index % 5) * 0.02, 0, 1 - MIN_RECT));
    const y = round3(clamp(0.3 + (index % 5) * 0.04, 0, 1 - MIN_RECT));
    commit((current) => ({
      ...current,
      zones: [...current.zones, { id, label: `自定义 ${index}`, rect: [x, y, 0.3, 0.18] }],
    }));
    setZoneId(id);
  };

  const patchZone = (id: string, next: Partial<PetTouchZone>) => {
    commit((current) => ({
      ...current,
      zones: current.zones.map((zone) => (zone.id === id ? { ...zone, ...next } : zone)),
    }));
  };

  /** 右栏 X / Y / 宽 / 高 数值框：与画布同一套夹取口径（含最小 6% 保护）。 */
  const patchRect = (id: string, index: number, value: number) => {
    if (!Number.isFinite(value)) {
      return;
    }
    commit((current) => ({
      ...current,
      zones: current.zones.map((zone) => {
        if (zone.id !== id) {
          return zone;
        }
        const [x, y, w, h] = zone.rect;
        let rect: Rect;
        if (index === 0) {
          rect = [round3(clamp(value, 0, 1 - w)), y, w, h];
        } else if (index === 1) {
          rect = [x, round3(clamp(value, 0, 1 - h)), w, h];
        } else if (index === 2) {
          rect = [round3(clamp(x, 0, 1 - MIN_RECT)), y, round3(clamp(value, MIN_RECT, 1 - x)), h];
        } else {
          rect = [x, round3(clamp(y, 0, 1 - MIN_RECT)), w, round3(clamp(value, MIN_RECT, 1 - y))];
        }
        return { ...zone, rect };
      }),
    }));
  };

  /** 调优先级：数组顺序即层级，最后一个在最上面。 */
  const moveZone = (id: string, delta: number) => {
    commit((current) => {
      const index = current.zones.findIndex((zone) => zone.id === id);
      const target = index + delta;
      if (index < 0 || target < 0 || target >= current.zones.length) {
        return current;
      }
      const zones = [...current.zones];
      const [picked] = zones.splice(index, 1);
      zones.splice(target, 0, picked);
      return { ...current, zones };
    });
  };

  const removeZone = (id: string) => {
    commit((current) => ({ ...current, zones: current.zones.filter((zone) => zone.id !== id) }));
    setZoneId((current) => (current === id ? "" : current));
  };

  const patchStep = (id: string, gesture: PetTouchGesture, next: Partial<PetTouchStep>) => {
    commit((current) => ({
      ...current,
      zones: current.zones.map((zone) => {
        if (zone.id !== id) {
          return zone;
        }
        const merged: PetTouchStep = { ...(zone[gesture] ?? {}), ...next };
        const cleaned: PetTouchStep = {};
        if (merged.motion && merged.motion.trim()) {
          cleaned.motion = merged.motion.trim();
        }
        if (merged.say && merged.say.trim()) {
          cleaned.say = merged.say.trim();
        }
        if (merged.expression && merged.expression.trim()) {
          cleaned.expression = merged.expression.trim();
        }
        if (merged.followCursor) {
          cleaned.followCursor = true;
        }
        if (merged.params && Object.keys(merged.params).length) {
          cleaned.params = merged.params;
        }
        const zoneNext: PetTouchZone = { ...zone };
        if (Object.keys(cleaned).length) {
          zoneNext[gesture] = cleaned;
        } else {
          delete zoneNext[gesture];
        }
        return zoneNext;
      }),
    }));
  };

  /** 选中框上的按下：重叠处连续点击 = 逐层往下轮，框内拖动 = 平移。 */
  const startZoneDrag = (
    event: ReactPointerEvent<HTMLElement>,
    zone: PetTouchZone,
    mode: "move" | HandleId,
  ) => {
    event.preventDefault();
    event.stopPropagation();
    const board = boardRef.current;
    if (!board) {
      return;
    }
    const box = board.getBoundingClientRect();
    if (box.width <= 0 || box.height <= 0) {
      return;
    }
    let target = zone;
    if (mode === "move" && zone.id === zoneIdRef.current) {
      const candidates = zonesAt(event.clientX, event.clientY);
      if (candidates.length > 1) {
        const order = candidates.findIndex((item) => item.id === zone.id);
        target = candidates[(order + 1) % candidates.length];
      }
    }
    setZoneId(target.id);
    dragRef.current = {
      zoneId: target.id,
      mode,
      px: event.clientX,
      py: event.clientY,
      w: box.width,
      h: box.height,
      rect: target.rect,
    };
  };

  const saveProfile = async () => {
    if (autoSaveTimer.current !== null) {
      clearTimeout(autoSaveTimer.current);
      autoSaveTimer.current = null;
    }
    setSaving(true);
    try {
      await persist(profileRef.current, false);
    } finally {
      setSaving(false);
    }
  };

  const activeZone = profile.zones.find((zone) => zone.id === zoneId) ?? null;
  const activeIndex = profile.zones.findIndex((zone) => zone.id === zoneId);
  const motionOptions = useMemo(() => ["", ...motionNames], [motionNames]);

  return (
    <div className="lunac-pet-touch-pane" data-testid="touch-zone-pane">
      <div className="lunac-pet-touch-pane__col lunac-pet-touch-pane__col--canvas">
        <div className="lunac-pet-card">
          <div className="lunac-pet-card__head">
            <h3 className="lunac-pet-card__title">快捷部位</h3>
            <span className="lunac-pet-note lunac-pet-note--inline">
              点一下即在画布上新增一个热区，可再自由拖动
            </span>
          </div>
          <div className="lunac-pet-touch__presets" role="group" aria-label="预置部位">
            {TOUCH_AREA_PRESETS.map((preset) => (
              <button
                key={preset.id}
                type="button"
                className="lunac-pet-btn lunac-pet-btn--mini"
                onClick={() => addZone(preset)}
              >
                {preset.label}
              </button>
            ))}
            <button
              type="button"
              className="lunac-pet-btn lunac-pet-btn--mini lunac-pet-btn--ghost"
              onClick={addCustomZone}
            >
              + 自定义
            </button>
          </div>
          <div className="lunac-pet-touch-capsules" role="list" aria-label="已创建热区">
            {profile.zones.length === 0 ? (
              <span className="lunac-pet-note lunac-pet-note--inline">还没有热区</span>
            ) : null}
            {profile.zones.map((zone, index) => (
              <div
                key={zone.id}
                className="lunac-pet-touch-capsule"
                data-on={zone.id === zoneId ? "true" : "false"}
                role="listitem"
              >
                <button
                  type="button"
                  className="lunac-pet-touch-capsule__pick"
                  aria-label={`选中热区 ${zone.label}`}
                  aria-pressed={zone.id === zoneId}
                  onClick={() => setZoneId(zone.id)}
                >
                  <span className="lunac-pet-touch-capsule__index" aria-hidden="true">
                    {index + 1}
                  </span>
                  <span className="lunac-pet-touch-capsule__label">{zone.label}</span>
                </button>
                <span className="lunac-pet-touch-capsule__tools">
                  <button
                    type="button"
                    className="lunac-pet-touch-capsule__tool"
                    aria-label={`重命名热区 ${zone.label}`}
                    title="重命名"
                    onClick={() => setRenamingId(zone.id)}
                  >
                    <svg viewBox="0 0 12 12" width="11" height="11" aria-hidden="true">
                      <path
                        d="M2.6 9.4l.5-2l5.3-5.3l1.5 1.5l-5.3 5.3z"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="1.1"
                        strokeLinejoin="round"
                      />
                    </svg>
                  </button>
                  <button
                    type="button"
                    className="lunac-pet-touch-capsule__tool"
                    aria-label={`上移热区 ${zone.label}`}
                    title="上移优先级"
                    onClick={() => moveZone(zone.id, -1)}
                  >
                    <svg viewBox="0 0 12 12" width="11" height="11" aria-hidden="true">
                      <path
                        d="M6 9V3M3 5.6L6 2.6l3 3"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="1.1"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      />
                    </svg>
                  </button>
                  <button
                    type="button"
                    className="lunac-pet-touch-capsule__tool"
                    aria-label={`下移热区 ${zone.label}`}
                    title="下移优先级"
                    onClick={() => moveZone(zone.id, 1)}
                  >
                    <svg viewBox="0 0 12 12" width="11" height="11" aria-hidden="true">
                      <path
                        d="M6 3v6M3 6.4l3 3l3-3"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="1.1"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      />
                    </svg>
                  </button>
                  <button
                    type="button"
                    className="lunac-pet-touch-capsule__tool lunac-pet-touch-capsule__tool--danger"
                    aria-label={`删除热区 ${zone.label}`}
                    title="删除"
                    onClick={() => removeZone(zone.id)}
                  >
                    <svg viewBox="0 0 12 12" width="11" height="11" aria-hidden="true">
                      <path
                        d="M3 3l6 6M9 3l-6 6"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="1.2"
                        strokeLinecap="round"
                      />
                    </svg>
                  </button>
                </span>
              </div>
            ))}
          </div>
          {renamingId ? (
            <div className="lunac-pet-touch__row">
              <span className="lunac-pet-field__label">重命名</span>
              <input
                className="lunac-pet-input"
                aria-label="重命名热区"
                spellCheck={false}
                placeholder="热区名称"
                value={profile.zones.find((zone) => zone.id === renamingId)?.label ?? ""}
                onChange={(event) => patchZone(renamingId, { label: event.target.value })}
              />
              <button
                type="button"
                className="lunac-pet-btn lunac-pet-btn--mini"
                onClick={() => setRenamingId("")}
              >
                完成
              </button>
            </div>
          ) : null}
        </div>

        <div className="lunac-pet-card">
          <div className="lunac-pet-card__head">
            <h3 className="lunac-pet-card__title">模型热区画布</h3>
            <button
              type="button"
              className="lunac-pet-btn lunac-pet-btn--mini"
              disabled={previewBusy}
              onClick={() => void refreshPetPreview()}
            >
              {previewBusy ? "截取中…" : "刷新画面"}
            </button>
          </div>
          <div className="lunac-pet-touch__board" ref={boardRef} aria-label="热区预览" data-testid="touch-board">
            {petPreview ? (
              <img
                className="lunac-pet-touch__shot"
                src={petPreview}
                alt="模型实时画面"
                draggable={false}
              />
            ) : null}
            {profile.zones.map((zone, index) => {
              const on = zone.id === zoneId;
              return (
                <div
                  key={zone.id}
                  className="lunac-pet-touch__zone"
                  data-on={on ? "true" : "false"}
                  aria-label={`热区 ${zone.label}`}
                  style={{
                    left: `${zone.rect[0] * 100}%`,
                    top: `${zone.rect[1] * 100}%`,
                    width: `${zone.rect[2] * 100}%`,
                    height: `${zone.rect[3] * 100}%`,
                    zIndex: on ? 40 : 10 + index,
                  }}
                  onPointerDown={(event) => startZoneDrag(event, zone, "move")}
                >
                  <span className="lunac-pet-touch__zone-index" aria-hidden="true">
                    {index + 1}
                  </span>
                  {on ? (
                    <span className="lunac-pet-touch__zone-label">{zone.label}</span>
                  ) : null}
                  {on
                    ? TOUCH_HANDLES.map((handle) => (
                        <span
                          key={handle}
                          className={`lunac-pet-touch__handle lunac-pet-touch__handle--${handle}`}
                          data-handle={handle}
                          onPointerDown={(event) => startZoneDrag(event, zone, handle)}
                        />
                      ))
                    : null}
                </div>
              );
            })}
            {readout ? (
              <span className="lunac-pet-touch__readout" role="status">
                {readout}
              </span>
            ) : null}
          </div>
          <p className="lunac-pet-note">
            {petPreview
              ? "拖动方框移动位置，拖 8 个手柄缩放；重叠处重复点击或滚轮切层。"
              : "打开桌宠显示窗后可截取实时画面，不截也能照坐标盲拖。"}
          </p>
        </div>
      </div>

      <div className="lunac-pet-touch-pane__col lunac-pet-touch-pane__col--side">
        <div className="lunac-pet-card">
          <div className="lunac-pet-card__head">
            <h3 className="lunac-pet-card__title">热区参数与动作绑定</h3>
            <span className="lunac-pet-note lunac-pet-note--inline">
              {activeZone
                ? `第 ${activeIndex + 1} 层 / 共 ${profile.zones.length} 个热区`
                : "先在上方选一个部位"}
            </span>
          </div>
          {activeZone ? (
            <div className="lunac-pet-touch__editor">
              <div className="lunac-pet-touch__row">
                <span className="lunac-pet-field__label">名称</span>
                <input
                  className="lunac-pet-input"
                  aria-label="热区名称"
                  spellCheck={false}
                  value={activeZone.label}
                  onChange={(event) => patchZone(activeZone.id, { label: event.target.value })}
                />
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--danger lunac-pet-btn--mini"
                  onClick={() => removeZone(activeZone.id)}
                >
                  删除
                </button>
              </div>
              <div className="lunac-pet-touch__grid" role="group" aria-label="热区位置与尺寸">
                {TOUCH_RECT_LABELS.map((text, index) => (
                  <label key={text} className="lunac-pet-touch__num">
                    <span className="lunac-pet-field__label">{text}</span>
                    <input
                      className="lunac-pet-input"
                      type="number"
                      step={0.01}
                      min={index >= 2 ? MIN_RECT : 0}
                      max={1}
                      aria-label={`热区${text}`}
                      value={activeZone.rect[index]}
                      onChange={(event) => patchRect(activeZone.id, index, Number(event.target.value))}
                    />
                  </label>
                ))}
              </div>
              {TOUCH_GESTURES.map((gesture) => (
                <div key={gesture.id} className="lunac-pet-touch__row">
                  <span className="lunac-pet-field__label">{gesture.label}</span>
                  <TouchPick
                    value={activeZone[gesture.id]?.motion ?? ""}
                    options={motionOptions}
                    label={`${gesture.label}动作`}
                    onChange={(motion) => patchStep(activeZone.id, gesture.id, { motion })}
                  />
                  <input
                    className="lunac-pet-input"
                    spellCheck={false}
                    placeholder="台词（可选）"
                    aria-label={`${gesture.label}台词`}
                    value={activeZone[gesture.id]?.say ?? ""}
                    onChange={(event) =>
                      patchStep(activeZone.id, gesture.id, { say: event.target.value })
                    }
                  />
                </div>
              ))}
              <div className="lunac-pet-touch__actions">
                <span className="lunac-pet-note lunac-pet-note--inline">改动会自动保存</span>
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  disabled={saving}
                  onClick={() => void saveProfile()}
                >
                  {saving ? "保存中…" : "保存规范"}
                </button>
              </div>
            </div>
          ) : (
            <p className="lunac-pet-note">点上方快捷部位，或直接点画布里的热区开始编辑。</p>
          )}
        </div>
      </div>
    </div>
  );

}

