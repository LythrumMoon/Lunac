/**
 * 桌宠控制台「外观」页签（Pet V5 切片 4）。
 *
 * 左侧配置、右侧实时 Galgame 对话框 + 输入框预览（所见即所得）：
 *  - 开关自定义 UI 皮肤（`enabled`）：选中本地 PNG / WebP 框图后自动开启；
 *  - 可视化九宫格裁剪画布：原图上叠 4 条可拖拽的虚线参考线（上 / 下 / 左 / 右），
 *    围出的中央区域就是「文本安全区」；「自动识别安全区」用离屏 canvas 扫 Alpha
 *    通道一键把参考线对齐边框内缘；
 *  - 贴合模式（`fitMode`）：`nine-slice` 九宫格拉伸 / `stretch` 整图贴合；
 *  - 不透明度（`opacity`）；
 *  - 「点击模型部位参数反应」开关（`tapReactionEnabled`）与反应力度（`tapStrength`）；
 *  - 「保存并应用」= `POST /api/pet/ui-skin` + 把整份皮肤推给桌宠显示窗。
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

/** 贴合模式：九宫格切片拉伸 / 整图铺满。 */
export type PetUiSkinFitMode = "nine-slice" | "stretch";

/** `config/pet/ui-skin.json` 的渲染层副本（只含本页签编辑的字段）。 */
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
};

/** 切片上限：与 daemon / 显示窗的归一化口径一致。 */
const SLICE_MAX = 240;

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

/** 4 个默认可编辑热区（与显示窗 `TOUCH_AREAS` 同一套归一化坐标）。 */
const TOUCH_AREA_PRESETS: { id: string; label: string; rect: [number, number, number, number] }[] = [
  { id: "head", label: "头顶", rect: [0.28, 0, 0.44, 0.24] },
  { id: "face", label: "脸颊", rect: [0.3, 0.22, 0.4, 0.22] },
  { id: "shoulder", label: "肩部", rect: [0.18, 0.42, 0.64, 0.18] },
  { id: "body", label: "身体", rect: [0.14, 0.58, 0.72, 0.4] },
];

const TOUCH_GESTURES: { id: PetTouchGesture; label: string }[] = [
  { id: "tap", label: "轻点" },
  { id: "stroke", label: "抚摸" },
  { id: "combo3", label: "连点3次" },
];

const TOUCH_RECT_LABELS = ["X", "Y", "宽", "高"];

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

