/**
 * Appearance pane (EM-16): theme overrides with a WCAG >= 4.5:1 guard, a live
 * mini preview, background image picker and one-click reset.
 */

import { useRef, useState, type ChangeEvent } from "react";

import {
  readMascotMode,
  writeMascotMode,
  type MascotMode,
} from "../launcher/CatMascot";
import {
  resolveTheme,
  themeStore,
  type ThemeOverrides,
  type ThemeTokens,
} from "../../stores/themeStore";
import { contrastRatio } from "../../utils/contrast";

export interface AppearancePaneProps {
  initialOverrides?: ThemeOverrides;
  backgroundImage?: string | null;
  onPickBackground?: () => void;
  onClearBackground?: () => void;
  onChange?: (tokens: ThemeTokens, adjusted: string[]) => void;
  onReset?: () => void;
}

const COLOR_FIELDS: Array<{ key: keyof ThemeTokens; label: string }> = [
  { key: "background", label: "窗口底色" },
  { key: "surface", label: "正文底色" },
  { key: "surfaceRaised", label: "抬起面" },
  { key: "accent", label: "主色" },
  { key: "text", label: "正文文字" },
];

export function AppearancePane({
  initialOverrides = {},
  backgroundImage = null,
  onPickBackground,
  onClearBackground,
  onChange,
  onReset,
}: AppearancePaneProps) {
  const [overrides, setOverrides] = useState<ThemeOverrides>(initialOverrides);
  const [image, setImage] = useState(backgroundImage ?? themeStore.backgroundImage);
  const [mascotMode, setMascotMode] = useState<MascotMode>(() => readMascotMode());
  const backgroundInput = useRef<HTMLInputElement>(null);
  const resolved = resolveTheme(overrides);

  const pickBackground = () => {
    if (onPickBackground) {
      onPickBackground();
      return;
    }
    backgroundInput.current?.click();
  };

  const readBackgroundFile = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) {
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result !== "string") {
        return;
      }
      setImage(reader.result);
      themeStore.setBackgroundImage(reader.result);
    };
    reader.readAsDataURL(file);
  };

  const update = (key: keyof ThemeTokens, value: string) => {
    if (!/^#[0-9a-f]{6}$/i.test(value.trim())) {
      return;
    }
    const next = { ...overrides, [key]: value.trim().toLowerCase() };
    setOverrides(next);
    const result = resolveTheme(next);
    onChange?.(result.tokens, result.adjusted);
  };

  const reset = () => {
    setOverrides({});
    setImage(null);
    themeStore.setBackgroundImage(null);
    const result = resolveTheme({});
    onChange?.(result.tokens, []);
    onReset?.();
  };

  return (
    <section className="lunac-appearance-pane" aria-label="风格">
      <header className="lunac-settings-pane__head">
        <h2>风格</h2>
        <span className="lunac-settings-pane__spacer" />
        <button type="button" className="lunac-settings-button" onClick={reset}>
          恢复默认主题
        </button>
      </header>

      <div className="lunac-settings-pane__body">
        <section className="lunac-settings-section">
          <h3>背景图</h3>
          <div className="lunac-appearance-pane__background">
            {image ? (
              <img src={image} alt="背景预览" data-testid="appearance-background" />
            ) : (
              <span className="lunac-appearance-pane__no-background">未选择背景图</span>
            )}
            <span className="lunac-settings-pane__spacer" />
            <input
              ref={backgroundInput}
              type="file"
              accept="image/*"
              aria-label="选择背景图片文件"
              hidden
              onChange={readBackgroundFile}
            />
            <button
              type="button"
              className="lunac-settings-button"
              onClick={pickBackground}
            >
              选择图片
            </button>
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!image}
              onClick={() => {
                setImage(null);
                themeStore.setBackgroundImage(null);
                onClearBackground?.();
              }}
            >
              清除
            </button>
          </div>
        </section>

        <section className="lunac-settings-section">
          <h3>自定义颜色</h3>
          <div className="lunac-appearance-pane__colors">
            {COLOR_FIELDS.map((field) => (
              <label key={field.key} className="lunac-appearance-pane__color">
                <span>{field.label}</span>
                <input
                  type="color"
                  aria-label={`${field.label}颜色`}
                  value={resolved.tokens[field.key]}
                  onChange={(event) => update(field.key, event.target.value)}
                />
                <input
                  className="lunac-appearance-pane__hex"
                  aria-label={`${field.label}色值`}
                  defaultValue={resolved.tokens[field.key]}
                  onBlur={(event) => update(field.key, event.target.value)}
                />
              </label>
            ))}
          </div>
          {resolved.adjusted.length > 0 ? (
            <p className="lunac-appearance-pane__guard" data-testid="contrast-guard-note">
              已自动调整 {resolved.adjusted.join(" / ")} 以满足 4.5:1 对比度
            </p>
          ) : null}
          <p className="lunac-appearance-pane__contrast">
            正文对比度 {contrastRatio(resolved.tokens.text, resolved.tokens.surface).toFixed(2)}:1
          </p>
        </section>

        <section className="lunac-settings-section">
          <h3>实时预览</h3>
          <div
            className="lunac-appearance-pane__preview"
            data-testid="appearance-preview"
            style={{
              background: resolved.tokens.background,
              color: resolved.tokens.text,
              borderColor: resolved.tokens.border,
            }}
          >
            <div
              className="lunac-appearance-pane__preview-nav"
              style={{ background: resolved.tokens.surfaceNav }}
            >
              导航
            </div>
            <div
              className="lunac-appearance-pane__preview-surface"
              style={{ background: resolved.tokens.surface }}
            >
              正文内容
            </div>
            <div
              className="lunac-appearance-pane__preview-raised"
              style={{ background: resolved.tokens.surfaceRaised, color: resolved.tokens.text }}
            >
              抬起的输入卡
            </div>
            <span className="lunac-appearance-pane__preview-accent" style={{ color: resolved.tokens.accent }}>
              强调链接
            </span>
          </div>
        </section>

        <section className="lunac-settings-group" aria-label="搜索栏挂件">
          <div className="lunac-settings-group__title">搜索栏像素挂件</div>
          <div className="lunac-settings-chips" role="radiogroup" aria-label="搜索栏挂件形态">
            {(
              [
                { id: "off", label: "关闭" },
                { id: "cat", label: "黑猫形态" },
                { id: "neko-girl", label: "黑猫少女" },
              ] as const
            ).map((opt) => (
              <button
                key={opt.id}
                type="button"
                role="radio"
                aria-checked={mascotMode === opt.id}
                className="lunac-settings-chip"
                data-active={mascotMode === opt.id ? "true" : "false"}
                onClick={() => {
                  setMascotMode(opt.id);
                  writeMascotMode(opt.id);
                }}
              >
                {opt.label}
              </button>
            ))}
          </div>
          <div className="lunac-settings-hint">
            黑猫与黑猫少女共用 8 状态习性动画引擎，窗口隐藏时自动停帧（0% GPU）。
          </div>
        </section>
      </div>
    </section>
  );
}
