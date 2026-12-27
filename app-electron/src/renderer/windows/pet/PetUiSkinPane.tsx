/**
 * 桌宠控制台「外观」页签（Pet V4 切片 C）。
 *
 * 左侧参数配置、右侧实时 Galgame 对话框 + 输入框预览（所见即所得）：
 *  - 开关自定义 UI 皮肤（`enabled`）；
 *  - 选本地 PNG / WebP 皮肤框图（`frameImage`，兼容 `E:\Live2dbase\单独模型+UI\UI\ui狐狸 1.png`
 *    这类透明装饰框），图片走 daemon 的 `/api/pet/ui-skin/asset?path=...` 实时加载；
 *  - 九宫格切片（`sliceTop/Right/Bottom/Left`）、不透明度（`opacity`）、内边距（`paddingX/Y`）；
 *  - 「点击模型部位参数反应」开关（`tapReactionEnabled`）与反应力度（`tapStrength`）；
 *  - 「保存并应用」= `POST /api/pet/ui-skin` + 通知桌宠显示窗刷新皮肤。
 *
 * 颜色一律用 `styles/pet.css` 的 `--lunac-pet-*` 变量，不写死 hex；无原生 `<select>`、无 Emoji。
 */

import { useEffect, useMemo, useState, type CSSProperties } from "react";

import { daemonGetJson, daemonPostJson, loadDaemonPickerEntries } from "../../api/daemonBridge";
import { FilePickerModal } from "../chat/FilePickerModal";

/** `config/pet/ui-skin.json` 的渲染层副本（只含本页签编辑的字段）。 */
export interface PetUiSkin {
  enabled: boolean;
  frameImage: string;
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

/** 显示窗里 `#galBox` 的名字牌 / 输入框数量：预览只读这些字段，其余字段原样保留。 */
interface UiSkinBridge {
  getDaemon?: () => Promise<{ port?: number; token?: string; url?: string } | null>;
  dispatchPetMessage?: (message: { type: string; id?: string; text?: string }) => Promise<boolean>;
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
    sliceTop: Math.round(numField(source.sliceTop, DEFAULT_PET_UI_SKIN.sliceTop, 0, 240)),
    sliceRight: Math.round(numField(source.sliceRight, DEFAULT_PET_UI_SKIN.sliceRight, 0, 240)),
    sliceBottom: Math.round(numField(source.sliceBottom, DEFAULT_PET_UI_SKIN.sliceBottom, 0, 240)),
    sliceLeft: Math.round(numField(source.sliceLeft, DEFAULT_PET_UI_SKIN.sliceLeft, 0, 240)),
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

/**
 * 皮肤图的原图地址：`/api/pet/ui-skin/asset?path=...`。
 *
 * 图片是 CSS `url(...)` / `<img src>` 取的，带不上 `Authorization` 头，所以按
 * daemon 支持的 `?token=` 方式带上回环令牌（与 `petChatUrl` 同口径）。
 */
export async function petUiSkinAssetUrl(path: string): Promise<string> {
  const raw = path.trim();
  if (!raw) {
    return "";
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
        const token =
          typeof handshake.token === "string" && handshake.token
            ? `&token=${encodeURIComponent(handshake.token)}`
            : "";
        return `${base}/api/pet/ui-skin/asset?${query}${token}`;
      }
    } catch {
      // 退回相对地址：开发态浏览器标签没有 preload 桥。
    }
  }
  return `/api/pet/ui-skin/asset?${query}`;
}

/**
 * 皮肤框的九宫格样式（预览与显示窗同一套写法）。
 *
 * 四个切片都是 0 时 border-image 没东西可切，退回整图拉伸的 `background-image`。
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
  if (top + right + bottom + left <= 0) {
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

export interface PetUiSkinPaneProps {
  /** 轻提示（保存成功 / 失败），接在控制台现有的 `flash` 上。 */
  onNotice?: (text: string, isError?: boolean) => void;
}

