/**
 * 桌宠控制台「外观」页签（Pet V5 切片 4 → 切片 P2 布局重构）。
 *
 * 布局＝顶部通栏 1 行 + 下方等高 1:1 双栏（对齐 1120×760 控制台，`align-items: stretch`）：
 *  - 顶部通栏：`开启自定义 UI 皮肤` · `回答框 | 输入框` 双槽位 · 框图路径 + 浏览 ·
 *    不透明度 · 文字明暗（自动 / 浅色字 / 深色字）；
 *  - 左栏：截屏式选区裁剪（选区外暗色蒙版 + 双色高对比描边 + 8 向缩放手柄 +
 *    框内平移 + 拖动时悬浮实时像素读数），底部只留「自动保护边角（九宫格防拉伸）」
 *    开关与「边框厚度」滑块；
 *  - 右栏：与左栏等高齐平的实时预览，把「回答框 + 内嵌输入框」两层真实效果叠起来，
 *    `box` / `input` 各自独立选区或独立图片；只配回答框时输入框自动呈现通透融合态，
 *    文字颜色随 `textTone` 实时联动。
 *
 * 触碰热区编辑已拆到独立「触碰」分页（`PetTouchZonePane.tsx`），这里专注 UI 皮肤；
 * 旧的触碰工具函数继续原样 re-export，别处引用不用改。
 *
 * 颜色一律用 `styles/pet.css` 的 `--lunac-pet-*` 变量，不写死 hex；无原生 `<select>`、无 Emoji。
 */

import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
} from "react";

import { daemonGetJson, daemonPostJson, loadDaemonPickerEntries } from "../../api/daemonBridge";
import { FilePickerModal } from "../chat/FilePickerModal";

export {
  loadPetTouchProfile,
  normalizePetTouchProfile,
  savePetTouchProfile,
} from "./PetTouchZonePane";
export type {
  PetTouchGesture,
  PetTouchProfile,
  PetTouchStep,
  PetTouchZone,
} from "./PetTouchZonePane";

/** 贴合模式：九宫格切片拉伸 / 整图铺满。 */
export type PetUiSkinFitMode = "nine-slice" | "stretch";

/** 对话框 / 输入框文字明暗：跟随皮肤自动 / 浅色字 / 深色字。 */
export type PetUiSkinTextTone = "auto" | "light" | "dark";

/** 单个槽位（回答框 / 输入框）：可各自独立选图 + 独立选区（归一化 0..1）。 */
export interface PetUiSkinSlot {
  /** 该槽位自己的图片；空 = 沿用回答框那张（`frameImage`）。 */
  image: string;
  rect: [number, number, number, number];
}

/** `config/pet/ui-skin.json` 的渲染层副本（P2 追加 `box` / `input` / `textTone`）。 */
export interface PetUiSkin {
  enabled: boolean;
  frameImage: string;
  fitMode: PetUiSkinFitMode;
  sliceTop: number;
  sliceRight: number;
  sliceBottom: number;
  sliceLeft: number;
  opacity: number;
  paddingX: number;
  paddingY: number;
  tapReactionEnabled: boolean;
  tapStrength: number;
  textTone: PetUiSkinTextTone;
  box: PetUiSkinSlot;
  input: PetUiSkinSlot;
}

/** 与 daemon `default_ui_skin()` 同口径（不含本页签不编辑的 textColor / nameColor）。 */
export const DEFAULT_PET_UI_SKIN: PetUiSkin = {
  enabled: false,
  frameImage: "",
  fitMode: "nine-slice",
  sliceTop: 36,
  sliceRight: 36,
  sliceBottom: 36,
  sliceLeft: 36,
  opacity: 0.92,
  paddingX: 18,
  paddingY: 14,
  tapReactionEnabled: true,
  tapStrength: 1,
  textTone: "auto",
  box: { image: "", rect: [0, 0, 1, 1] },
  input: { image: "", rect: [0.08, 0.74, 0.84, 0.18] },
};

/** 切片上限：与 daemon / 显示窗的归一化口径一致。 */
const SLICE_MAX = 240;

/** 选区最小边长（占原图 4%）：手柄怎么拖都不会缩成一条缝。 */
const MIN_SELECT = 0.04;

/** 8 向缩放手柄：四角 + 四边中点。 */
type CropHandle = "nw" | "n" | "ne" | "e" | "se" | "s" | "sw" | "w";

const CROP_HANDLES: CropHandle[] = ["nw", "n", "ne", "e", "se", "s", "sw", "w"];

