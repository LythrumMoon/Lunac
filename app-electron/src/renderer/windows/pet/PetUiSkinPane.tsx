/**
 * 桌宠控制台「外观」页签：纯 CSS 皮肤预设 + 精细参数微调 + 可选高级 CSS 注入。
 *
 * 布局＝顶部通栏 1 行（总开关 + 恢复当前预设）+ 下方 1:1 等高双栏：
 *  - 左栏：5 套预设卡片 → 4 个取色器 → 3 条滑杆 → 可折叠「高级自定义 CSS」；
 *  - 右栏：柔和棋盘/渐变底上的 `#galBox` + 内嵌 `#chatbar` 实时预览，
 *    预设、颜色、圆角、毛玻璃、不透明度与 `customCss` 全部即时生效。
 *
 * 改动防抖 300ms 落盘 `POST /api/pet/ui-skin`，并立刻以 `ui-skin-updated` 推给显示窗；
 * 触碰热区编辑仍在独立的「触碰」分页（`PetTouchZonePane.tsx`），本文件继续原样 re-export。
 *
 * 颜色全部走 `--lunac-pet-*` / `--lunac-pet-pv-*` 变量，`styles/pet.css` 不写死任何 hex；
 * 无 Emoji、无原生 `<select>`、无 grab 光标。
 */