/** 把 daemon 回的 `skin`（可能缺字段 / 脏数据）收成一份完整配置。 */
export function normalizePetUiSkin(raw: unknown): PetUiSkin {
  const source = (raw ?? {}) as Record<string, unknown>;
  const bool = (key: keyof PetUiSkin): boolean =>
    typeof source[key] === "boolean" ? (source[key] as boolean) : (DEFAULT_PET_UI_SKIN[key] as boolean);
  return {
    enabled: bool("enabled"),
    frameImage: typeof source.frameImage === "string" ? source.frameImage : "",
    fitMode: source.fitMode === "stretch" ? "stretch" : "nine-slice",
    sliceTop: Math.round(numField(source.sliceTop, DEFAULT_PET_UI_SKIN.sliceTop, 0, SLICE_MAX)),
    sliceRight: Math.round(numField(source.sliceRight, DEFAULT_PET_UI_SKIN.sliceRight, 0, SLICE_MAX)),
    sliceBottom: Math.round(numField(source.sliceBottom, DEFAULT_PET_UI_SKIN.sliceBottom, 0, SLICE_MAX)),
    sliceLeft: Math.round(numField(source.sliceLeft, DEFAULT_PET_UI_SKIN.sliceLeft, 0, SLICE_MAX)),
    opacity: numField(source.opacity, DEFAULT_PET_UI_SKIN.opacity, 0, 1),
    paddingX: Math.round(numField(source.paddingX, DEFAULT_PET_UI_SKIN.paddingX, 0, 80)),
    paddingY: Math.round(numField(source.paddingY, DEFAULT_PET_UI_SKIN.paddingY, 0, 80)),
    tapReactionEnabled: bool("tapReactionEnabled"),
    tapStrength: numField(source.tapStrength, DEFAULT_PET_UI_SKIN.tapStrength, 0, 2),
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
      hitArea: typeof zone.hitArea === "string" && zone.hitArea.trim() ? zone.hitArea.trim() : undefined,
      rect: [
        numField(rect[0], 0.3, 0, 1),
        numField(rect[1], 0, 0, 1),
        numField(rect[2], 0.4, 0.02, 1),
        numField(rect[3], 0.24, 0.02, 1),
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
          <path d="M2.5 4.5 L6 8 L9.5 4.5" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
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
 * 皮肤框的九宫格样式（预览与显示窗同一套写法）。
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

/** 四条参考线对应的切片字段。 */
type GuideEdge = "top" | "right" | "bottom" | "left";

interface SliceBox {
  sliceTop: number;
  sliceRight: number;
  sliceBottom: number;
  sliceLeft: number;
}

/** 把一对相对切片压进 `[0, SLICE_MAX]`，并保证中段至少留 1px。 */
function fitSlicePair(a: number, b: number, total: number): [number, number] {
  const limit = Math.max(0, Math.min(SLICE_MAX, total - 1));
  let x = clamp(Math.round(a), 0, limit);
  let y = clamp(Math.round(b), 0, limit);
  if (x + y > total - 1 && x + y > 0) {
    const k = (total - 1) / (x + y);
    x = Math.floor(x * k);
    y = Math.floor(y * k);
  }
  return [x, y];
}

/**
 * 扫原图 Alpha 通道，找中间留空区域（文本安全区）的四条内缘。
 *
 * 中心像素透明 ⇒ 沿中心横 / 纵轴各找一个「贯穿透明区」，它的边界就是边框内缘；
 * 中心像素不透明（整图面板）⇒ 退回量四边框的厚度。
 */
export function detectSafeSlices(data: Uint8ClampedArray, width: number, height: number): SliceBox {
  const solid = (x: number, y: number): boolean => {
    const i = (y * width + x) * 4 + 3;
    return data[i] > 16;
  };
  const cx = Math.floor(width / 2);
  const cy = Math.floor(height / 2);
  let sliceTop = 0;
  let sliceRight = 0;
  let sliceBottom = 0;
  let sliceLeft = 0;
  if (!solid(cx, cy)) {
    let left = cx;
    while (left > 0 && !solid(left - 1, cy)) {
      left -= 1;
    }
    let right = cx;
    while (right < width - 1 && !solid(right + 1, cy)) {
      right += 1;
    }
    let top = cy;
    while (top > 0 && !solid(cx, top - 1)) {
      top -= 1;
    }
    let bottom = cy;
    while (bottom < height - 1 && !solid(cx, bottom + 1)) {
      bottom += 1;
    }
    sliceLeft = left;
    sliceRight = width - 1 - right;
    sliceTop = top;
    sliceBottom = height - 1 - bottom;
  } else {
    // 中心不透明：从四条边沿中心轴往内扫，扫到实心像素即边框厚度。
    let x = 0;
    while (x < width && !solid(x, cy)) {
      x += 1;
    }
    sliceLeft = x;
    x = width - 1;
    while (x >= 0 && !solid(x, cy)) {
      x -= 1;
    }
    sliceRight = width - 1 - x;
    let y = 0;
    while (y < height && !solid(cx, y)) {
      y += 1;
    }
    sliceTop = y;
    y = height - 1;
    while (y >= 0 && !solid(cx, y)) {
      y -= 1;
    }
    sliceBottom = height - 1 - y;
  }
  const [top2, bottom2] = fitSlicePair(sliceTop, sliceBottom, height);
  const [left2, right2] = fitSlicePair(sliceLeft, sliceRight, width);
  return { sliceTop: top2, sliceBottom: bottom2, sliceLeft: left2, sliceRight: right2 };
}

function edgeSliceKey(edge: GuideEdge): "sliceTop" | "sliceRight" | "sliceBottom" | "sliceLeft" {
  if (edge === "top") {
    return "sliceTop";
  }
  if (edge === "right") {
    return "sliceRight";
  }
  if (edge === "bottom") {
    return "sliceBottom";
  }
  return "sliceLeft";
}

/** 只改某一条参考线对应的切片值。 */
function patchEdge(edge: GuideEdge, value: number): Partial<SliceBox> {
  const next = clamp(Math.round(value), 0, SLICE_MAX);
  if (edge === "top") {
    return { sliceTop: next };
  }
  if (edge === "right") {
    return { sliceRight: next };
  }
  if (edge === "bottom") {
    return { sliceBottom: next };
  }
  return { sliceLeft: next };
}

interface SkinCropCanvasProps {
  /** 同源 blob: 地址：既能显示也能被 canvas 读像素。 */
  blobUrl: string;
  skin: PetUiSkin;
  onPatch: (next: Partial<PetUiSkin>) => void;
}

/** 可视化九宫格裁剪画布：原图 + 4 条可拖拽虚线参考线 + 文本安全区高亮。 */
function SkinCropCanvas({ blobUrl, skin, onPatch }: SkinCropCanvasProps) {
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [stageBox, setStageBox] = useState({ w: 0, h: 0 });
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const stageRef = useRef<HTMLDivElement | null>(null);
  const frameRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<GuideEdge | "">("");

  const shown = blobUrl;

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) {
      return;
    }
    const update = () => {
      setStageBox({ w: stage.clientWidth, h: stage.clientHeight });
    };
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
    if (!shown) {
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
    img.src = shown;
    return () => {
      cancelled = true;
    };
  }, [shown]);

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

  const applyEdge = (edge: GuideEdge, clientX: number, clientY: number) => {
    const frame = frameRef.current;
    if (!frame || !ready) {
      return;
    }
    const box = frame.getBoundingClientRect();
    if (box.width <= 0 || box.height <= 0) {
      return;
    }
    const px = ((clientX - box.left) / box.width) * size.w;
    const py = ((clientY - box.top) / box.height) * size.h;
    if (edge === "top") {
      onPatch({ sliceTop: fitSlicePair(py, skin.sliceBottom, size.h)[0] });
      return;
    }
    if (edge === "bottom") {
      onPatch({ sliceBottom: fitSlicePair(skin.sliceTop, size.h - py, size.h)[1] });
      return;
    }
    if (edge === "left") {
      onPatch({ sliceLeft: fitSlicePair(px, skin.sliceRight, size.w)[0] });
      return;
    }
    onPatch({ sliceRight: fitSlicePair(skin.sliceLeft, size.w - px, size.w)[1] });
  };

  const startDrag = (edge: GuideEdge) => (event: ReactPointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    dragRef.current = edge;
    try {
      event.currentTarget.setPointerCapture(event.pointerId);
    } catch {
      // 合成事件没有真实指针：退化成普通拖拽也能用。
    }
  };

  const onMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!dragRef.current) {
      return;
    }
    applyEdge(dragRef.current, event.clientX, event.clientY);
  };

  const endDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    dragRef.current = "";
    try {
      event.currentTarget.releasePointerCapture(event.pointerId);
    } catch {
      // 指针早已释放：忽略。
    }
  };

  const detect = async () => {
    if (!blobUrl || !ready) {
      setNotice("图片未就绪，请稍后再试");
      return;
    }
    setBusy(true);
    setNotice("");
    try {
      const img = new Image();
      await new Promise<void>((resolve, reject) => {
        img.onload = () => resolve();
        img.onerror = () => reject(new Error("load"));
        img.src = blobUrl;
      });
      const canvas = document.createElement("canvas");
      canvas.width = size.w;
      canvas.height = size.h;
      const ctx = canvas.getContext("2d", { willReadFrequently: true });
      if (!ctx) {
        throw new Error("no-ctx");
      }
      ctx.drawImage(img, 0, 0);
      const pixels = ctx.getImageData(0, 0, size.w, size.h).data;
      onPatch(detectSafeSlices(pixels, size.w, size.h));
      setNotice("参考线已对齐边框内缘");
    } catch {
      setNotice("无法读取像素，请手动拖拽参考线");
    } finally {
      setBusy(false);
    }
  };

  const pct = (value: number, total: number) => `${total > 0 ? clamp((value / total) * 100, 0, 100) : 0}%`;
  const guides: { edge: GuideEdge; className: string; style: CSSProperties }[] = [
    { edge: "top", className: "h", style: { top: pct(skin.sliceTop, size.h) } },
    { edge: "bottom", className: "h", style: { bottom: pct(skin.sliceBottom, size.h) } },
    { edge: "left", className: "v", style: { left: pct(skin.sliceLeft, size.w) } },
    { edge: "right", className: "v", style: { right: pct(skin.sliceRight, size.w) } },
  ];

  return (
    <div className="lunac-pet-skin-crop">
      <div className="lunac-pet-skin-crop__stage" ref={stageRef}>
        {shown && fit ? (
          <div
            className="lunac-pet-skin-crop__frame"
            ref={frameRef}
            style={{ width: `${fit.w}px`, height: `${fit.h}px` }}
          >
            <img
              className="lunac-pet-skin-crop__image"
              src={shown}
              alt="皮肤框图原图"
              draggable={false}
            />
            {ready ? (
              <span
                className="lunac-pet-skin-crop__safe"
                aria-hidden="true"
                style={{
                  top: pct(skin.sliceTop, size.h),
                  bottom: pct(skin.sliceBottom, size.h),
                  left: pct(skin.sliceLeft, size.w),
                  right: pct(skin.sliceRight, size.w),
                }}
              />
            ) : null}
            {ready
              ? guides.map((guide) => (
                  <div
                    key={guide.edge}
                    className={`lunac-pet-skin-crop__guide lunac-pet-skin-crop__guide--${guide.className}`}
                    style={guide.style}
                    role="slider"
                    aria-label={`${guide.edge} 切片参考线`}
                    aria-valuenow={skin[edgeSliceKey(guide.edge)]}
                    aria-valuemin={0}
                    aria-valuemax={SLICE_MAX}
                    tabIndex={0}
                    onPointerDown={startDrag(guide.edge)}
                    onPointerMove={onMove}
                    onPointerUp={endDrag}
                    onPointerCancel={endDrag}
                    onKeyDown={(event) => {
                      const key = edgeSliceKey(guide.edge);
                      const step = event.shiftKey ? 1 : 4;
                      if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
                        event.preventDefault();
                        onPatch(patchEdge(guide.edge, skin[key] - step));
                      } else if (event.key === "ArrowRight" || event.key === "ArrowDown") {
                        event.preventDefault();
                        onPatch(patchEdge(guide.edge, skin[key] + step));
                      }
                    }}
                  />
                ))
              : null}
          </div>
        ) : null}
      </div>
      <div className="lunac-pet-skin-crop__bar">
        <button type="button" className="lunac-pet-btn" disabled={busy} onClick={() => void detect()}>
          {busy ? "识别中…" : "自动识别安全区"}
        </button>
        <span className="lunac-pet-note lunac-pet-note--inline">
          {notice || (ready ? "拖拽虚线对齐边框内缘，中央为文本安全区" : "读取原图尺寸…")}
        </span>
      </div>
    </div>
  );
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