/** 双槽位标识：回答框 / 输入框。 */
type SkinSlotKey = "box" | "input";

const SKIN_SLOTS: { id: SkinSlotKey; label: string }[] = [
  { id: "box", label: "回答框" },
  { id: "input", label: "输入框" },
];

const TEXT_TONES: { id: PetUiSkinTextTone; label: string }[] = [
  { id: "auto", label: "自动" },
  { id: "light", label: "浅色字" },
  { id: "dark", label: "深色字" },
];

const FIT_MODES: { id: PetUiSkinFitMode; label: string }[] = [
  { id: "nine-slice", label: "九宫格拉伸" },
  { id: "stretch", label: "整图贴合" },
];

/** 显示窗里 `#galBox` 的名字牌 / 输入框数量：预览只读这些字段，其余字段原样保留。 */
interface UiSkinBridge {
  getDaemon?: () => Promise<{ port?: number; token?: string; url?: string } | null>;
  dispatchPetMessage?: (message: {
    type: string;
    id?: string;
    text?: string;
    skin?: unknown;
  }) => Promise<boolean>;
  capturePetPreview?: () => Promise<string | null>;
}

function uiSkinBridge(): UiSkinBridge | undefined {
  if (typeof window === "undefined") {
    return undefined;
  }
  return (window as unknown as { lunac?: UiSkinBridge }).lunac;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function round3(value: number): number {
  return Math.round(value * 1000) / 1000;
}

function fillPercent(value: number, min: number, max: number): string {
  if (max <= min) {
    return "0%";
  }
  return `${clamp(((value - min) / (max - min)) * 100, 0, 100)}%`;
}

function numField(raw: unknown, fallback: number, min: number, max: number): number {
  const value = Number(raw);
  if (!Number.isFinite(value)) {
    return fallback;
  }
  return clamp(value, min, max);
}

/** 把一份（可能缺字段 / 脏数据）槽位收成完整结构。 */
function normalizeSlot(raw: unknown, fallback: PetUiSkinSlot): PetUiSkinSlot {
  const source = (raw ?? {}) as Record<string, unknown>;
  const rect = Array.isArray(source.rect) ? source.rect : [];
  return {
    image: typeof source.image === "string" ? source.image : fallback.image,
    rect: [
      numField(rect[0], fallback.rect[0], 0, 1),
      numField(rect[1], fallback.rect[1], 0, 1),
      numField(rect[2], fallback.rect[2], MIN_SELECT, 1),
      numField(rect[3], fallback.rect[3], MIN_SELECT, 1),
    ],
  };
}

/** 把 daemon 回的 `skin`（可能缺字段 / 脏数据）收成一份完整配置。 */
export function normalizePetUiSkin(raw: unknown): PetUiSkin {
  const source = (raw ?? {}) as Record<string, unknown>;
  const bool = (key: keyof PetUiSkin): boolean =>
    typeof source[key] === "boolean"
      ? (source[key] as boolean)
      : (DEFAULT_PET_UI_SKIN[key] as boolean);
  return {
    enabled: bool("enabled"),
    frameImage: typeof source.frameImage === "string" ? source.frameImage : "",
    fitMode: source.fitMode === "stretch" ? "stretch" : "nine-slice",
    sliceTop: Math.round(numField(source.sliceTop, DEFAULT_PET_UI_SKIN.sliceTop, 0, SLICE_MAX)),
    sliceRight: Math.round(numField(source.sliceRight, DEFAULT_PET_UI_SKIN.sliceRight, 0, SLICE_MAX)),
    sliceBottom: Math.round(
      numField(source.sliceBottom, DEFAULT_PET_UI_SKIN.sliceBottom, 0, SLICE_MAX),
    ),
    sliceLeft: Math.round(numField(source.sliceLeft, DEFAULT_PET_UI_SKIN.sliceLeft, 0, SLICE_MAX)),
    opacity: numField(source.opacity, DEFAULT_PET_UI_SKIN.opacity, 0, 1),
    paddingX: Math.round(numField(source.paddingX, DEFAULT_PET_UI_SKIN.paddingX, 0, 80)),
    paddingY: Math.round(numField(source.paddingY, DEFAULT_PET_UI_SKIN.paddingY, 0, 80)),
    tapReactionEnabled: bool("tapReactionEnabled"),
    tapStrength: numField(source.tapStrength, DEFAULT_PET_UI_SKIN.tapStrength, 0, 2),
    textTone:
      source.textTone === "light" || source.textTone === "dark" ? source.textTone : "auto",
    box: normalizeSlot(source.box, DEFAULT_PET_UI_SKIN.box),
    input: normalizeSlot(source.input, DEFAULT_PET_UI_SKIN.input),
  };
}

/** `GET /api/pet/ui-skin` → 回答 `{ ok, skin }`。 */
export async function loadPetUiSkin(): Promise<PetUiSkin> {
  const payload = await daemonGetJson<{ ok?: boolean; skin?: unknown }>("/api/pet/ui-skin");
  return normalizePetUiSkin(payload?.skin);
}

/** `POST /api/pet/ui-skin` → daemon 合并落盘后回最新的一份。 */
export async function savePetUiSkin(skin: PetUiSkin): Promise<PetUiSkin> {
  const payload = await daemonPostJson<{ ok?: boolean; skin?: unknown; error?: string }>(
    "/api/pet/ui-skin",
    skin,
  );
  if (payload?.ok === false) {
    throw new Error(payload.error || "保存皮肤配置失败");
  }
  return normalizePetUiSkin(payload?.skin ?? skin);
}

/**
 * 解析皮肤图的原图地址与回环令牌：`/api/pet/ui-skin/asset?path=...`。
 *
 * 图片必须用 `fetch(..., { headers: { Authorization: "Bearer ..." } })` 拉成
 * blob 再显示，直链裸取会吃 401 破图。
 */
async function resolvePetUiSkinAsset(path: string): Promise<{ url: string; token: string }> {
  const raw = path.trim();
  if (!raw) {
    return { url: "", token: "" };
  }
  const query = `path=${encodeURIComponent(raw)}`;
  const getDaemon = uiSkinBridge()?.getDaemon;
  if (typeof getDaemon === "function") {
    try {
      const handshake = await getDaemon();
      if (handshake && typeof handshake === "object") {
        const base =
          typeof handshake.url === "string" && handshake.url
            ? handshake.url.replace(/\/$/, "")
            : `http://127.0.0.1:${handshake.port}`;
        const token = typeof handshake.token === "string" ? handshake.token : "";
        return { url: `${base}/api/pet/ui-skin/asset?${query}`, token };
      }
    } catch {
      // 退回相对地址：开发态浏览器标签没有 preload 桥。
    }
  }
  return { url: `/api/pet/ui-skin/asset?${query}`, token: "" };
}

export async function petUiSkinAssetUrl(path: string): Promise<string> {
  const resolved = await resolvePetUiSkinAsset(path);
  return resolved.url;
}

/**
 * 皮肤框的九宫格样式（显示窗 `host.html` 与旧调用方同一套写法）。
 *
 * `fitMode === "stretch"` 或四个切片都是 0 时 border-image 没东西可切，
 * 退回整图拉伸的 `background-image`。
 */
export function petUiSkinFrameStyle(skin: PetUiSkin, assetUrl: string): CSSProperties {
  if (!assetUrl) {
    return {};
  }
  const top = Math.round(skin.sliceTop);
  const right = Math.round(skin.sliceRight);
  const bottom = Math.round(skin.sliceBottom);
  const left = Math.round(skin.sliceLeft);
  const opacity = clamp(skin.opacity, 0, 1);
  if (skin.fitMode === "stretch" || top + right + bottom + left <= 0) {
    return {
      backgroundImage: `url("${assetUrl}")`,
      backgroundSize: "100% 100%",
      backgroundRepeat: "no-repeat",
      opacity,
    };
  }
  return {
    borderStyle: "solid",
    borderColor: "transparent",
    borderWidth: `${top}px ${right}px ${bottom}px ${left}px`,
    borderImageSource: `url("${assetUrl}")`,
    borderImageSlice: `${top} ${right} ${bottom} ${left} fill`,
    borderImageWidth: `${top}px ${right}px ${bottom}px ${left}px`,
    borderImageRepeat: "stretch",
    opacity,
  };
}

/**
 * 槽位框样式：把原图按选区 `rect` 截屏式裁到元素里（所见即所得）。
 *
 * `background-size = 100/宽% 100/高%` 把图放大到「选区宽 = 元素宽」，
 * `background-position` 再把选区的左上角对齐到元素左上角。
 */
function slotCropStyle(
  assetUrl: string,
  rect: [number, number, number, number],
  opacity: number,
): CSSProperties {
  if (!assetUrl) {
    return {};
  }
  const width = clamp(rect[2], MIN_SELECT, 1);
  const height = clamp(rect[3], MIN_SELECT, 1);
  const posX = width >= 1 ? 0 : (clamp(rect[0], 0, 1 - width) / (1 - width)) * 100;
  const posY = height >= 1 ? 0 : (clamp(rect[1], 0, 1 - height) / (1 - height)) * 100;
  return {
    backgroundImage: `url("${assetUrl}")`,
    backgroundSize: `${100 / width}% ${100 / height}%`,
    backgroundPosition: `${posX}% ${posY}%`,
    backgroundRepeat: "no-repeat",
    opacity: clamp(opacity, 0, 1),
  };
}

/**
 * 选区拖动 / 8 向缩放的唯一收口：结果统一做边界夹取 + 最小 `MIN_SELECT` 保护。
 */
function applyRectDrag(
  start: [number, number, number, number],
  mode: "move" | CropHandle,
  dx: number,
  dy: number,
): [number, number, number, number] {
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
    left = clamp(x + dx, 0, right - MIN_SELECT);
  }
  if (mode.includes("e")) {
    right = clamp(x + w + dx, left + MIN_SELECT, 1);
  }
  if (mode.includes("n")) {
    top = clamp(y + dy, 0, bottom - MIN_SELECT);
  }
  if (mode.includes("s")) {
    bottom = clamp(y + h + dy, top + MIN_SELECT, 1);
  }
  return [round3(left), round3(top), round3(right - left), round3(bottom - top)];
}