import { useEffect, useMemo, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";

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

/** 内置皮肤预设标识。 */
export type PetUiSkinPresetId = "obsidian" | "sakura" | "parchment" | "glass" | "cyber";

/** 一套皮肤的可调参数：预设与手调共用同一组字段。 */
export interface PetUiSkinPresetParams {
  bgColor: string;
  borderColor: string;
  textColor: string;
  nameColor: string;
  radius: number;
  blur: number;
  opacity: number;
}

/** 内置预设：标识 + 显示名 + 参数。 */
export interface PetUiSkinPreset extends PetUiSkinPresetParams {
  id: PetUiSkinPresetId;
  label: string;
}

/** `config/pet/ui-skin.json` 的渲染层副本。 */
export interface PetUiSkin extends PetUiSkinPresetParams {
  enabled: boolean;
  preset: PetUiSkinPresetId;
  /** 可选高级自定义 CSS（直接写 `#galBox { ... }` / `#chatbar { ... }` 覆盖规则）。 */
  customCss: string;
  /** 旧字段：点击反应开关 / 力度，本页签不编辑但必须原样透传不丢。 */
  tapReactionEnabled: boolean;
  tapStrength: number;
}

/** 圆角 / 毛玻璃 / 不透明度 的合法区间。 */
const RADIUS_MIN = 4;
const RADIUS_MAX = 24;
const BLUR_MIN = 0;
const BLUR_MAX = 24;
const OPACITY_MIN = 0.35;
const OPACITY_MAX = 1;
/** 自定义 CSS 长度上限：防止脏数据把落盘撑爆。 */
const CUSTOM_CSS_MAX = 12000;

/** 暗夜磨砂：深炭底 + 柔银边 + 柔白字 + 淡蓝名牌。 */
const PRESET_OBSIDIAN: PetUiSkinPreset = {
  id: "obsidian",
  label: "暗夜磨砂",
  bgColor: "#14161c",
  borderColor: "#3a3f4d",
  textColor: "#f2f3f7",
  nameColor: "#b8c7e8",
  radius: 14,
  blur: 14,
  opacity: 0.86,
};

/** 绯华粉樱：粉白宣纸底 + 柔粉金边 + 深梅褐字 + 绯红名牌。 */
const PRESET_SAKURA: PetUiSkinPreset = {
  id: "sakura",
  label: "绯华粉樱",
  bgColor: "#fff5f8",
  borderColor: "#e7b2c6",
  textColor: "#3d2430",
  nameColor: "#b5446e",
  radius: 16,
  blur: 12,
  opacity: 0.9,
};

/** 古风宣纸：暖宣纸底 + 朱砂金边 + 墨黑字 + 朱砂名牌。 */
const PRESET_PARCHMENT: PetUiSkinPreset = {
  id: "parchment",
  label: "古风宣纸",
  bgColor: "#f8f3e8",
  borderColor: "#c9a87c",
  textColor: "#2b241d",
  nameColor: "#9e3b2e",
  radius: 10,
  blur: 6,
  opacity: 0.94,
};

/** 极简玻璃：轻雾底 + 细亮边 + 纯白字 + 冰白名牌。 */
const PRESET_GLASS: PetUiSkinPreset = {
  id: "glass",
  label: "极简玻璃",
  bgColor: "#1c2028",
  borderColor: "#6e778a",
  textColor: "#f7f9fc",
  nameColor: "#dce6f5",
  radius: 18,
  blur: 20,
  opacity: 0.58,
};

/** 赛博微光：深空底 + 细青霓虹边 + 冷白字 + 青蓝名牌。 */
const PRESET_CYBER: PetUiSkinPreset = {
  id: "cyber",
  label: "赛博微光",
  bgColor: "#0d1320",
  borderColor: "#38bdf8",
  textColor: "#e8f4fc",
  nameColor: "#67e8f9",
  radius: 8,
  blur: 14,
  opacity: 0.88,
};

/** 内置 5 套纯 CSS 皮肤（顺序即左栏卡片顺序）。 */
export const PET_UI_SKIN_PRESETS: PetUiSkinPreset[] = [
  PRESET_OBSIDIAN,
  PRESET_SAKURA,
  PRESET_PARCHMENT,
  PRESET_GLASS,
  PRESET_CYBER,
];

/** 默认预设：未开启自定义时显示默认暗夜磨砂。 */
const DEFAULT_PRESET: PetUiSkinPreset = PRESET_OBSIDIAN;

/** 与 daemon `default_ui_skin()` 同口径的渲染层默认值。 */
export const DEFAULT_PET_UI_SKIN: PetUiSkin = {
  enabled: false,
  preset: DEFAULT_PRESET.id,
  bgColor: DEFAULT_PRESET.bgColor,
  borderColor: DEFAULT_PRESET.borderColor,
  textColor: DEFAULT_PRESET.textColor,
  nameColor: DEFAULT_PRESET.nameColor,
  radius: DEFAULT_PRESET.radius,
  blur: DEFAULT_PRESET.blur,
  opacity: DEFAULT_PRESET.opacity,
  customCss: "",
  tapReactionEnabled: true,
  tapStrength: 1,
};

/** 显示窗里 `#galBox` 的名字牌 / 输入框：预览只读这些字段，其余字段原样保留。 */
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

function round2(value: number): number {
  return Math.round(value * 100) / 100;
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

/** 按 id 取预设；脏 id 一律回落到默认暗夜磨砂。 */
function findPreset(id: PetUiSkinPresetId): PetUiSkinPreset {
  return PET_UI_SKIN_PRESETS.find((item) => item.id === id) ?? DEFAULT_PRESET;
}

function isPresetId(raw: unknown): raw is PetUiSkinPresetId {
  return PET_UI_SKIN_PRESETS.some((item) => item.id === raw);
}

/** 合法的 3 / 6 位 hex 才算颜色；统一收成小写 6 位，脏值回落 fallback。 */
function normalizeHex(raw: unknown, fallback: string): string {
  if (typeof raw !== "string") {
    return fallback;
  }
  const text = raw.trim();
  if (!/^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/.test(text)) {
    return fallback;
  }
  const body = text.slice(1).toLowerCase();
  if (body.length === 3) {
    return `#${body[0]}${body[0]}${body[1]}${body[1]}${body[2]}${body[2]}`;
  }
  return `#${body}`;
}

/** hex → `rgba(r, g, b, a)`：背景不透明度只作用在底色上，不动文字。 */
function hexToRgba(hex: string, alpha: number): string {
  const body = normalizeHex(hex, "#000000").slice(1);
  const r = parseInt(body.slice(0, 2), 16);
  const g = parseInt(body.slice(2, 4), 16);
  const b = parseInt(body.slice(4, 6), 16);
  return `rgba(${r}, ${g}, ${b}, ${round2(clamp(alpha, 0, 1))})`;
}

/** 预设 → 一份可直接 patch 进 skin 的参数（不动 customCss / tap 字段）。 */
function presetPatch(preset: PetUiSkinPreset): Partial<PetUiSkin> {
  return {
    preset: preset.id,
    bgColor: preset.bgColor,
    borderColor: preset.borderColor,
    textColor: preset.textColor,
    nameColor: preset.nameColor,
    radius: preset.radius,
    blur: preset.blur,
    opacity: preset.opacity,
  };
}

/** 把 daemon 回的 `skin`（可能缺字段 / 脏数据 / 旧版图片字段）收成一份完整配置。 */
export function normalizePetUiSkin(raw: unknown): PetUiSkin {
  const source = (raw ?? {}) as Record<string, unknown>;
  const preset = isPresetId(source.preset) ? source.preset : DEFAULT_PRESET.id;
  const base = findPreset(preset);
  return {
    enabled:
      typeof source.enabled === "boolean" ? source.enabled : DEFAULT_PET_UI_SKIN.enabled,
    preset,
    bgColor: normalizeHex(source.bgColor, base.bgColor),
    borderColor: normalizeHex(source.borderColor, base.borderColor),
    textColor: normalizeHex(source.textColor, base.textColor),
    nameColor: normalizeHex(source.nameColor, base.nameColor),
    radius: Math.round(numField(source.radius, base.radius, RADIUS_MIN, RADIUS_MAX)),
    blur: Math.round(numField(source.blur, base.blur, BLUR_MIN, BLUR_MAX)),
    opacity: round2(numField(source.opacity, base.opacity, OPACITY_MIN, OPACITY_MAX)),
    customCss:
      typeof source.customCss === "string" ? source.customCss.slice(0, CUSTOM_CSS_MAX) : "",
    tapReactionEnabled:
      typeof source.tapReactionEnabled === "boolean"
        ? source.tapReactionEnabled
        : DEFAULT_PET_UI_SKIN.tapReactionEnabled,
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

function SkinColorField({
  label,
  value,
  onChange,
}: {
  label: string;
  value: string;
  onChange: (next: string) => void;
}) {
  return (
    <label className="lunac-pet-skin-color">
      <span className="lunac-pet-skin-color__label">{label}</span>
      <input
        className="lunac-pet-skin-color__input"
        type="color"
        aria-label={label}
        value={value}
        onChange={(event) => onChange(normalizeHex(event.target.value, value))}
      />
      <span className="lunac-pet-skin-color__hex">{value}</span>
    </label>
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
  const [cssOpen, setCssOpen] = useState(false);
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

  /** 点选预设卡片：一键切换并开启自定义（否则选了也看不到效果）。 */
  const applyPreset = (preset: PetUiSkinPreset) => patch({ ...presetPatch(preset), enabled: true });

  /** 恢复当前预设：只把 7 个参数退回预设值，customCss / 总开关保持不动。 */
  const restorePreset = () => patch(presetPatch(findPreset(skin.preset)));

  const activePreset = findPreset(skin.preset);
  const activePresetLabel = loading ? "读取配置中…" : activePreset.label;

  /** 预览容器上的 CSS 变量：未开启自定义时不挂，回落到控制台默认暗夜磨砂。 */
  const previewVars = useMemo(() => {
    if (!skin.enabled) {
      return undefined;
    }
    return {
      ["--lunac-pet-pv-surface" as string]: hexToRgba(skin.bgColor, skin.opacity),
      ["--lunac-pet-pv-border" as string]: skin.borderColor,
      ["--lunac-pet-pv-line" as string]: hexToRgba(skin.borderColor, 0.45),
      ["--lunac-pet-pv-ink" as string]: skin.textColor,
      ["--lunac-pet-pv-name" as string]: skin.nameColor,
      ["--lunac-pet-pv-radius" as string]: `${Math.round(skin.radius)}px`,
      ["--lunac-pet-pv-blur" as string]: `${Math.round(skin.blur)}px`,
    };
  }, [
    skin.enabled,
    skin.bgColor,
    skin.borderColor,
    skin.textColor,
    skin.nameColor,
    skin.radius,
    skin.blur,
    skin.opacity,
  ]);

  /** 预览里局部生效的自定义 CSS：去掉会撑破 `<style>` 的片段，其余原样注入。 */
  const previewCss = useMemo(() => {
    if (!skin.enabled) {
      return "";
    }
    return skin.customCss
      .replace(/<\/\s*style/gi, "")
      .replace(/@import[^;]*;?/gi, "")
      .trim();
  }, [skin.enabled, skin.customCss]);

  return (
    <div
      className="lunac-pet-skin-pane"
      data-testid="ui-skin-pane"
      data-preset={skin.preset}
      data-enabled={skin.enabled ? "true" : "false"}
    >
      <div className="lunac-pet-skin-pane__bar">
        <SkinSwitch
          on={skin.enabled}
          label="开启自定义对话框样式"
          onChange={(enabled) => patch({ enabled })}
        />
        <button
          type="button"
          className="lunac-pet-btn lunac-pet-btn--mini"
          onClick={restorePreset}
        >
          恢复当前预设
        </button>
        {error ? (
          <span className="lunac-pet-note" data-error="true">
            {error}
          </span>
        ) : null}
      </div>

      <div className="lunac-pet-skin-pane__grid">
        <div className="lunac-pet-skin-pane__col">
          <div className="lunac-pet-card">
            <div className="lunac-pet-card__head">
              <h3 className="lunac-pet-card__title">皮肤预设</h3>
              <span className="lunac-pet-note">{activePresetLabel}</span>
            </div>

            <div className="lunac-pet-skin-presets" role="group" aria-label="皮肤预设">
              {PET_UI_SKIN_PRESETS.map((item) => {
                const on = skin.preset === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    className="lunac-pet-skin-preset"
                    aria-pressed={on}
                    data-on={on ? "true" : "false"}
                    onClick={() => applyPreset(item)}
                  >
                    <span
                      className="lunac-pet-skin-preset__swatch"
                      aria-hidden="true"
                      style={{ background: item.bgColor, borderColor: item.borderColor }}
                    >
                      <span
                        className="lunac-pet-skin-preset__dot"
                        style={{ background: item.nameColor }}
                      />
                      <span
                        className="lunac-pet-skin-preset__dot"
                        style={{ background: item.textColor }}
                      />
                    </span>
                    <span className="lunac-pet-skin-preset__name">{item.label}</span>
                  </button>
                );
              })}
            </div>

            <div className="lunac-pet-skin-colors">
              <SkinColorField
                label="底色"
                value={skin.bgColor}
                onChange={(bgColor) => patch({ bgColor })}
              />
              <SkinColorField
                label="边框色"
                value={skin.borderColor}
                onChange={(borderColor) => patch({ borderColor })}
              />
              <SkinColorField
                label="名牌色"
                value={skin.nameColor}
                onChange={(nameColor) => patch({ nameColor })}
              />
              <SkinColorField
                label="正文色"
                value={skin.textColor}
                onChange={(textColor) => patch({ textColor })}
              />
            </div>

            <div className="lunac-pet-skin-sliders">
              <SkinSlider
                label="圆角"
                value={skin.radius}
                min={RADIUS_MIN}
                max={RADIUS_MAX}
                step={1}
                digits={0}
                onChange={(radius) => patch({ radius: Math.round(radius) })}
              />
              <SkinSlider
                label="毛玻璃"
                value={skin.blur}
                min={BLUR_MIN}
                max={BLUR_MAX}
                step={1}
                digits={0}
                onChange={(blur) => patch({ blur: Math.round(blur) })}
              />
              <SkinSlider
                label="不透明度"
                value={skin.opacity}
                min={OPACITY_MIN}
                max={OPACITY_MAX}
                step={0.01}
                digits={2}
                onChange={(opacity) => patch({ opacity: round2(opacity) })}
              />
            </div>

            <div className="lunac-pet-skin-adv">
              <div className="lunac-pet-skin-adv__bar">
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--mini lunac-pet-btn--ghost"
                  aria-expanded={cssOpen}
                  onClick={() => setCssOpen((open) => !open)}
                >
                  高级自定义 CSS
                </button>
                {cssOpen ? (
                  <button
                    type="button"
                    className="lunac-pet-btn lunac-pet-btn--mini"
                    disabled={!skin.customCss}
                    onClick={() => patch({ customCss: "" })}
                  >
                    清空
                  </button>
                ) : null}
              </div>
              {cssOpen ? (
                <textarea
                  className="lunac-pet-skin-css"
                  aria-label="高级自定义 CSS"
                  spellCheck={false}
                  placeholder="#galBox { ... }"
                  value={skin.customCss}
                  onChange={(event) => patch({ customCss: event.target.value })}
                />
              ) : null}
            </div>
          </div>
        </div>

        <div className="lunac-pet-skin-pane__col">
          <div className="lunac-pet-card">
            <div className="lunac-pet-card__head">
              <h3 className="lunac-pet-card__title">实时预览</h3>
              <span className="lunac-pet-note">
                {skin.enabled ? activePresetLabel : "默认样式"}
              </span>
            </div>
            <div className="lunac-pet-skin-stage">
              <div
                className="lunac-pet-skin-preview"
                data-enabled={skin.enabled ? "true" : "false"}
                style={previewVars}
              >
                <div className="lunac-pet-pv__box" id="galBox">
                  <span className="lunac-pet-pv__name">绯华（狐仙母亲）</span>
                  <span className="lunac-pet-pv__text">忙你的，我安静陪着。</span>
                  <div className="lunac-pet-pv__actions">
                    <span className="lunac-pet-pv__btn">回复</span>
                    <span className="lunac-pet-pv__btn">×</span>
                  </div>
                  <div className="lunac-pet-pv__chatbar" id="chatbar">
                    <span className="lunac-pet-pv__placeholder">和桌宠说点什么…</span>
                    <span className="lunac-pet-pv__send">发送</span>
                  </div>
                </div>
                {previewCss ? <style>{previewCss}</style> : null}
              </div>
            </div>
            <p className="lunac-pet-note">改动自动保存并同步到桌宠显示窗。</p>
          </div>
        </div>
      </div>
    </div>
  );
}
