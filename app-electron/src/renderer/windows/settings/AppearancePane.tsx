/**
 * Appearance pane (EM-16): the standalone theme editor's two-column layout
 * embedded straight into 「设置 → 风格」.
 *
 * Left column is the live immersive preview of the three surfaces that carry the
 * backdrop (launcher results / Music / AI chat); right column holds the
 * background picture, frosted-glass blur, backdrop opacity, the five semantic
 * colour cards and the pixel-mascot switch.
 */

import { useEffect, useRef, useState, type ChangeEvent } from "react";

import { ThemedBackdrop, useBackdropSettings } from "../../components/ThemedBackdrop";
import {
  readMascotMode,
  writeMascotMode,
  type MascotMode,
} from "../launcher/CatMascot";
import {
  BACKGROUND_BLUR_DEFAULT,
  BACKGROUND_BLUR_MAX,
  BACKGROUND_BLUR_MIN,
  BACKGROUND_OPACITY_DEFAULT,
  BACKGROUND_OPACITY_MAX,
  BACKGROUND_OPACITY_MIN,
  LAUNCHER_HEIGHT_MAX,
  LAUNCHER_HEIGHT_MIN,
  LAUNCHER_WIDTH_MAX,
  LAUNCHER_WIDTH_MIN,
  clampLauncherHeight,
  clampLauncherWidth,
  resolveTheme,
  themeStore,
  type ThemeOverrides,
  type ThemeTokens,
} from "../../stores/themeStore";
import { contrastRatio } from "../../utils/contrast";

export type PreviewScene = "launcher" | "music" | "chat";

export const PREVIEW_SCENES: Array<{ id: PreviewScene; label: string }> = [
  { id: "launcher", label: "主搜索结果区" },
  { id: "music", label: "音乐插件" },
  { id: "chat", label: "AI 插件" },
];