/** 把一张皮肤图拉成同源 blob: —— 既不会 401 破图，也能读像素。 */
async function fetchSkinAssetBlobUrl(path: string): Promise<string> {
  const resolved = await resolvePetUiSkinAsset(path);
  if (!resolved.url) {
    return "";
  }
  const headers: Record<string, string> = {};
  if (resolved.token) {
    headers.Authorization = `Bearer ${resolved.token}`;
  }
  const res = await fetch(resolved.url, { headers, cache: "no-store" });
  if (!res.ok) {
    throw new Error("图片读取失败");
  }
  const blob = await res.blob();
  if (!blob.size) {
    return "";
  }
  return URL.createObjectURL(blob);
}

function SkinSlider({
  label,
  value,
  min,
  max,
  step,
  digits,
  onChange,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  digits: number;
  onChange: (next: number) => void;
}) {
  return (
    <div className="lunac-pet-field">
      <span className="lunac-pet-field__label">{label}</span>
      <input
        className="lunac-pet-range"
        type="range"
        aria-label={label}
        min={min}
        max={max}
        step={step}
        value={value}
        style={{ ["--lunac-pet-fill" as string]: fillPercent(value, min, max) }}
        onChange={(event) => onChange(Number(event.target.value))}
      />
      <input
        className="lunac-pet-input lunac-pet-input--num"
        type="number"
        aria-label={`${label}数值`}
        min={min}
        max={max}
        step={step}
        value={value.toFixed(digits)}
        onChange={(event) => {
          const next = Number(event.target.value);
          if (Number.isFinite(next)) {
            onChange(clamp(next, min, max));
          }
        }}
      />
    </div>
  );
}

