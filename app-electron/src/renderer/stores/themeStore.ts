/**
 * Runtime theme store. Mirrors `LunacColors.apply` from the Flutter app:
 * overrides are merged onto the fixed dark palette, every text token is
 * re-checked against the (possibly overridden) surface at WCAG AA 4.5:1, and
 * the resulting values are written to CSS custom properties.
 */

import { ensureContrast, parseColor } from "../utils/contrast";

export interface ThemeTokens {
  background: string;
  surfaceNav: string;
  surface: string;
  surfaceRaised: string;
  surfaceHover: string;
  accent: string;
  text: string;
  textDim: string;
  textMuted: string;
  danger: string;
  warning: string;
  success: string;
  info: string;
  terminal: string;
  border: string;
  divider: string;
}

export type ThemeOverrides = Partial<ThemeTokens>;

/** Custom full-bleed background shared with the Music window's frosted glass. */
export const BACKGROUND_IMAGE_KEY = "lunac.appearance.backgroundImage";
/** Frosted-glass strength in CSS px (0..32). */
export const BACKGROUND_BLUR_KEY = "lunac.appearance.backgroundBlur";
/** Backdrop opacity (0.05..1). */
export const BACKGROUND_OPACITY_KEY = "lunac.appearance.backgroundOpacity";
/** Launcher window width in CSS px (Batch 6: 数字化「界面大小」). */
export const LAUNCHER_WIDTH_KEY = "lunac.appearance.launcherWidth";
/** Launcher window height in CSS px. */
export const LAUNCHER_HEIGHT_KEY = "lunac.appearance.launcherHeight";
/** Settings window width in CSS px (里程碑 1: 调整大小自动记忆). */
export const SETTINGS_WIDTH_KEY = "lunac.appearance.settingsWidth";
/** Settings window height in CSS px. */
export const SETTINGS_HEIGHT_KEY = "lunac.appearance.settingsHeight";
/** Persisted colour overrides, so every window and every restart agrees. */
export const OVERRIDES_KEY = "lunac.appearance.overrides";

/** Debounce window for high-frequency drags (native `<input type="color">`
 * fires 60+ `change` events a second, range sliders fire per pixel step):
 * the in-memory preview updates at once, while the `localStorage` write —
 * which wakes every other open window over `storage` — waits for the pause. */
const PREVIEW_PERSIST_DEBOUNCE_MS = 120;

export const BACKGROUND_BLUR_MIN = 0;
export const BACKGROUND_BLUR_MAX = 32;
export const BACKGROUND_BLUR_DEFAULT = 12;
export const BACKGROUND_OPACITY_MIN = 0.05;
export const BACKGROUND_OPACITY_MAX = 1;
export const BACKGROUND_OPACITY_DEFAULT = 0.35;
export const LAUNCHER_WIDTH_MIN = 560;
export const LAUNCHER_WIDTH_MAX = 1400;
export const LAUNCHER_WIDTH_DEFAULT = 680;
export const LAUNCHER_HEIGHT_MIN = 240;
export const LAUNCHER_HEIGHT_MAX = 860;
export const LAUNCHER_HEIGHT_DEFAULT = 400;
export const SETTINGS_WIDTH_MIN = 760;
export const SETTINGS_WIDTH_MAX = 1400;
export const SETTINGS_WIDTH_DEFAULT = 920;
export const SETTINGS_HEIGHT_MIN = 520;
export const SETTINGS_HEIGHT_MAX = 1000;
export const SETTINGS_HEIGHT_DEFAULT = 680;

/** Every key whose change must wake the other open windows. */
const APPEARANCE_KEYS: ReadonlySet<string> = new Set([
  BACKGROUND_IMAGE_KEY,
  BACKGROUND_BLUR_KEY,
  BACKGROUND_OPACITY_KEY,
  LAUNCHER_WIDTH_KEY,
  LAUNCHER_HEIGHT_KEY,
  SETTINGS_WIDTH_KEY,
  SETTINGS_HEIGHT_KEY,
  OVERRIDES_KEY,
]);

export function clampBackgroundBlur(value: number): number {
  if (!Number.isFinite(value)) {
    return BACKGROUND_BLUR_DEFAULT;
  }
  return Math.min(BACKGROUND_BLUR_MAX, Math.max(BACKGROUND_BLUR_MIN, value));
}