export function PetUiSkinPane({ onNotice }: PetUiSkinPaneProps) {
  const [skin, setSkin] = useState<PetUiSkin>(DEFAULT_PET_UI_SKIN);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [assetUrl, setAssetUrl] = useState("");
  const [pickerOpen, setPickerOpen] = useState(false);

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

  // 框图路径一变就重新解析一次预览地址（实时预览，不必等保存）。
  const framePath = skin.frameImage;
  useEffect(() => {
    let cancelled = false;
    const raw = framePath.trim();
    if (!raw) {
      setAssetUrl("");
      return;
    }
    void petUiSkinAssetUrl(raw)
      .then((url) => {
        if (!cancelled) {
          setAssetUrl(url);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setAssetUrl("");
        }
      });
    return () => {
      cancelled = true;
    };
  }, [framePath]);

  const patch = (next: Partial<PetUiSkin>) => {
    setSkin((current) => ({ ...current, ...next }));
  };

  const frameStyle = useMemo(
    () => (skin.enabled && assetUrl ? petUiSkinFrameStyle(skin, assetUrl) : {}),
    [skin, assetUrl],
  );

  const save = async () => {
    setSaving(true);
    setError("");
    try {
      const next = await savePetUiSkin(skin);
      setSkin(next);
      const dispatched = await (uiSkinBridge()?.dispatchPetMessage?.({ type: "ui-skin" }) ??
        Promise.resolve(false)).catch(() => false);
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
              placeholder="本地 PNG / WebP 皮肤框，如 ui狐狸 1.png"
              spellCheck={false}
              value={skin.frameImage}
              onChange={(event) => patch({ frameImage: event.target.value })}
            />
            <button
              type="button"
              className="lunac-pet-btn"
              onClick={() => setPickerOpen(true)}
            >
              浏览
            </button>
          </div>
          <p className="lunac-pet-note">
            透明装饰框（中间留空）可直接铺在对话框上，九宫格切片按上面的像素值拉伸。
          </p>
          {error ? (
            <p className="lunac-pet-note" data-error="true">
              {error}
            </p>
          ) : null}
        </div>

        <div className="lunac-pet-card">
          <div className="lunac-pet-card__head">
            <h3 className="lunac-pet-card__title">九宫格切片与排版</h3>
          </div>
          <SkinSlider
            label="上切片"
            value={skin.sliceTop}
            min={0}
            max={240}
            step={1}
            digits={0}
            onChange={(sliceTop) => patch({ sliceTop })}
          />
          <SkinSlider
            label="右切片"
            value={skin.sliceRight}
            min={0}
            max={240}
            step={1}
            digits={0}
            onChange={(sliceRight) => patch({ sliceRight })}
          />
          <SkinSlider
            label="下切片"
            value={skin.sliceBottom}
            min={0}
            max={240}
            step={1}
            digits={0}
            onChange={(sliceBottom) => patch({ sliceBottom })}
          />
          <SkinSlider
            label="左切片"
            value={skin.sliceLeft}
            min={0}
            max={240}
            step={1}
            digits={0}
            onChange={(sliceLeft) => patch({ sliceLeft })}
          />
          <SkinSlider
            label="不透明度"
            value={skin.opacity}
            min={0}
            max={1}
            step={0.01}
            digits={2}
            onChange={(opacity) => patch({ opacity })}
          />
          <SkinSlider
            label="横向内边距"
            value={skin.paddingX}
            min={0}
            max={80}
            step={1}
            digits={0}
            onChange={(paddingX) => patch({ paddingX })}
          />
          <SkinSlider
            label="纵向内边距"
            value={skin.paddingY}
            min={0}
            max={80}
            step={1}
            digits={0}
            onChange={(paddingY) => patch({ paddingY })}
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
          <p className="lunac-pet-note">
            头顶摸头、脸颊、胸前、双肩发饰、下半身五个热区：点击后按弹簧阻尼把脉冲叠加到
            角度 / 笑脸 / 脸颊 / 眉毛 / 张口等参数，约 300 至 900 毫秒平滑回正。
          </p>
        </div>

        <div className="lunac-pet-skin__actions">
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
                夜色刚好，要不要一起说说话？拖一拖上面的滑杆，这里的对话框会立刻变样。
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
            patch({ frameImage: picked });
          }
        }}
      />
    </div>
  );
}
