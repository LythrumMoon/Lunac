/**
 * Monaco theme generated from Lunac CSS variables.
 *
 * The preview must not look like an embedded black box: every surface, gutter
 * and token colour is derived from the live `--lunac-*` custom properties, so
 * switching the app palette re-skins the editor too. Kept dependency-free and
 * <= 250 lines (Anti-Monolith): colour maths lives in `normalizeColor`, the
 * theme shape in `buildLunacMonacoThemeData`, DOM wiring in the two exporters.
 */

import type { MonacoModule } from "./MonacoFileView";

export const LUNAC_MONACO_THEME = "lunac-integrated";

/** Fallbacks used when a custom property is missing (tests, early boot). */
const FALLBACK: Record<string, string> = {
  "--lunac-background": "#16181b",
  "--lunac-surface": "#1b1e22",
  "--lunac-surface-raised": "#222429",
  "--lunac-surface-sunken": "#101113",
  "--lunac-divider": "rgba(207, 200, 187, 0.14)",
  "--lunac-accent": "#cfc8bb",
  "--lunac-text": "#f2f1ee",
  "--lunac-text-dim": "#c2c3c4",
  "--lunac-text-muted": "#8b8e92",
  "--lunac-syntax-keyword": "#569cd6",
  "--lunac-syntax-function": "#dcdcaa",
  "--lunac-syntax-variable": "#9cdcfe",
  "--lunac-syntax-type": "#4ec9b0",
  "--lunac-syntax-string": "#ce9178",
  "--lunac-syntax-comment": "#6a9955",
  "--lunac-syntax-number": "#b5cea8",
  "--lunac-syntax-operator": "#d4d4d4",
};

interface Rgba {
  r: number;
  g: number;
  b: number;
  a: number;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

/** Parses `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(...)` and `rgba(...)`. */
function parseColor(input: string): Rgba | null {
  const raw = input.trim().toLowerCase();
  if (!raw) {
    return null;
  }
  if (raw.startsWith("#")) {
    let hex = raw.slice(1);
    if (hex.length === 3 || hex.length === 4) {
      hex = hex.split("").map((char) => char + char).join("");
    }
    if (hex.length !== 6 && hex.length !== 8) {
      return null;
    }
    const parts: number[] = [];
    for (let i = 0; i < hex.length; i += 2) {
      const part = parseInt(hex.slice(i, i + 2), 16);
      if (Number.isNaN(part)) {
        return null;
      }
      parts.push(part);
    }
    return { r: parts[0], g: parts[1], b: parts[2], a: parts.length === 4 ? parts[3] / 255 : 1 };
  }
  const match = raw.match(/^rgba?\(([^)]+)\)$/);
  if (!match) {
    return null;
  }
  const body = match[1]
    .split(/[,/\s]+/)
    .map((part) => part.trim())
    .filter(Boolean);
  if (body.length < 3) {
    return null;
  }
  const channel = (value: string) =>
    clamp(Math.round(value.endsWith("%") ? (parseFloat(value) / 100) * 255 : parseFloat(value)), 0, 255);
  const r = channel(body[0]);
  const g = channel(body[1]);
  const b = channel(body[2]);
  if ([r, g, b].some((part) => Number.isNaN(part))) {
    return null;
  }
  const alpha = body.length >= 4 ? clamp(parseFloat(body[3]), 0, 1) : 1;
  return { r, g, b, a: Number.isNaN(alpha) ? 1 : alpha };
}

function hex2(value: number): string {
  return clamp(Math.round(value), 0, 255).toString(16).padStart(2, "0");
}

/** Monaco only accepts `#RRGGBB` / `#RRGGBBAA` — everything else is dropped. */
export function normalizeColor(input: string, fallback: string): string {
  const parsed = parseColor(input) ?? parseColor(fallback);
  if (!parsed) {
    return "#000000";
  }
  const base = `#${hex2(parsed.r)}${hex2(parsed.g)}${hex2(parsed.b)}`;
  return parsed.a < 0.999 ? `${base}${hex2(parsed.a * 255)}` : base;
}

function luminance(color: string): number {
  const parsed = parseColor(color) ?? { r: 0, g: 0, b: 0, a: 1 };
  return (0.2126 * parsed.r + 0.7152 * parsed.g + 0.0722 * parsed.b) / 255;
}

/** Mixes `over` onto `under` at the given alpha, returning an opaque colour. */
function mix(over: string, under: string, alpha: number): string {
  const top = parseColor(over) ?? { r: 255, g: 255, b: 255, a: 1 };
  const bottom = parseColor(under) ?? { r: 0, g: 0, b: 0, a: 1 };
  const t = clamp(alpha, 0, 1);
  return `#${hex2(top.r * t + bottom.r * (1 - t))}${hex2(top.g * t + bottom.g * (1 - t))}${hex2(
    top.b * t + bottom.b * (1 - t),
  )}`;
}

export type ReadCssVar = (name: string) => string;

export interface LunacMonacoThemeData {
  base: "vs" | "vs-dark";
  inherit: boolean;
  rules: Array<{ token: string; foreground?: string; fontStyle?: string }>;
  colors: Record<string, string>;
}

/**
 * Pure builder: feed it any variable reader (DOM-backed in production, a plain
 * object map in tests) and it returns a complete Monaco theme definition.
 */