export function clampBackgroundOpacity(value: number): number {
  if (!Number.isFinite(value)) {
    return BACKGROUND_OPACITY_DEFAULT;
  }
  return Math.min(BACKGROUND_OPACITY_MAX, Math.max(BACKGROUND_OPACITY_MIN, value));
}

export function clampLauncherWidth(value: number): number {
  if (!Number.isFinite(value)) {
    return LAUNCHER_WIDTH_DEFAULT;
  }
  return Math.round(Math.min(LAUNCHER_WIDTH_MAX, Math.max(LAUNCHER_WIDTH_MIN, value)));
}

export function clampLauncherHeight(value: number): number {
  if (!Number.isFinite(value)) {
    return LAUNCHER_HEIGHT_DEFAULT;
  }
  return Math.round(Math.min(LAUNCHER_HEIGHT_MAX, Math.max(LAUNCHER_HEIGHT_MIN, value)));
}

export function clampSettingsWidth(value: number): number {
  if (!Number.isFinite(value)) {
    return SETTINGS_WIDTH_DEFAULT;
  }
  return Math.round(Math.min(SETTINGS_WIDTH_MAX, Math.max(SETTINGS_WIDTH_MIN, value)));
}

export function clampSettingsHeight(value: number): number {
  if (!Number.isFinite(value)) {
    return SETTINGS_HEIGHT_DEFAULT;
  }
  return Math.round(Math.min(SETTINGS_HEIGHT_MAX, Math.max(SETTINGS_HEIGHT_MIN, value)));
}

function readStoredItem(key: string): string | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeStoredItem(key: string, value: string | null): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    if (value === null) {
      window.localStorage.removeItem(key);
    } else {
      window.localStorage.setItem(key, value);
    }
  } catch {
    // Storage may be disabled or full; the in-memory value still applies.
  }
}

function readStoredNumber(
  key: string,
  fallback: number,
  clamp: (value: number) => number,
): number {
  const raw = readStoredItem(key);
  if (raw === null || raw.trim() === "") {
    return fallback;
  }
  const parsed = Number(raw);
  return Number.isFinite(parsed) ? clamp(parsed) : fallback;
}

const TOKEN_KEYS: ReadonlySet<string> = new Set([
  "background",
  "surfaceNav",
  "surface",
  "surfaceRaised",
  "surfaceHover",
  "accent",
  "text",
  "textDim",
  "textMuted",
  "danger",
  "warning",
  "success",
  "info",
  "terminal",
  "border",
  "divider",
]);

/** Unknown keys and non-string values are dropped; a corrupt blob = no overrides. */
export function parseStoredOverrides(raw: string | null): ThemeOverrides {
  if (!raw) {
    return {};
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {};
    }
    const overrides: ThemeOverrides = {};
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (TOKEN_KEYS.has(key) && typeof value === "string" && value.trim() !== "") {
        overrides[key as keyof ThemeTokens] = value;
      }
    }
    return overrides;
  } catch {
    return {};
  }
}

function readStoredOverrides(): ThemeOverrides {
  return parseStoredOverrides(readStoredItem(OVERRIDES_KEY));
}

function readStoredBackgroundImage(): string | null {
  return readStoredItem(BACKGROUND_IMAGE_KEY);
}

/** 3-tier graphite palette, copied from app-flutter/lib/theme.dart. */
export const defaultThemeTokens: ThemeTokens = {
  background: "#16181b",
  surfaceNav: "#141518",
  surface: "#1b1e22",
  surfaceRaised: "#222429",
  surfaceHover: "#2a2d31",
  accent: "#cfc8bb",
  text: "#f2f1ee",
  textDim: "#c2c3c4",
  textMuted: "#8b8e92",
  danger: "#e06c6c",
  warning: "#c6a86a",
  success: "#6fcf97",
  info: "#4fc1ff",
  terminal: "#0b0b0c",
  border: "rgba(255, 255, 255, 0.12)",
  divider: "rgba(207, 200, 187, 0.14)",
};

/** Tokens that must remain readable on `surface`. */
const GUARDED_TEXT_TOKENS = ["text", "textDim", "textMuted", "accent"] as const;

