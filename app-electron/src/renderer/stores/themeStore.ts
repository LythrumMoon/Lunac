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

function readStoredBackgroundImage(): string | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage.getItem(BACKGROUND_IMAGE_KEY);
  } catch {
    return null;
  }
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

export class ThemeStore {
  private overrides: ThemeOverrides = {};
  private backgroundImageValue: string | null = readStoredBackgroundImage();
  private listeners = new Set<(resolved: ResolvedTheme) => void>();

  get resolved(): ResolvedTheme {
    return resolveTheme(this.overrides);
  }

  get backgroundImage(): string | null {
    return this.backgroundImageValue;
  }

  setBackgroundImage(image: string | null): void {
    this.backgroundImageValue = image;
    if (typeof window !== "undefined") {
      try {
        if (image) {
          window.localStorage.setItem(BACKGROUND_IMAGE_KEY, image);
        } else {
          window.localStorage.removeItem(BACKGROUND_IMAGE_KEY);
        }
      } catch {
        // Storage may be disabled or full; the in-memory value still applies.
      }
    }
    this.commit();
  }

  subscribe(listener: (resolved: ResolvedTheme) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  setOverrides(overrides: ThemeOverrides): ResolvedTheme {
    this.overrides = { ...this.overrides, ...overrides };
    return this.commit();
  }

  reset(): ResolvedTheme {
    this.overrides = {};
    return this.commit();
  }

  resetToken(...keys: (keyof ThemeTokens)[]): ResolvedTheme {
    for (const key of keys) {
      delete this.overrides[key];
    }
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