export function buildLunacMonacoThemeData(readVar: ReadCssVar): LunacMonacoThemeData {
  const read = (name: string) => {
    const value = readVar(name);
    return value && value.trim() ? value.trim() : FALLBACK[name] ?? "";
  };

  const surface = normalizeColor(read("--lunac-surface"), FALLBACK["--lunac-surface"]);
  const background = normalizeColor(read("--lunac-background"), FALLBACK["--lunac-background"]);
  const raised = normalizeColor(read("--lunac-surface-raised"), FALLBACK["--lunac-surface-raised"]);
  const text = normalizeColor(read("--lunac-text"), FALLBACK["--lunac-text"]);
  const muted = normalizeColor(read("--lunac-text-muted"), FALLBACK["--lunac-text-muted"]);
  const accent = normalizeColor(read("--lunac-accent"), FALLBACK["--lunac-accent"]);
  const divider = read("--lunac-divider");
  const dark = luminance(surface) < 0.5;
  const base: "vs" | "vs-dark" = dark ? "vs-dark" : "vs";

  const rule = (token: string, variable: string, fontStyle?: string) => {
    const foreground = normalizeColor(read(variable), FALLBACK[variable] ?? text);
    return fontStyle ? { token, foreground, fontStyle } : { token, foreground };
  };

  return {
    base,
    inherit: true,
    rules: [
      rule("comment", "--lunac-syntax-comment", "italic"),
      rule("keyword", "--lunac-syntax-keyword"),
      rule("string", "--lunac-syntax-string"),
      rule("number", "--lunac-syntax-number"),
      rule("type", "--lunac-syntax-type"),
      rule("type.identifier", "--lunac-syntax-type"),
      rule("function", "--lunac-syntax-function"),
      rule("identifier", "--lunac-syntax-variable"),
      rule("variable", "--lunac-syntax-variable"),
      rule("operator", "--lunac-syntax-operator"),
      { token: "delimiter", foreground: muted },
      { token: "tag", foreground: normalizeColor(read("--lunac-syntax-keyword"), FALLBACK["--lunac-syntax-keyword"]) },
      { token: "attribute.name", foreground: normalizeColor(read("--lunac-syntax-variable"), FALLBACK["--lunac-syntax-variable"]) },
      { token: "attribute.value", foreground: normalizeColor(read("--lunac-syntax-string"), FALLBACK["--lunac-syntax-string"]) },
    ],
    colors: {
      // Seamless: the editor surface *is* the Lunac preview surface.
      "editor.background": surface,
      "editorGutter.background": surface,
      "editor.foreground": text,
      "editorLineNumber.foreground": muted,
      "editorLineNumber.activeForeground": accent,
      "editor.lineHighlightBackground": mix(accent, surface, dark ? 0.06 : 0.05),
      "editor.lineHighlightBorder": "#00000000",
      "editor.selectionBackground": mix(accent, surface, dark ? 0.18 : 0.16),
      "editor.inactiveSelectionBackground": mix(accent, surface, 0.09),
      "editor.selectionHighlightBackground": mix(accent, surface, 0.1),
      "editorIndentGuide.background1": mix(muted, surface, 0.16),
      "editorIndentGuide.activeBackground1": mix(accent, surface, 0.32),
      "editorBracketMatch.background": mix(accent, surface, 0.14),
      "editorBracketMatch.border": mix(accent, surface, 0.45),
      "editorWidget.background": raised,
      "editorWidget.border": normalizeColor(divider, "rgba(207,200,187,0.14)"),
      "editorSuggestWidget.background": raised,
      "editorSuggestWidget.selectedBackground": mix(accent, raised, 0.16),
      "editorError.foreground": normalizeColor(read("--lunac-syntax-string"), FALLBACK["--lunac-syntax-string"]),
      "editorOverviewRuler.border": "#00000000",
      "editorOverviewRuler.findMatchForeground": mix(accent, surface, 0.4),
      "scrollbarSlider.background": mix(muted, surface, dark ? 0.18 : 0.16),
      "scrollbarSlider.hoverBackground": mix(muted, surface, 0.28),
      "scrollbarSlider.activeBackground": mix(accent, surface, 0.34),
      "minimap.background": surface,
      "diffEditor.insertedTextBackground": "#3fb95026",
      "diffEditor.removedTextBackground": "#f8514926",
      "diffEditor.insertedLineBackground": "#3fb95018",
      "diffEditor.removedLineBackground": "#f8514918",
      "editorDiff.inserted": "#3fb950",
      "editorDiff.removed": "#f85149",
      // Keep the outer frame identical to `background` so no hard edge shows.
      "editorGroup.border": background,
      "editorGroupHeader.tabsBorder": background,
    },
  };
}

/** Reads a `--lunac-*` variable off the document root (empty when absent). */
function domVarReader(): ReadCssVar {
  if (typeof document === "undefined") {
    return () => "";
  }
  const style = getComputedStyle(document.documentElement);
  return (name: string) => style.getPropertyValue(name);
}

/** Registers and activates the Lunac theme on a loaded Monaco module. */
export function applyLunacMonacoTheme(monaco: MonacoModule): void {
  if (!monaco?.editor?.defineTheme) {
    return;
  }
  monaco.editor.defineTheme(LUNAC_MONACO_THEME, buildLunacMonacoThemeData(domVarReader()));
  monaco.editor.setTheme(LUNAC_MONACO_THEME);
}

/**
 * Re-applies the theme whenever the root element's theming attributes change.
 * Returns the unsubscribe callback.
 */
export function subscribeLunacMonacoTheme(monaco: MonacoModule): () => void {
  applyLunacMonacoTheme(monaco);
  if (typeof MutationObserver === "undefined" || typeof document === "undefined") {
    return () => {};
  }
  const observer = new MutationObserver(() => applyLunacMonacoTheme(monaco));
  observer.observe(document.documentElement, {
    attributes: true,
    attributeFilter: ["style", "class", "data-theme"],
  });
  return () => observer.disconnect();
}