export interface ResolvedTheme {
  tokens: ThemeTokens;
  /** Guarded tokens whose override was adjusted to reach 4.5:1. */
  adjusted: string[];
}

function accentDivider(accent: string): string {
  const color = parseColor(accent);
  return `rgba(${Math.round(color.r)}, ${Math.round(color.g)}, ${Math.round(color.b)}, 0.14)`;
}

export function resolveTheme(
  overrides: ThemeOverrides,
  base: ThemeTokens = defaultThemeTokens,
): ResolvedTheme {
  const tokens: ThemeTokens = { ...base, ...overrides };
  if (overrides.accent !== undefined && overrides.divider === undefined) {
    tokens.divider = accentDivider(tokens.accent);
  }

  const adjusted: string[] = [];
  for (const key of GUARDED_TEXT_TOKENS) {
    const fixed = ensureContrast(tokens[key], tokens.surface, 4.5);
    if (fixed.toLowerCase() !== tokens[key].toLowerCase()) {
      tokens[key] = fixed;
      adjusted.push(key);
    }
  }
  return { tokens, adjusted };
}

export function tokensToCssVariables(tokens: ThemeTokens): Record<string, string> {
  const accentRgb = parseColor(tokens.accent);
  return {
    "--lunac-background": tokens.background,
    "--lunac-surface-nav": tokens.surfaceNav,
    "--lunac-surface": tokens.surface,
    "--lunac-surface-raised": tokens.surfaceRaised,
    "--lunac-surface-hover": tokens.surfaceHover,
    "--lunac-accent": tokens.accent,
    "--lunac-accent-rgb": `${Math.round(accentRgb.r)}, ${Math.round(accentRgb.g)}, ${Math.round(accentRgb.b)}`,
    "--lunac-text": tokens.text,
    "--lunac-text-dim": tokens.textDim,
    "--lunac-text-muted": tokens.textMuted,
    "--lunac-danger": tokens.danger,
    "--lunac-warning": tokens.warning,
    "--lunac-success": tokens.success,
    "--lunac-info": tokens.info,
    "--lunac-terminal": tokens.terminal,
    "--lunac-border": tokens.border,
    "--lunac-divider": tokens.divider,
  };
}

/** One frame of paint, or the fallback task when rAF is missing (jsdom). */
function nextFrame(run: () => void): number {
  if (typeof requestAnimationFrame === "function") {
    return requestAnimationFrame(() => run());
  }
  return setTimeout(run, 0) as unknown as number;
}

function cancelFrame(handle: number): void {
  if (typeof cancelAnimationFrame === "function") {
    cancelAnimationFrame(handle);
    return;
  }
  clearTimeout(handle);
}

function clearTimer(handle: number | null): void {
  if (handle !== null) {
    clearTimeout(handle);
  }
}

/** `--lunac-bg-image` value: `none` without a picture, `url("...")` with one. */
export function backgroundImageCssValue(image: string | null): string {
  const trimmed = (image ?? "").trim();
  if (!trimmed) {
    return "none";
  }
  return `url("${trimmed.replace(/"/g, "%22")}")`;
}

export interface BackgroundSettings {
  image: string | null;
  blur: number;
  opacity: number;
}

/** Digitised launcher window size, edited in 「设置 → 风格」. */
export interface LauncherSize {
  width: number;
  height: number;
}