function SkinSwitch({
  on,
  label,
  onChange,
}: {
  on: boolean;
  label: string;
  onChange: (next: boolean) => void;
}) {
  return (
    <button
      type="button"
      className="lunac-pet-switch"
      role="switch"
      aria-checked={on}
      aria-label={label}
      data-on={on ? "true" : "false"}
      onClick={() => onChange(!on)}
    >
      <span className="lunac-pet-switch__track" aria-hidden="true">
        <span className="lunac-pet-switch__knob" />
      </span>
      <span className="lunac-pet-switch__text">{label}</span>
    </button>
  );
}

interface SkinCropCanvasProps {
  /** 同源 blob: 地址：既能显示也能让选区对齐像素。 */
  blobUrl: string;
  /** 当前槽位的归一化选区。 */
  rect: [number, number, number, number];
  onRect: (next: [number, number, number, number]) => void;
  hint: string;
}

/** 截屏式选区裁剪画布：选区外暗色蒙版 + 双色高对比描边 + 8 向手柄 + 框内平移。 */
function SkinCropCanvas({ blobUrl, rect, onRect, hint }: SkinCropCanvasProps) {
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [stageBox, setStageBox] = useState({ w: 0, h: 0 });
  const [notice, setNotice] = useState("");
  const [readout, setReadout] = useState("");
  const stageRef = useRef<HTMLDivElement | null>(null);
  const frameRef = useRef<HTMLDivElement | null>(null);
  const rectRef = useRef(rect);
  const onRectRef = useRef(onRect);
  const sizeRef = useRef(size);
  const dragRef = useRef<{
    mode: "move" | CropHandle;
    px: number;
    py: number;
    w: number;
    h: number;
  } | null>(null);
  rectRef.current = rect;
  onRectRef.current = onRect;
  sizeRef.current = size;

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) {
      return;
    }
    const update = () => setStageBox({ w: stage.clientWidth, h: stage.clientHeight });
    update();
    if (typeof ResizeObserver === "function") {
      const observer = new ResizeObserver(update);
      observer.observe(stage);
      return () => observer.disconnect();
    }
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, []);

  useEffect(() => {
    let cancelled = false;
    setSize({ w: 0, h: 0 });
    setNotice("");
    if (!blobUrl) {
      return;
    }
    const img = new Image();
    img.onload = () => {
      if (!cancelled) {
        setSize({ w: img.naturalWidth || 0, h: img.naturalHeight || 0 });
      }
    };
    img.onerror = () => {
      if (!cancelled) {
        setNotice("图片读取失败");
      }
    };
    img.src = blobUrl;
    return () => {
      cancelled = true;
    };
  }, [blobUrl]);

  // 选区拖动 / 缩放：统一走 window 指针事件，拖到画布外也不会掉。
  useEffect(() => {
    const move = (event: PointerEvent) => {
      const active = dragRef.current;
      if (!active || active.w <= 0 || active.h <= 0) {
        return;
      }
      const dx = (event.clientX - active.px) / active.w;
      const dy = (event.clientY - active.py) / active.h;
      const next = applyRectDrag(rectRef.current, active.mode, dx, dy);
      const natural = sizeRef.current;
      setReadout(`${Math.round(next[2] * natural.w)} × ${Math.round(next[3] * natural.h)} px`);
      onRectRef.current(next);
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

  const ready = size.w > 0 && size.h > 0;
  const fit =
    ready && stageBox.w > 0 && stageBox.h > 0
      ? (() => {
          const scale = Math.min(stageBox.w / size.w, stageBox.h / size.h);
          return {
            w: Math.max(1, Math.round(size.w * scale)),
            h: Math.max(1, Math.round(size.h * scale)),
          };
        })()
      : null;

  const startDrag =
    (mode: "move" | CropHandle) => (event: ReactPointerEvent<HTMLElement>) => {
      event.preventDefault();
      event.stopPropagation();
      const frame = frameRef.current;
      if (!frame) {
        return;
      }
      const box = frame.getBoundingClientRect();
      if (box.width <= 0 || box.height <= 0) {
        return;
      }
      dragRef.current = {
        mode,
        px: event.clientX,
        py: event.clientY,
        w: box.width,
        h: box.height,
      };
      setReadout(`${Math.round(rect[2] * size.w)} × ${Math.round(rect[3] * size.h)} px`);
    };

  return (
    <div className="lunac-pet-crop">
      <div className="lunac-pet-crop__stage" ref={stageRef}>
        {blobUrl && fit ? (
          <div
            className="lunac-pet-crop__frame"
            ref={frameRef}
            style={{ width: `${fit.w}px`, height: `${fit.h}px` }}
          >
            <img
              className="lunac-pet-crop__image"
              src={blobUrl}
              alt="皮肤框图原图"
              draggable={false}
            />
            {ready ? (
              <span
                className="lunac-pet-crop__select"
                aria-label="皮肤选区"
                style={{
                  left: `${rect[0] * 100}%`,
                  top: `${rect[1] * 100}%`,
                  width: `${rect[2] * 100}%`,
                  height: `${rect[3] * 100}%`,
                }}
                onPointerDown={startDrag("move")}
              >
                {readout ? (
                  <span className="lunac-pet-crop__readout" role="status">
                    {readout}
                  </span>
                ) : null}
                {CROP_HANDLES.map((handle) => (
                  <span
                    key={handle}
                    className={`lunac-pet-crop__handle lunac-pet-crop__handle--${handle}`}
                    data-handle={handle}
                    aria-hidden="true"
                    onPointerDown={startDrag(handle)}
                  />
                ))}
              </span>
            ) : null}
          </div>
        ) : (
          <span className="lunac-pet-note lunac-pet-note--inline">
            {notice || "读取原图尺寸…"}
          </span>
        )}
      </div>
      <p className="lunac-pet-note">{hint}</p>
    </div>
  );
}

export interface PetUiSkinPaneProps {
  /** 轻提示（保存失败等），接在控制台现有的 `flash` 上。 */
  onNotice?: (text: string, isError?: boolean) => void;
}

export function PetUiSkinPane({ onNotice }: PetUiSkinPaneProps) {
  const [skin, setSkin] = useState<PetUiSkin>(DEFAULT_PET_UI_SKIN);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [assetError, setAssetError] = useState("");
  const [slot, setSlot] = useState<SkinSlotKey>("box");
  const [pickerOpen, setPickerOpen] = useState(false);
  /** 原图路径 → 同源 blob: 地址（回答框 / 输入框各自一张，同路径只拉一次）。 */
  const [assets, setAssets] = useState<Record<string, string>>({});
  /** 最新一份皮肤状态：防抖落盘与卸载补发都读它，不依赖闭包。 */
  const skinRef = useRef<PetUiSkin>(skin);
  const noticeRef = useRef(onNotice);
  const autoSaveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  skinRef.current = skin;
  noticeRef.current = onNotice;

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    void loadPetUiSkin()
      .then((next) => {
        if (cancelled) {
          return;
        }
        setSkin(next);
        setError("");
      })
      .catch((err: unknown) => {
        if (cancelled) {
          return;
        }
        setError(err instanceof Error ? err.message : "读取皮肤配置失败");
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

  // 回答框：优先用槽位自己的图，空则沿用 `frameImage`；输入框同理。
  const boxPath = skin.box.image.trim() || skin.frameImage.trim();
  const inputOwnPath = skin.input.image.trim();
  const inputPath = inputOwnPath || skin.frameImage.trim();
  const activePath = slot === "box" ? boxPath : inputPath;

  // 框图一变就用 Authorization 头拉成同源 blob:（直链裸取会吃 401 破图），
  // 顺便释放上一轮自己建的地址，别每换一次漏一张贴图。
  useEffect(() => {
    const paths = Array.from(new Set([boxPath, inputPath].filter(Boolean)));
    let cancelled = false;
    const created: string[] = [];
    setAssetError("");
    if (paths.length === 0) {
      setAssets({});
      return;
    }
    void (async () => {
      const next: Record<string, string> = {};
      for (const path of paths) {
        try {
          const url = await fetchSkinAssetBlobUrl(path);
          if (!url) {
            if (!cancelled) {
              setAssetError("图片读取失败");
            }
            continue;
          }
          created.push(url);
          next[path] = url;
        } catch {
          if (!cancelled) {
            setAssetError("图片读取失败");
          }
        }
      }
      if (!cancelled) {
        setAssets(next);
      }
    })();
    return () => {
      cancelled = true;
      created.forEach((url) => URL.revokeObjectURL(url));
    };
  }, [boxPath, inputPath]);

  /** 把整份皮肤推给桌宠显示窗（`ui-skin-updated`），返回是否送达。 */
  const pushUiSkinToPet = async (next: PetUiSkin): Promise<boolean> => {
    const bridge = uiSkinBridge();
    // 宿主 IPC 只透传 type / id / text：皮肤对象同时塞进 `text`（JSON）。
    const dispatched = await (
      bridge?.dispatchPetMessage?.({
        type: "ui-skin-updated",
        text: JSON.stringify(next),
        skin: next,
      }) ?? Promise.resolve(false)
    ).catch(() => false);
    return Boolean(dispatched);
  };

  const persistSkinSilently = async (next: PetUiSkin) => {
    try {
      const saved = await savePetUiSkin(next);
      await pushUiSkinToPet(saved);
      setError("");
    } catch (err: unknown) {
      const message = err instanceof Error ? err.message : "保存皮肤配置失败";
      setError(message);
      noticeRef.current?.(message, true);
    }
  };

  /** 任何改动都稳压 300ms 后自动落盘并通知显示窗刷新。 */
  const scheduleAutoSave = () => {
    if (autoSaveTimer.current !== null) {
      clearTimeout(autoSaveTimer.current);
      autoSaveTimer.current = null;
    }
    autoSaveTimer.current = setTimeout(() => {
      autoSaveTimer.current = null;
      void persistSkinSilently(skinRef.current);
    }, 300);
  };

  // 切页签 / 关窗卸掉组件前，把还没等到的稳压落盘立刻补发。
  useEffect(
    () => () => {
      if (autoSaveTimer.current !== null) {
        clearTimeout(autoSaveTimer.current);
        autoSaveTimer.current = null;
        void savePetUiSkin(skinRef.current).catch(() => undefined);
      }
    },
    [],
  );

  const patch = (next: Partial<PetUiSkin> | ((current: PetUiSkin) => PetUiSkin)) => {
    setSkin((current) => (typeof next === "function" ? next(current) : { ...current, ...next }));
    scheduleAutoSave();
  };

  /** 选图后自动打开总开关，免去选完图忘开开关导致不生效。 */
  const setSlotImage = (id: SkinSlotKey, path: string) => {
    patch((current) =>
      id === "box"
        ? {
            ...current,
            frameImage: path,
            box: { ...current.box, image: path },
            enabled: path.trim() ? true : current.enabled,
          }
        : { ...current, input: { ...current.input, image: path } },
    );
  };

  const setSlotRect = (id: SkinSlotKey, rect: [number, number, number, number]) => {
    patch((current) =>
      id === "box"
        ? { ...current, box: { ...current.box, rect } }
        : { ...current, input: { ...current.input, rect } },
    );
  };

  const slotImageText = (id: SkinSlotKey) =>
    id === "box" ? skin.box.image || skin.frameImage : skin.input.image;

  const activeRect = slot === "box" ? skin.box.rect : skin.input.rect;
  const activeBlobUrl = assets[activePath] ?? "";
  const boxUrl = assets[boxPath] ?? "";
  const inputUrl = assets[inputPath] ?? "";
  const skinOn = skin.enabled;
  const activeSlotLabel = SKIN_SLOTS.find((item) => item.id === slot)?.label ?? "";
  const fitLabel = FIT_MODES.find((item) => item.id === skin.fitMode)?.label ?? "";
  /** 文字明暗：`auto` 在预览底色上跟浅色字同口径，显式 `dark` 用深色字。 */
  const previewTone: "light" | "dark" = skin.textTone === "dark" ? "dark" : "light";

  // 回答框：整图选区时走九宫格（防拉伸），框了局部就走截屏式裁片。
  const boxPlateStyle = useMemo<CSSProperties>(() => {
    if (!skinOn || !boxUrl) {
      return {};
    }
    const rect = skin.box.rect;
    const full = rect[0] <= 0.001 && rect[1] <= 0.001 && rect[2] >= 0.999 && rect[3] >= 0.999;
    return full
      ? petUiSkinFrameStyle(skin, boxUrl)
      : slotCropStyle(boxUrl, rect, skin.opacity);
  }, [skinOn, boxUrl, skin]);

  // 输入框：自己有图就按自己的选区裁；没有独立图片时退成通透轻量融合态。
  const inputPlateStyle = useMemo<CSSProperties>(() => {
    if (!skinOn || !inputUrl) {
      return {};
    }
    const factor = inputOwnPath ? 1 : 0.55;
    return slotCropStyle(inputUrl, skin.input.rect, skin.opacity * factor);
  }, [skinOn, inputUrl, inputOwnPath, skin.opacity, skin.input.rect]);

  const sliceThickness = Math.round(
    (skin.sliceTop + skin.sliceRight + skin.sliceBottom + skin.sliceLeft) / 4,
  );

  return (
    <div
      className="lunac-pet-skin-pane"
      data-testid="ui-skin-pane"
      data-slot={slot}
      data-tone={previewTone}
    >
      <div className="lunac-pet-skin-pane__bar">
        <SkinSwitch
          on={skin.enabled}
          label="开启自定义 UI 皮肤"
          onChange={(enabled) => patch({ enabled })}
        />
        <div className="lunac-pet-seg" role="group" aria-label="编辑槽位">
          {SKIN_SLOTS.map((item) => (
            <button
              key={item.id}
              type="button"
              className="lunac-pet-seg__btn"
              aria-pressed={slot === item.id}
              data-on={slot === item.id ? "true" : "false"}
              onClick={() => setSlot(item.id)}
            >
              {item.label}
            </button>
          ))}
        </div>
        <div className="lunac-pet-skin-pane__path">
          <input
            className="lunac-pet-input"
            aria-label={`${activeSlotLabel}框图路径`}
            placeholder="选择本地 PNG / WebP 图片"
            spellCheck={false}
            value={slotImageText(slot)}
            onChange={(event) => setSlotImage(slot, event.target.value)}
          />
          <button type="button" className="lunac-pet-btn lunac-pet-btn--mini" onClick={() => setPickerOpen(true)}>
            浏览
          </button>
        </div>
        <SkinSlider
          label="不透明度"
          value={skin.opacity}
          min={0}
          max={1}
          step={0.01}
          digits={2}
          onChange={(opacity) => patch({ opacity })}
        />
        <div className="lunac-pet-seg" role="group" aria-label="文字明暗">
          {TEXT_TONES.map((tone) => (
            <button
              key={tone.id}
              type="button"
              className="lunac-pet-seg__btn"
              aria-pressed={skin.textTone === tone.id}
              data-on={skin.textTone === tone.id ? "true" : "false"}
              onClick={() => patch({ textTone: tone.id })}
            >
              {tone.label}
            </button>
          ))}
        </div>
      </div>

      {error ? (
        <p className="lunac-pet-note" data-error="true">
          {error}
        </p>
      ) : null}

      <div className="lunac-pet-skin-pane__grid">
        <div className="lunac-pet-skin-pane__col">
          <div className="lunac-pet-card">
            <div className="lunac-pet-card__head">
              <h3 className="lunac-pet-card__title">选区裁剪</h3>
              <span className="lunac-pet-note lunac-pet-note--inline">
                {loading ? "读取配置中…" : activeSlotLabel}
              </span>
            </div>
            {activePath ? (
              <SkinCropCanvas
                blobUrl={activeBlobUrl}
                rect={activeRect}
                onRect={(rect) => setSlotRect(slot, rect)}
                hint="拖动方框平移，拖 8 个手柄缩放。"
              />
            ) : (
              <p className="lunac-pet-note">先选一张框图，再在图上框选区域。</p>
            )}
            {assetError ? (
              <p className="lunac-pet-note" data-error="true">
                {assetError}
              </p>
            ) : null}
            <div className="lunac-pet-skin-pane__foot">
              <SkinSwitch
                on={skin.fitMode === "nine-slice"}
                label="自动保护边角（九宫格防拉伸）"
                onChange={(on) => patch({ fitMode: on ? "nine-slice" : "stretch" })}
              />
              <SkinSlider
                label="边框厚度"
                value={sliceThickness}
                min={0}
                max={SLICE_MAX}
                step={1}
                digits={0}
                onChange={(value) =>
                  patch({
                    sliceTop: value,
                    sliceRight: value,
                    sliceBottom: value,
                    sliceLeft: value,
                  })
                }
              />
            </div>
          </div>
        </div>

        <div className="lunac-pet-skin-pane__col">
          <div className="lunac-pet-card">
            <div className="lunac-pet-card__head">
              <h3 className="lunac-pet-card__title">实时预览</h3>
              <span className="lunac-pet-note lunac-pet-note--inline">{fitLabel}</span>
            </div>
            <div className="lunac-pet-skin-preview" data-tone={previewTone}>
              <div
                className="lunac-pet-skin-preview__box"
                data-skin={skinOn && boxUrl ? "true" : "false"}
                style={{ padding: `${Math.round(skin.paddingY)}px ${Math.round(skin.paddingX)}px` }}
              >
                <span
                  className="lunac-pet-skin-preview__plate"
                  aria-hidden="true"
                  style={boxPlateStyle}
                />
                <span className="lunac-pet-skin-preview__name">桌宠</span>
                <span className="lunac-pet-skin-preview__text">
                  夜色刚好，要不要一起说说话？
                </span>
                <span
                  className="lunac-pet-skin-preview__field"
                  data-fusion={inputOwnPath ? "false" : "true"}
                >
                  <span
                    className="lunac-pet-skin-preview__plate"
                    aria-hidden="true"
                    style={inputPlateStyle}
                  />
                  <span className="lunac-pet-skin-preview__placeholder">和桌宠说点什么…</span>
                  <span className="lunac-pet-skin-preview__send">发送</span>
                </span>
              </div>
            </div>
            <p className="lunac-pet-note">改动自动保存并同步到桌宠显示窗。</p>
          </div>
        </div>
      </div>

      <FilePickerModal
        open={pickerOpen}
        title={`选择${activeSlotLabel}框图 (PNG / WebP)`}
        initialPath={slotImageText(slot).trim()}
        loadEntries={loadDaemonPickerEntries}
        directoryMode={false}
        multiSelect={false}
        pickMode="file"
        onClose={() => setPickerOpen(false)}
        onAttach={(entries) => {
          const picked = entries[0]?.path ?? "";
          setPickerOpen(false);
          if (picked) {
            setSlotImage(slot, picked);
          }
        }}
      />
    </div>
  );
}