export interface AppearancePaneProps {
  initialOverrides?: ThemeOverrides;
  backgroundImage?: string | null;
  initialScene?: PreviewScene;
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

const HEX_PATTERN = /^#[0-9a-f]{6}$/i;

export function AppearancePane({
  initialOverrides = {},
  backgroundImage = null,
  initialScene = "launcher",
  onChange,
  onReset,
}: AppearancePaneProps) {
  const seed = useRef<ThemeOverrides>(initialOverrides);
  const [overrides, setOverrides] = useState<ThemeOverrides>(() => ({
    ...themeStore.customOverrides,
    ...initialOverrides,
  }));
  const [scene, setScene] = useState<PreviewScene>(initialScene);
  const [localImage, setLocalImage] = useState<string | null>(backgroundImage);
  const [mascotMode, setMascotMode] = useState<MascotMode>(() => readMascotMode());
  // 数字化「界面大小」：输入框只改草稿，点「保存」才写回 themeStore 并生效。
  const [draftWidth, setDraftWidth] = useState(() => String(themeStore.launcherSize.width));
  const [draftHeight, setDraftHeight] = useState(() => String(themeStore.launcherSize.height));
  const [sizeSaved, setSizeSaved] = useState(false);
  const background = useBackdropSettings();
  const fileInput = useRef<HTMLInputElement>(null);
  const resolved = resolveTheme(overrides);
  const tokens = resolved.tokens;
  const image = localImage ?? background.image;
  const hasImage = Boolean(image);

  // Adopt what another window already saved, keeping the prop seed as baseline.
  useEffect(() => {
    const sync = () => {
      setOverrides({ ...seed.current, ...themeStore.customOverrides });
      const size = themeStore.launcherSize;
      setDraftWidth(String(size.width));
      setDraftHeight(String(size.height));
    };
    return themeStore.subscribe(sync);
  }, []);

  const saveLauncherSize = () => {
    const width = clampLauncherWidth(Number(draftWidth));
    const height = clampLauncherHeight(Number(draftHeight));
    themeStore.setLauncherSize({ width, height });
    setDraftWidth(String(width));
    setDraftHeight(String(height));
    setSizeSaved(true);
  };

  const pickBackground = () => fileInput.current?.click();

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
      setLocalImage(reader.result);
      themeStore.setBackgroundImage(reader.result);
    };
    reader.readAsDataURL(file);
  };

  const clearBackground = () => {
    setLocalImage(null);
    themeStore.setBackgroundImage(null);
  };

  const update = (key: keyof ThemeTokens, value: string) => {
    const next = value.trim().toLowerCase();
    if (!HEX_PATTERN.test(next)) {
      return;
    }
    // A settled edit supersedes anything the drag path is still holding back.
    themeStore.flushOverrides();
    const patch = { ...overrides, [key]: next };
    setOverrides(patch);
    const stored: ThemeOverrides = {};
    stored[key] = next;
    themeStore.setOverrides(stored);
    const result = resolveTheme(patch);
    onChange?.(result.tokens, result.adjusted);
  };

  /** Native `<input type="color">` fires 60+ `change` events a second while the
   *  picker is dragged: paint the preview every frame, but hold the `localStorage`
   *  write back to the store's debounce so the other windows are not woken per
   *  pixel. `onBlur` / `onPointerUp` settles it. */
  const preview = (key: keyof ThemeTokens, value: string) => {
    const next = value.trim().toLowerCase();
    if (!HEX_PATTERN.test(next)) {
      return;
    }
    const patch = { ...overrides, [key]: next };
    const stored: ThemeOverrides = {};
    stored[key] = next;
    themeStore.previewOverrides(stored);
    setOverrides(patch);
    const result = resolveTheme(patch);
    onChange?.(result.tokens, result.adjusted);
  };

  const settle = () => {
    themeStore.flushOverrides();
    themeStore.flushBackgroundSettings();
  };

  const resetToken = (key: keyof ThemeTokens) => {
    themeStore.flushOverrides();
    themeStore.resetToken(key);
    const next: ThemeOverrides = { ...seed.current };
    delete next[key];
    setOverrides(next);
    const result = resolveTheme(next);
    onChange?.(result.tokens, result.adjusted);
  };

  const resetAll = () => {
    themeStore.discardPendingEdits();
    themeStore.reset();
    themeStore.setBackgroundImage(null);
    themeStore.setBackgroundBlur(BACKGROUND_BLUR_DEFAULT);
    themeStore.setBackgroundOpacity(BACKGROUND_OPACITY_DEFAULT);
    setLocalImage(null);
    setOverrides({});
    const result = resolveTheme({});
    onChange?.(result.tokens, []);
    onReset?.();
  };

  return (
    <section className="lunac-appearance-pane" aria-label="风格">
      <div className="lunac-theme-editor__body">
        <section className="lunac-theme-editor__left" aria-label="实时沉浸预览">
          <div className="lunac-theme-editor__scenes" role="tablist" aria-label="预览场景">
            {PREVIEW_SCENES.map((entry) => (
              <button
                key={entry.id}
                type="button"
                role="tab"
                aria-selected={scene === entry.id}
                className="lunac-theme-editor__scene"
                data-active={scene === entry.id ? "true" : "false"}
                onClick={() => setScene(entry.id)}
              >
                {entry.label}
              </button>
            ))}
          </div>

          <div
            className="lunac-theme-editor__canvas"
            data-testid="appearance-preview"
            data-scene={scene}
            style={{
              background: tokens.background,
              color: tokens.text,
              borderColor: tokens.border,
            }}
          >
            <ThemedBackdrop className="lunac-themed-backdrop--preview" scope="preview" />
            <div className="lunac-theme-editor__stage">
              {scene === "launcher" ? (
                <LauncherScene tokens={tokens} />
              ) : scene === "music" ? (
                <MusicScene tokens={tokens} />
              ) : (
                <ChatScene tokens={tokens} />
              )}
            </div>
          </div>

          <p className="lunac-theme-editor__hint">
            {hasImage
              ? `毛玻璃 ${background.blur}px · 透明度 ${Math.round(background.opacity * 100)}%`
              : "未选择背景图"}
          </p>
        </section>

        <section className="lunac-theme-editor__right" aria-label="外观控制">
          <div className="lunac-theme-editor__scroll">
            <section className="lunac-settings-section">
              <h3>背景图</h3>
              <div className="lunac-theme-editor__background">
                {image ? (
                  <img
                    className="lunac-theme-editor__thumb"
                    src={image}
                    alt="背景图缩略预览"
                    data-testid="appearance-background"
                  />
                ) : (
                  <span className="lunac-theme-editor__no-image">未选择背景图</span>
                )}
                <span className="lunac-settings-pane__spacer" />
                <input
                  ref={fileInput}
                  type="file"
                  accept="image/*"
                  aria-label="选择背景图片文件"
                  hidden
                  onChange={readBackgroundFile}
                />
                <button type="button" className="lunac-settings-button" onClick={pickBackground}>
                  选择图片
                </button>
                <button
                  type="button"
                  className="lunac-settings-button"
                  disabled={!hasImage}
                  onClick={clearBackground}
                >
                  清除
                </button>
              </div>
            </section>

            <section className="lunac-settings-section">
              <h3>毛玻璃强度</h3>
              <label className="lunac-theme-editor__slider">
                <span>模糊半径</span>
                <input
                  type="range"
                  aria-label="毛玻璃强度"
                  min={BACKGROUND_BLUR_MIN}
                  max={BACKGROUND_BLUR_MAX}
                  step={1}
                  value={background.blur}
                  onChange={(event) =>
                    themeStore.previewBackgroundBlur(Number(event.target.value))
                  }
                  onPointerUp={settle}
                  onBlur={settle}
                />
                <span className="lunac-theme-editor__value">{background.blur}px</span>
              </label>
            </section>

            <section className="lunac-settings-section">
              <h3>背景透明度</h3>
              <label className="lunac-theme-editor__slider">
                <span>不透明度</span>
                <input
                  type="range"
                  aria-label="背景透明度"
                  min={BACKGROUND_OPACITY_MIN * 100}
                  max={BACKGROUND_OPACITY_MAX * 100}
                  step={1}
                  value={Math.round(background.opacity * 100)}
                  onChange={(event) =>
                    themeStore.previewBackgroundOpacity(Number(event.target.value) / 100)
                  }
                  onPointerUp={settle}
                  onBlur={settle}
                />
                <span className="lunac-theme-editor__value">
                  {Math.round(background.opacity * 100)}%
                </span>
              </label>
            </section>

            <section className="lunac-settings-section" aria-label="界面大小">
              <h3>界面大小</h3>
              <div className="lunac-appearance-pane__size">
                <label className="lunac-appearance-pane__size-field">
                  <span>宽度</span>
                  <input
                    type="number"
                    aria-label="主搜索窗宽度"
                    min={LAUNCHER_WIDTH_MIN}
                    max={LAUNCHER_WIDTH_MAX}
                    step={10}
                    value={draftWidth}
                    onChange={(event) => {
                      setDraftWidth(event.target.value);
                      setSizeSaved(false);
                    }}
                  />
                  <span className="lunac-appearance-pane__size-unit">px</span>
                </label>
                <label className="lunac-appearance-pane__size-field">
                  <span>高度</span>
                  <input
                    type="number"
                    aria-label="主搜索窗高度"
                    min={LAUNCHER_HEIGHT_MIN}
                    max={LAUNCHER_HEIGHT_MAX}
                    step={10}
                    value={draftHeight}
                    onChange={(event) => {
                      setDraftHeight(event.target.value);
                      setSizeSaved(false);
                    }}
                  />
                  <span className="lunac-appearance-pane__size-unit">px</span>
                </label>
                <button
                  type="button"
                  className="lunac-settings-button"
                  onClick={saveLauncherSize}
                >
                  保存
                </button>
              </div>
              <p className="lunac-appearance-pane__size-note" data-testid="launcher-size-note">
                {sizeSaved
                  ? `已保存 · ${draftWidth} × ${draftHeight}px，主搜索窗已按此尺寸显示`
                  : `当前生效 ${themeStore.launcherSize.width} × ${themeStore.launcherSize.height}px，改完点「保存」才生效`}
              </p>
            </section>

            <section className="lunac-settings-section">
              <h3>自定义颜色</h3>
              <div className="lunac-appearance-pane__colors">
                {COLOR_FIELDS.map((field) => (
                  <div key={field.key} className="lunac-appearance-pane__color">
                    <span className="lunac-appearance-pane__color-label">{field.label}</span>
                    <span className="lunac-appearance-pane__color-card">
                      <input
                        type="color"
                        aria-label={`${field.label}颜色`}
                        value={tokens[field.key]}
                        onChange={(event) => preview(field.key, event.target.value)}
                        onBlur={settle}
                        onPointerUp={settle}
                      />
                      <input
                        className="lunac-appearance-pane__hex"
                        aria-label={`${field.label}色值`}
                        defaultValue={tokens[field.key]}
                        key={tokens[field.key]}
                        onBlur={(event) => update(field.key, event.target.value)}
                      />
                      <button
                        type="button"
                        className="lunac-appearance-pane__color-reset"
                        aria-label={`重置${field.label}`}
                        title="重置"
                        onClick={() => resetToken(field.key)}
                      >
                        <svg
                          width="12"
                          height="12"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="2"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                          aria-hidden="true"
                        >
                          <path d="M4 12a8 8 0 1 1 3 6.2" />
                          <path d="M4 19v-5h5" />
                        </svg>
                      </button>
                    </span>
                  </div>
                ))}
              </div>
              {resolved.adjusted.length > 0 ? (
                <p className="lunac-appearance-pane__guard" data-testid="contrast-guard-note">
                  已自动调整 {resolved.adjusted.join(" / ")}
                </p>
              ) : null}
              <p className="lunac-appearance-pane__contrast">
                正文对比度 {contrastRatio(tokens.text, tokens.surface).toFixed(2)}:1
              </p>
            </section>

            <section className="lunac-settings-section" aria-label="搜索栏挂件">
              <h3>搜索栏像素挂件</h3>
              <div className="lunac-settings-chips" role="radiogroup" aria-label="搜索栏挂件形态">
                {(
                  [
                    { id: "off", label: "关闭" },
                    { id: "cat", label: "黑猫" },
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
            </section>
          </div>

          <footer className="lunac-theme-editor__footer">
            <button type="button" className="lunac-settings-button" onClick={resetAll}>
              恢复默认主题
            </button>
          </footer>
        </section>
      </div>
    </section>
  );
}

function LauncherScene({ tokens }: { tokens: ThemeTokens }) {
  return (
    <div className="lunac-theme-editor__scene-launcher">
      <div className="lunac-theme-editor__searchbar" style={{ background: tokens.surfaceRaised }}>
        <span style={{ color: tokens.textMuted }}>搜索应用、文件与插件</span>
      </div>
      <ul className="lunac-theme-editor__results">
        {["终端", "工作区文件", "音乐插件"].map((label, index) => (
          <li
            key={label}
            className="lunac-theme-editor__result-row"
            data-selected={index === 0 ? "true" : "false"}
            style={{ color: tokens.text }}
          >
            <span className="lunac-theme-editor__badge" style={{ color: tokens.accent }}>
              {index === 0 ? "A" : index === 1 ? "F" : "P"}
            </span>
            <span>{label}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

function MusicScene({ tokens }: { tokens: ThemeTokens }) {
  return (
    <div className="lunac-theme-editor__scene-music">
      <div className="lunac-theme-editor__vinyl" style={{ background: tokens.surfaceRaised }}>
        <span style={{ color: tokens.accent }}>LUNAC</span>
      </div>
      <div className="lunac-theme-editor__liner" style={{ background: tokens.surface }}>
        <div className="lunac-theme-editor__liner-title" style={{ color: tokens.text }}>
          当前播放
        </div>
        <div className="lunac-theme-editor__liner-row" style={{ color: tokens.textMuted }}>
          01 · 示例曲目
        </div>
        <div className="lunac-theme-editor__liner-row" style={{ color: tokens.textMuted }}>
          02 · 下一首
        </div>
        <div className="lunac-theme-editor__playbar" style={{ background: tokens.surfaceRaised }}>
          <span style={{ color: tokens.accent }}>播放</span>
        </div>
      </div>
    </div>
  );
}

function ChatScene({ tokens }: { tokens: ThemeTokens }) {
  return (
    <div className="lunac-theme-editor__scene-chat">
      <div className="lunac-theme-editor__bubble" style={{ background: tokens.surface }}>
        <span style={{ color: tokens.textDim }}>帮我整理本周的变更文件</span>
      </div>
      <div className="lunac-theme-editor__bubble" style={{ background: tokens.surface }}>
        <span style={{ color: tokens.text }}>已列出 3 个改动文件，等待你确认。</span>
      </div>
      <div
        className="lunac-theme-editor__tool-card"
        style={{ background: tokens.background, color: tokens.textMuted }}
      >
        工具卡 · 读取文件
      </div>
      <div className="lunac-theme-editor__input-card" style={{ background: tokens.surfaceRaised }}>
        <span style={{ color: tokens.textMuted }}>描述目标…</span>
        <span style={{ color: tokens.accent }}>发送</span>
      </div>
    </div>
  );
}