export class ThemeStore {
  private overrides: ThemeOverrides = {};
  private backgroundImageValue: string | null = readStoredBackgroundImage();
  private backgroundBlurValue: number = readStoredNumber(
    BACKGROUND_BLUR_KEY,
    BACKGROUND_BLUR_DEFAULT,
    clampBackgroundBlur,
  );
  private backgroundOpacityValue: number = readStoredNumber(
    BACKGROUND_OPACITY_KEY,
    BACKGROUND_OPACITY_DEFAULT,
    clampBackgroundOpacity,
  );
  private launcherWidthValue: number = readStoredNumber(
    LAUNCHER_WIDTH_KEY,
    LAUNCHER_WIDTH_DEFAULT,
    clampLauncherWidth,
  );
  private launcherHeightValue: number = readStoredNumber(
    LAUNCHER_HEIGHT_KEY,
    LAUNCHER_HEIGHT_DEFAULT,
    clampLauncherHeight,
  );
  private settingsWidthValue: number = readStoredNumber(
    SETTINGS_WIDTH_KEY,
    SETTINGS_WIDTH_DEFAULT,
    clampSettingsWidth,
  );
  private settingsHeightValue: number = readStoredNumber(
    SETTINGS_HEIGHT_KEY,
    SETTINGS_HEIGHT_DEFAULT,
    clampSettingsHeight,
  );
  private listeners = new Set<(resolved: ResolvedTheme) => void>();
  /** Pending in-memory overrides waiting for the next animation frame. */
  private pendingPreview: ThemeOverrides | null = null;
  private previewFrame: number | null = null;
  /** Pending debounced persist (localStorage + cross-window broadcast). */
  private pendingPersistKeys: Array<keyof ThemeTokens> = [];
  private persistTimer: number | null = null;
  private previewBackground: { blur?: number; opacity?: number } = {};
  private persistBackgroundTimer: number | null = null;

  constructor() {
    // A fresh window (or a restart) adopts whatever the last edit persisted;
    // the `storage` listener keeps it live afterwards.
    this.overrides = readStoredOverrides();
    this.attachStorageSync();
  }

  get resolved(): ResolvedTheme {
    return resolveTheme(this.overrides);
  }

  /** The raw (un-guarded) overrides the user actually picked. */
  get customOverrides(): ThemeOverrides {
    return { ...this.overrides };
  }

  get backgroundImage(): string | null {
    return this.backgroundImageValue;
  }

  get backgroundBlur(): number {
    return this.backgroundBlurValue;
  }

  get backgroundOpacity(): number {
    return this.backgroundOpacityValue;
  }

  get backgroundSettings(): BackgroundSettings {
    return {
      image: this.backgroundImageValue,
      blur: this.backgroundBlurValue,
      opacity: this.backgroundOpacityValue,
    };
  }

  get launcherSize(): LauncherSize {
    return { width: this.launcherWidthValue, height: this.launcherHeightValue };
  }

  get settingsSize(): LauncherSize {
    return { width: this.settingsWidthValue, height: this.settingsHeightValue };
  }

  setBackgroundImage(image: string | null): void {
    const next = image && image.trim() ? image : null;
    this.backgroundImageValue = next;
    writeStoredItem(BACKGROUND_IMAGE_KEY, next);
    this.commit();
  }

  setBackgroundBlur(blur: number): void {
    const next = clampBackgroundBlur(blur);
    this.backgroundBlurValue = next;
    writeStoredItem(BACKGROUND_BLUR_KEY, String(next));
    this.commit();
  }

  /** Slider drag path: applies to the document at once, writes `localStorage`
   * (and so wakes the other windows) only once the drag settles. */
  previewBackgroundBlur(blur: number): void {
    const next = clampBackgroundBlur(blur);
    if (this.persistBackgroundTimer !== null && next === this.backgroundBlurValue) {
      return;
    }
    this.backgroundBlurValue = next;
    this.previewBackground.blur = next;
    this.scheduleBackgroundPersist();
    this.commit();
  }

  /** Slider drag path for the backdrop opacity (same contract as blur). */
  previewBackgroundOpacity(opacity: number): void {
    const next = clampBackgroundOpacity(opacity);
    if (this.persistBackgroundTimer !== null && next === this.backgroundOpacityValue) {
      return;
    }
    this.backgroundOpacityValue = next;
    this.previewBackground.opacity = next;
    this.scheduleBackgroundPersist();
    this.commit();
  }

  private scheduleBackgroundPersist(): void {
    clearTimer(this.persistBackgroundTimer);
    this.persistBackgroundTimer = setTimeout(() => {
      this.persistBackgroundTimer = null;
      this.flushBackgroundSettings();
    }, PREVIEW_PERSIST_DEBOUNCE_MS) as unknown as number;
  }