const FIT_MODES: { id: PetUiSkinFitMode; label: string }[] = [
  { id: "nine-slice", label: "九宫格拉伸" },
  { id: "stretch", label: "整图贴合" },
];

export interface PetUiSkinPaneProps {
  /** 轻提示（保存成功 / 失败），接在控制台现有的 `flash` 上。 */
  onNotice?: (text: string, isError?: boolean) => void;
}

export function PetUiSkinPane({ onNotice }: PetUiSkinPaneProps) {
  const [skin, setSkin] = useState<PetUiSkin>(DEFAULT_PET_UI_SKIN);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [blobUrl, setBlobUrl] = useState("");
  const [assetError, setAssetError] = useState("");
  const [pickerOpen, setPickerOpen] = useState(false);
  const [touchOpen, setTouchOpen] = useState(false);
  const [petPreview, setPetPreview] = useState("");
  const [previewBusy, setPreviewBusy] = useState(false);
  const [profile, setProfile] = useState<PetTouchProfile>({ version: 1, zones: [] });
  const [zoneId, setZoneId] = useState("");
  const [motionNames, setMotionNames] = useState<string[]>([]);
  const [touchSaving, setTouchSaving] = useState(false);
  const boardRef = useRef<HTMLDivElement | null>(null);
  /** 切片 1：最新一份皮肤状态。“自动落盘”稳压计时器读它，不依赖闭包。 */
  const skinRef = useRef<PetUiSkin>(skin);
  /** 切片 1：选图 / 开关 / 参考线 / 自动识别 / 贴合模式 / 不透明度改动后的稳压计时器。 */
  const autoSaveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const dragRef = useRef<{
    zoneId: string;
    x: number;
    y: number;
    w: number;
    h: number;
    rect: [number, number, number, number];
  } | null>(null);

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

  // 模型专属触碰规范（`lunac-touch.json`）+ 当前模型已扫描出的动作清单（下拉用）。
  useEffect(() => {
    let cancelled = false;
    void loadPetTouchProfile()
      .then((next) => {
        if (cancelled) {
          return;
        }
        setProfile(next);
        setZoneId((current) => current || next.zones[0]?.id || "");
      })
      .catch(() => {});
    void daemonGetJson<{ config?: { motionList?: { name?: string }[] } }>("/api/pet/config")
      .then((payload) => {
        if (cancelled) {
          return;
        }
        const names = (payload?.config?.motionList ?? [])
          .map((item) => String(item?.name ?? "").trim())
          .filter(Boolean);
        setMotionNames(names);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  // 热区拖拽：在预览板上按住方块挪位置（归一化后写回 rect）。
  useEffect(() => {
    const move = (event: PointerEvent) => {
      const drag = dragRef.current;
      if (!drag || drag.w <= 0 || drag.h <= 0) {
        return;
      }
      const dx = (event.clientX - drag.x) / drag.w;
      const dy = (event.clientY - drag.y) / drag.h;
      const x = clamp(drag.rect[0] + dx, 0, Math.max(0, 1 - drag.rect[2]));
      const y = clamp(drag.rect[1] + dy, 0, Math.max(0, 1 - drag.rect[3]));
      setProfile((current) => ({
        ...current,
        zones: current.zones.map((zone) =>
          zone.id === drag.zoneId
            ? { ...zone, rect: [round3(x), round3(y), zone.rect[2], zone.rect[3]] }
            : zone,
        ),
      }));
    };
    const up = () => {
      dragRef.current = null;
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

  // 框图路径一变就把图用 Authorization 头拉成 blob: —— 既不会 401 破图，也能让
  // 裁剪画布 / 自动识别安全区 / 实时预览共用同一份同源地址读像素。
  const framePath = skin.frameImage;
  useEffect(() => {
    let cancelled = false;
    let ownUrl = "";
    setBlobUrl("");
    setAssetError("");
    const raw = framePath.trim();
    if (!raw) {
      return;
    }
    void (async () => {
      const resolved = await resolvePetUiSkinAsset(raw);
      if (cancelled || !resolved.url) {
        return;
      }
      try {
        const headers: Record<string, string> = {};
        if (resolved.token) {
          headers.Authorization = `Bearer ${resolved.token}`;
        }
        const res = await fetch(resolved.url, { headers, cache: "no-store" });
        if (!res.ok) {
          if (!cancelled) {
            setAssetError("图片读取失败");
          }
          return;
        }
        const blob = await res.blob();
        if (cancelled || !blob.size) {
          return;
        }
        ownUrl = URL.createObjectURL(blob);
        setBlobUrl(ownUrl);
      } catch {
        if (!cancelled) {
          setAssetError("图片读取失败");
        }
      }
    })();
    return () => {
      cancelled = true;
      if (ownUrl) {
        URL.revokeObjectURL(ownUrl);
      }
    };
  }, [framePath]);

  const patch = (next: Partial<PetUiSkin>) => {
    setSkin((current) => ({ ...current, ...next }));
    // 切片 1：任何皮肤改动都稳压 300ms 后自动 `POST /api/pet/ui-skin` 落盘，
    // 切页签 / 重启后配置不会再消失。
    scheduleSkinAutoSave();
  };

  /** 把整份皮肤推给桌宠显示窗（`ui-skin-updated`），返回是否送达。 */
  const pushUiSkinToPet = async (next: PetUiSkin): Promise<boolean> => {
    const bridge = uiSkinBridge();
    // 宿主 IPC 目前只透传 type / id / text：皮肤对象同时塞进 `text`（JSON）。
    // 显示窗优先读 `skin` 字段，读不到再解析 `text`，都没有才回源 daemon。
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
      setError(err instanceof Error ? err.message : "保存皮肤配置失败");
    }
  };

  const scheduleSkinAutoSave = () => {
    if (autoSaveTimer.current !== null) {
      clearTimeout(autoSaveTimer.current);
      autoSaveTimer.current = null;
    }
    autoSaveTimer.current = setTimeout(() => {
      autoSaveTimer.current = null;
      void persistSkinSilently(skinRef.current);
    }, 300);
  };

  // 切片 1：皮肤状态一变就把最新值记到 ref，稳压计时器到点读的就是它。
  useEffect(() => {
    skinRef.current = skin;
  }, [skin]);

  // 切片 1：切页签 / 关窗卸掉组件前，把还没等到的稳压落盘立刻补发。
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

  /** 选中框图：自动打开皮肤开关，免去选完图忘开开关导致不生效。 */
  const setFrameImage = (path: string) => {
    if (!path.trim()) {
      patch({ frameImage: path });
      return;
    }
    patch({ frameImage: path, enabled: true });
  };

  const reset = () => {
    patch({
      fitMode: DEFAULT_PET_UI_SKIN.fitMode,
      sliceTop: DEFAULT_PET_UI_SKIN.sliceTop,
      sliceRight: DEFAULT_PET_UI_SKIN.sliceRight,
      sliceBottom: DEFAULT_PET_UI_SKIN.sliceBottom,
      sliceLeft: DEFAULT_PET_UI_SKIN.sliceLeft,
    });
  };

  const activeZone = profile.zones.find((zone) => zone.id === zoneId) ?? null;
  const motionOptions = useMemo(() => ["", ...motionNames], [motionNames]);

  /** 抓一张桌宠显示窗当前画面，作为热区画布的底图。 */
  const refreshPetPreview = async () => {
    const capture = uiSkinBridge()?.capturePetPreview;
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
    if (!touchOpen) {
      return;
    }
    void refreshPetPreview();
  }, [touchOpen]);

  const addZone = (preset: { id: string; label: string; rect: [number, number, number, number] }) => {
    const used = new Set(profile.zones.map((zone) => zone.id));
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
    setProfile((current) => ({ ...current, zones: [...current.zones, zone] }));
    setZoneId(id);
  };

  const patchZone = (id: string, next: Partial<PetTouchZone>) => {
    setProfile((current) => ({
      ...current,
      zones: current.zones.map((zone) => (zone.id === id ? { ...zone, ...next } : zone)),
    }));
  };

  const patchRect = (id: string, index: number, value: number) => {
    setProfile((current) => ({
      ...current,
      zones: current.zones.map((zone) => {
        if (zone.id !== id) {
          return zone;
        }
        const rect = [...zone.rect] as [number, number, number, number];
        const min = index >= 2 ? 0.02 : 0;
        rect[index] = clamp(Number.isFinite(value) ? value : rect[index], min, 1);
        return { ...zone, rect };
      }),
    }));
  };

  const patchStep = (id: string, gesture: PetTouchGesture, next: Partial<PetTouchStep>) => {
    setProfile((current) => ({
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

  const removeZone = (id: string) => {
    setProfile((current) => ({ ...current, zones: current.zones.filter((zone) => zone.id !== id) }));
    setZoneId((current) => (current === id ? "" : current));
  };

  const startZoneDrag = (event: ReactPointerEvent<HTMLButtonElement>, zone: PetTouchZone) => {
    const board = boardRef.current;
    if (!board) {
      return;
    }
    const box = board.getBoundingClientRect();
    if (box.width <= 0 || box.height <= 0) {
      return;
    }
    setZoneId(zone.id);
    dragRef.current = {
      zoneId: zone.id,
      x: event.clientX,
      y: event.clientY,
      w: box.width,
      h: box.height,
      rect: zone.rect,
    };
  };

  const saveProfile = async () => {
    setTouchSaving(true);
    try {
      const next = await savePetTouchProfile(profile);
      setProfile(next);
      // 宿主 IPC 只透传 type / id / text：规范塞进 `text`（JSON），显示窗收到即热刷新。
      const bridge = uiSkinBridge();
      const dispatched = await (
        bridge?.dispatchPetMessage?.({
          type: "touch-profile-updated",
          text: JSON.stringify(next),
        }) ?? Promise.resolve(false)
      ).catch(() => false);
      onNotice?.(dispatched ? "触碰规范已保存并生效" : "已保存（桌宠显示窗未打开，下次启动生效）");
    } catch (err: unknown) {
      onNotice?.(err instanceof Error ? err.message : "保存触碰规范失败", true);
    } finally {
      setTouchSaving(false);
    }
  };

  const displayUrl = blobUrl;

  const frameStyle = useMemo(
    () => (skin.enabled && displayUrl ? petUiSkinFrameStyle(skin, displayUrl) : {}),
    [skin, displayUrl],
  );

  const save = async () => {
    if (autoSaveTimer.current !== null) {
      clearTimeout(autoSaveTimer.current);
      autoSaveTimer.current = null;
    }
    setSaving(true);
    setError("");
    try {
      const next = await savePetUiSkin(skin);
      setSkin(next);
      const dispatched = await pushUiSkinToPet(next);
      onNotice?.(
        dispatched ? "已保存并应用到桌宠" : "已保存（桌宠显示窗未打开，下次启动生效）",
      );
    } catch (err: unknown) {
      const message = err instanceof Error ? err.message : "保存皮肤配置失败";
      setError(message);
      onNotice?.(message, true);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="lunac-pet-skin" data-testid="ui-skin-pane">
      <div className="lunac-pet-skin__col">
        <div className="lunac-pet-card">
          <div className="lunac-pet-card__head">
            <h3 className="lunac-pet-card__title">自定义 UI 皮肤</h3>
          </div>
          <div className="lunac-pet-toolbar">
            <SkinSwitch
              on={skin.enabled}
              label="开启自定义 UI 皮肤"
              onChange={(enabled) => patch({ enabled })}
            />
            <span className="lunac-pet-note lunac-pet-note--inline">
              {loading ? "读取配置中…" : "关闭时桌宠沿用内置深色对话框"}
            </span>
          </div>
          <div className="lunac-pet-field">
            <span className="lunac-pet-field__label">皮肤框图</span>
            <input
              className="lunac-pet-input"
              aria-label="皮肤框图路径"
              placeholder="选择本地 PNG / WebP 图片"
              spellCheck={false}
              value={skin.frameImage}
              onChange={(event) => setFrameImage(event.target.value)}
            />
            <button
              type="button"
              className="lunac-pet-btn"
              onClick={() => setPickerOpen(true)}
            >
              浏览
            </button>
          </div>
          {error ? (
            <p className="lunac-pet-note" data-error="true">
              {error}
            </p>
          ) : null}
        </div>

        <div className="lunac-pet-card">
          <div className="lunac-pet-card__head">
            <h3 className="lunac-pet-card__title">裁剪与贴合</h3>
          </div>
          <div className="lunac-pet-seg" role="group" aria-label="贴合模式">
            {FIT_MODES.map((mode) => (
              <button
                key={mode.id}
                type="button"
                className="lunac-pet-seg__btn"
                aria-pressed={skin.fitMode === mode.id}
                data-on={skin.fitMode === mode.id ? "true" : "false"}
                onClick={() => patch({ fitMode: mode.id })}
              >
                {mode.label}
              </button>
            ))}
          </div>
          {skin.frameImage.trim() ? (
            <SkinCropCanvas
              blobUrl={blobUrl}
              skin={skin}
              onPatch={patch}
            />
          ) : (
            <p className="lunac-pet-note">先选一张框图，再拖参考线裁剪。</p>
          )}
          {assetError ? (
            <p className="lunac-pet-note" data-error="true">
              {assetError}
            </p>
          ) : null}
          <SkinSlider
            label="不透明度"
            value={skin.opacity}
            min={0}
            max={1}
            step={0.01}
            digits={2}
            onChange={(opacity) => patch({ opacity })}
          />
        </div>

        <div className="lunac-pet-card">
          <div className="lunac-pet-card__head">
            <h3 className="lunac-pet-card__title">点击模型部位参数反应</h3>
          </div>
          <div className="lunac-pet-toolbar">
            <SkinSwitch
              on={skin.tapReactionEnabled}
              label="开启点击模型部位参数反应"
              onChange={(tapReactionEnabled) => patch({ tapReactionEnabled })}
            />
          </div>
          <SkinSlider
            label="反应力度"
            value={skin.tapStrength}
            min={0}
            max={2}
            step={0.05}
            digits={2}
            onChange={(tapStrength) => patch({ tapStrength })}
          />
          <button
            type="button"
            className="lunac-pet-btn lunac-pet-btn--ghost lunac-pet-btn--mini"
            aria-expanded={touchOpen}
            data-testid="touch-profile-toggle"
            onClick={() => setTouchOpen((open) => !open)}
          >
            配置模型专属触碰
          </button>
          {touchOpen ? (
            <div className="lunac-pet-touch" data-testid="touch-profile-panel">
              <div className="lunac-pet-touch__presets">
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
              </div>
              <div className="lunac-pet-touch__bar">
                <span className="lunac-pet-note lunac-pet-note--inline">
                  {petPreview ? "对着模型画面拖拽热区方框" : "打开桌宠显示窗后可截取实时画面"}
                </span>
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--mini"
                  disabled={previewBusy}
                  onClick={() => void refreshPetPreview()}
                >
                  {previewBusy ? "截取中…" : "刷新画面"}
                </button>
              </div>
              <div className="lunac-pet-touch__board" ref={boardRef} aria-label="热区预览">
                {petPreview ? (
                  <img
                    className="lunac-pet-touch__shot"
                    src={petPreview}
                    alt="模型实时画面"
                    draggable={false}
                  />
                ) : null}
                {profile.zones.map((zone) => (
                  <button
                    key={zone.id}
                    type="button"
                    className="lunac-pet-touch__zone"
                    data-on={zone.id === zoneId ? "true" : "false"}
                    style={{
                      left: `${zone.rect[0] * 100}%`,
                      top: `${zone.rect[1] * 100}%`,
                      width: `${zone.rect[2] * 100}%`,
                      height: `${zone.rect[3] * 100}%`,
                    }}
                    onPointerDown={(event) => startZoneDrag(event, zone)}
                    onClick={() => setZoneId(zone.id)}
                  >
                    {zone.label}
                  </button>
                ))}
              </div>
              {activeZone ? (
                <div className="lunac-pet-touch__editor">
                  <div className="lunac-pet-touch__row">
                    <span className="lunac-pet-field__label">热区</span>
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
                  <div className="lunac-pet-touch__row">
                    {TOUCH_RECT_LABELS.map((text, index) => (
                      <label key={text} className="lunac-pet-touch__num">
                        <span className="lunac-pet-field__label">{text}</span>
                        <input
                          className="lunac-pet-input"
                          type="number"
                          step={0.01}
                          min={0}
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
                        onChange={(event) => patchStep(activeZone.id, gesture.id, { say: event.target.value })}
                      />
                    </div>
                  ))}
                  <div className="lunac-pet-touch__actions">
                    <button
                      type="button"
                      className="lunac-pet-btn lunac-pet-btn--primary"
                      disabled={touchSaving}
                      onClick={() => void saveProfile()}
                    >
                      {touchSaving ? "保存中…" : "保存规范"}
                    </button>
                  </div>
                </div>
              ) : null}
            </div>
          ) : null}
        </div>

        <div className="lunac-pet-skin__actions">
          <button type="button" className="lunac-pet-btn" onClick={reset}>
            重置
          </button>
          <button
            type="button"
            className="lunac-pet-btn lunac-pet-btn--primary"
            disabled={saving}
            onClick={() => void save()}
          >
            {saving ? "保存中…" : "保存并应用"}
          </button>
        </div>
      </div>

      <div className="lunac-pet-skin__col">
        <div className="lunac-pet-card">
          <div className="lunac-pet-card__head">
            <h3 className="lunac-pet-card__title">实时预览</h3>
          </div>
          <div className="lunac-pet-skin-preview">
            <div
              className="lunac-pet-skin-dialog"
              style={{
                padding: `${Math.round(skin.paddingY)}px ${Math.round(skin.paddingX)}px`,
              }}
            >
              <span className="lunac-pet-skin-dialog__name">桌宠</span>
              <span className="lunac-pet-skin-dialog__text">
                夜色刚好，要不要一起说说话？拖一拖参考线，这里的对话框会立刻变样。
              </span>
              <span
                className="lunac-pet-skin-dialog__frame"
                aria-hidden="true"
                style={frameStyle}
              />
            </div>
            <div className="lunac-pet-skin-input">
              <span className="lunac-pet-skin-input__placeholder">和桌宠说点什么…</span>
              <span className="lunac-pet-skin-input__send">发送</span>
            </div>
          </div>
          <p className="lunac-pet-note">
            {skin.enabled
              ? skin.frameImage.trim()
                ? "预览按当前参数实时绘制；点「保存并应用」后桌宠显示窗同步生效。"
                : "还没填皮肤框图路径，当前预览使用内置深色对话框。"
              : "自定义皮肤已关闭，预览为内置深色对话框。"}
          </p>
        </div>
      </div>

      <FilePickerModal
        open={pickerOpen}
        title="选择 UI 皮肤框图 (PNG / WebP)"
        initialPath={skin.frameImage.trim()}
        loadEntries={loadDaemonPickerEntries}
        directoryMode={false}
        multiSelect={false}
        pickMode="file"
        onClose={() => setPickerOpen(false)}
        onAttach={(entries) => {
          const picked = entries[0]?.path ?? "";
          setPickerOpen(false);
          if (picked) {
            setFrameImage(picked);
          }
        }}
      />
    </div>
  );
}