  /** Write the background sliders the debounce is still holding back. */
  flushBackgroundSettings(): void {
    if (this.persistBackgroundTimer !== null) {
      clearTimeout(this.persistBackgroundTimer);
      this.persistBackgroundTimer = null;
    }
    const { blur, opacity } = this.previewBackground;
    this.previewBackground = {};
    if (blur === undefined && opacity === undefined) {
      return;
    }
    if (blur !== undefined) {
      writeStoredItem(BACKGROUND_BLUR_KEY, String(this.backgroundBlurValue));
    }
    if (opacity !== undefined) {
      writeStoredItem(BACKGROUND_OPACITY_KEY, String(this.backgroundOpacityValue));
    }
  }

  setBackgroundOpacity(opacity: number): void {
    const next = clampBackgroundOpacity(opacity);
    this.backgroundOpacityValue = next;
    writeStoredItem(BACKGROUND_OPACITY_KEY, String(next));
    this.commit();
  }

  /** Only 「保存」 calls this: the window never jumps while the user types. */
  setLauncherSize(size: LauncherSize): void {
    const width = clampLauncherWidth(size.width);
    const height = clampLauncherHeight(size.height);
    this.launcherWidthValue = width;
    this.launcherHeightValue = height;
    writeStoredItem(LAUNCHER_WIDTH_KEY, String(width));
    writeStoredItem(LAUNCHER_HEIGHT_KEY, String(height));
    this.commit();
  }

  /** Persisted size of the settings window (adjust-and-remember). */
  setSettingsSize(size: LauncherSize): void {
    const width = clampSettingsWidth(size.width);
    const height = clampSettingsHeight(size.height);
    this.settingsWidthValue = width;
    this.settingsHeightValue = height;
    writeStoredItem(SETTINGS_WIDTH_KEY, String(width));
    writeStoredItem(SETTINGS_HEIGHT_KEY, String(height));
    this.commit();
  }

  subscribe(listener: (resolved: ResolvedTheme) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  setOverrides(overrides: ThemeOverrides): ResolvedTheme {
    this.overrides = { ...this.overrides, ...overrides };
    this.persistOverrides();
    return this.commit();
  }

  /**
   * Drag path for `<input type="color">`: the colour lands as a CSS variable
   * on the next animation frame (coalescing the 60+ events a second a native
   * picker emits into at most one paint per frame), while the `localStorage`
   * write — the one that wakes every other open window — is debounced. A
   * settled drag (picker closed / focus left) calls `flushThemeEdits()`, which
   * writes immediately so the choice is never lost.
   */
  previewOverrides(overrides: ThemeOverrides): void {
    this.pendingPreview = { ...(this.pendingPreview ?? {}), ...overrides };
    if (this.previewFrame !== null) {
      return;
    }
    this.previewFrame = nextFrame(() => {
      this.previewFrame = null;
      const pending = this.pendingPreview;
      this.pendingPreview = null;
      if (pending === null) {
        return;
      }
      this.overrides = { ...this.overrides, ...pending };
      this.scheduleOverridesPersist(Object.keys(pending) as Array<keyof ThemeTokens>);
      this.commit();
    });
  }

  /** `localStorage` + cross-window sync for colour overrides, debounced. */
  private scheduleOverridesPersist(keys: Array<keyof ThemeTokens>): void {
    for (const key of keys) {
      if (!this.pendingPersistKeys.includes(key)) {
        this.pendingPersistKeys.push(key);
      }
    }
    clearTimer(this.persistTimer);
    this.persistTimer = setTimeout(() => {
      this.persistTimer = null;
      this.flushOverrides();
    }, PREVIEW_PERSIST_DEBOUNCE_MS) as unknown as number;
  }

  /** Write the overrides the debounce is still holding back (also re-applies
   * the CSS variables, so an externally-triggered flush sees the final value). */
  flushOverrides(): void {
    if (this.persistTimer !== null) {
      clearTimeout(this.persistTimer);
      this.persistTimer = null;
    }
    if (this.pendingPreview !== null) {
      this.overrides = { ...this.overrides, ...this.pendingPreview };
      for (const key of Object.keys(this.pendingPreview) as Array<keyof ThemeTokens>) {
        if (!this.pendingPersistKeys.includes(key)) {
          this.pendingPersistKeys.push(key);
        }
      }
      this.pendingPreview = null;
    }
    if (this.previewFrame !== null) {
      cancelFrame(this.previewFrame);
      this.previewFrame = null;
    }
    if (this.pendingPersistKeys.length === 0) {
      return;
    }
    this.pendingPersistKeys = [];
    this.persistOverrides();
    this.commit();
  }

  /** Drop any pending edit: used by "reset" so a stale debounce cannot win. */
  discardPendingEdits(): void {
    if (this.persistTimer !== null) {
      clearTimeout(this.persistTimer);
      this.persistTimer = null;
    }
    if (this.persistBackgroundTimer !== null) {
      clearTimeout(this.persistBackgroundTimer);
      this.persistBackgroundTimer = null;
    }
    if (this.previewFrame !== null) {
      cancelFrame(this.previewFrame);
      this.previewFrame = null;
    }
    this.pendingPersistKeys = [];
    this.pendingPreview = null;
    this.previewBackground = {};
  }

  reset(): ResolvedTheme {
    // A drag still in flight must not win over the reset.
    this.discardPendingEdits();
    this.overrides = {};
    this.persistOverrides();
    return this.commit();
  }

  resetToken(...keys: (keyof ThemeTokens)[]): ResolvedTheme {
    this.flushOverrides();
    for (const key of keys) {
      delete this.overrides[key];
    }
    this.persistOverrides();
    return this.commit();
  }

  applyToDocument(root?: HTMLElement): void {
    const target =
      root ?? (typeof document === "undefined" ? null : document.documentElement);
    if (!target) {
      return;
    }
    const variables = tokensToCssVariables(this.resolved.tokens);
    for (const [name, value] of Object.entries(variables)) {
      target.style.setProperty(name, value);
    }
    target.style.setProperty(
      "--lunac-bg-image",
      backgroundImageCssValue(this.backgroundImageValue),
    );
    target.style.setProperty("--lunac-bg-blur", `${this.backgroundBlurValue}px`);
    target.style.setProperty("--lunac-bg-opacity", `${this.backgroundOpacityValue}`);
  }

  /**
   * Another window wrote to `localStorage`: adopt its values and re-run the
   * same `applyToDocument` + subscriber fan-out a local edit would trigger.
   */
  private attachStorageSync(): void {
    if (typeof window === "undefined" || typeof window.addEventListener !== "function") {
      return;
    }
    window.addEventListener("storage", (event: StorageEvent) => {
      if (event.key !== null && !APPEARANCE_KEYS.has(event.key)) {
        return;
      }
      this.reloadFromStorage();
    });
  }

  private reloadFromStorage(): void {
    this.backgroundImageValue = readStoredBackgroundImage();
    this.backgroundBlurValue = readStoredNumber(
      BACKGROUND_BLUR_KEY,
      BACKGROUND_BLUR_DEFAULT,
      clampBackgroundBlur,
    );
    this.backgroundOpacityValue = readStoredNumber(
      BACKGROUND_OPACITY_KEY,
      BACKGROUND_OPACITY_DEFAULT,
      clampBackgroundOpacity,
    );
    this.launcherWidthValue = readStoredNumber(
      LAUNCHER_WIDTH_KEY,
      LAUNCHER_WIDTH_DEFAULT,
      clampLauncherWidth,
    );
    this.launcherHeightValue = readStoredNumber(
      LAUNCHER_HEIGHT_KEY,
      LAUNCHER_HEIGHT_DEFAULT,
      clampLauncherHeight,
    );
    this.settingsWidthValue = readStoredNumber(
      SETTINGS_WIDTH_KEY,
      SETTINGS_WIDTH_DEFAULT,
      clampSettingsWidth,
    );
    this.settingsHeightValue = readStoredNumber(
      SETTINGS_HEIGHT_KEY,
      SETTINGS_HEIGHT_DEFAULT,
      clampSettingsHeight,
    );
    this.overrides = readStoredOverrides();
    this.commit();
  }

  private persistOverrides(): void {
    const keys = Object.keys(this.overrides);
    writeStoredItem(OVERRIDES_KEY, keys.length > 0 ? JSON.stringify(this.overrides) : null);
  }

  private commit(): ResolvedTheme {
    const resolved = this.resolved;
    if (typeof document !== "undefined") {
      this.applyToDocument();
    }
    for (const listener of this.listeners) {
      listener(resolved);
    }
    return resolved;
  }
}

export const themeStore = new ThemeStore();
