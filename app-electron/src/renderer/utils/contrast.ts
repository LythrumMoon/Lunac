/**
 * WCAG 2.1 relative-luminance and contrast helpers.
 *
 * Custom theme overrides are allowed, but text must stay readable: the theme
 * store passes every text token through `ensureContrast` against its surface.
 * All functions are pure and work on `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`,
 * `rgb()` and `rgba()`.
 */

export interface Rgba {
  r: number;
  g: number;
  b: number;
  a: number;
}

const HEX = /^#([0-9a-f]{3,8})$/i;
const RGB = /^rgba?\(([^)]+)\)$/i;

function clampByte(value: number): number {
  return Math.max(0, Math.min(255, Math.round(value)));
}

export function parseColor(input: string): Rgba {
  const text = input.trim();
  const hex = HEX.exec(text);
  if (hex) {
    const raw = hex[1];
    if (raw.length === 3 || raw.length === 4) {
      const channels = raw.split("").map((part) => parseInt(part + part, 16));
      return {
        r: channels[0],
        g: channels[1],
        b: channels[2],
        a: raw.length === 4 ? channels[3] / 255 : 1,
      };
    }
    if (raw.length === 6 || raw.length === 8) {
      return {
        r: parseInt(raw.slice(0, 2), 16),
        g: parseInt(raw.slice(2, 4), 16),
        b: parseInt(raw.slice(4, 6), 16),
        a: raw.length === 8 ? parseInt(raw.slice(6, 8), 16) / 255 : 1,
      };
    }
    throw new Error(`unsupported hex color: ${input}`);
  }

  const rgb = RGB.exec(text);
  if (rgb) {
    const parts = rgb[1]
      .split(/[,/]/)
      .map((part) => part.trim())
      .filter((part) => part.length > 0);
    if (parts.length < 3) {
      throw new Error(`unsupported rgb color: ${input}`);
    }
    const alpha = parts.length >= 4 ? Number(parts[3]) : 1;
    return {
      r: clampByte(Number(parts[0])),
      g: clampByte(Number(parts[1])),
      b: clampByte(Number(parts[2])),
      a: Number.isFinite(alpha) ? Math.max(0, Math.min(1, alpha)) : 1,
    };
  }

  throw new Error(`unsupported color: ${input}`);
}

export function toHex(color: Rgba): string {
  const channel = (value: number) => clampByte(value).toString(16).padStart(2, "0");
  return `#${channel(color.r)}${channel(color.g)}${channel(color.b)}`;
}

function withAlpha(color: Rgba, alpha: number): Rgba {
  return { ...color, a: Math.max(0, Math.min(1, alpha)) };
}

function channelLuminance(value: number): number {
  const s = value / 255;
  return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
}

export function relativeLuminance(color: Rgba): number {
  return (
    0.2126 * channelLuminance(color.r) +
    0.7152 * channelLuminance(color.g) +
    0.0722 * channelLuminance(color.b)
  );
}

/** Alpha-composite `foreground` over an opaque `background`. */
export function composite(foreground: Rgba, background: Rgba): Rgba {
  if (foreground.a >= 1) {
    return withAlpha(foreground, 1);
  }
  return {
    r: foreground.r * foreground.a + background.r * (1 - foreground.a),
    g: foreground.g * foreground.a + background.g * (1 - foreground.a),
    b: foreground.b * foreground.a + background.b * (1 - foreground.a),
    a: 1,
  };
}

export function contrastRatio(foreground: string | Rgba, background: string | Rgba): number {
  const fg = typeof foreground === "string" ? parseColor(foreground) : foreground;
  const bg = typeof background === "string" ? parseColor(background) : background;
  const solidBg = withAlpha(bg, 1);
  const solidFg = composite(fg, solidBg);
  const a = relativeLuminance(solidFg);
  const b = relativeLuminance(solidBg);
  const light = Math.max(a, b);
  const dark = Math.min(a, b);
  return (light + 0.05) / (dark + 0.05);
}

export function mix(from: Rgba, to: Rgba, amount: number): Rgba {
  const t = Math.max(0, Math.min(1, amount));
  return {
    r: from.r + (to.r - from.r) * t,
    g: from.g + (to.g - from.g) * t,
    b: from.b + (to.b - from.b) * t,
    a: from.a + (to.a - from.a) * t,
  };
}

export function bestTextOn(background: string | Rgba): string {
  const bg = typeof background === "string" ? parseColor(background) : background;
  return contrastRatio("#ffffff", bg) >= contrastRatio("#000000", bg) ? "#ffffff" : "#000000";
}

/**
 * Returns `foreground` unchanged when it already reaches `minimum` against
 * `background`; otherwise blends it toward white/black until the ratio passes.
 * The blend keeps as much of the original hue as possible (smallest change).
 */
export function ensureContrast(
  foreground: string,
  background: string,
  minimum = 4.5,
): string {
  if (contrastRatio(foreground, background) >= minimum) {
    return foreground;
  }
  const bg = withAlpha(parseColor(background), 1);
  const fg = composite(parseColor(foreground), bg);
  const target = parseColor(bestTextOn(bg));
  if (contrastRatio(target, bg) < minimum) {
    return toHex(target);
  }

  // Walk toward white/black and return the first *rounded* value that still
  // passes, so callers re-checking the returned hex cannot land at 4.499.
  for (let step = 1; step <= 200; step += 1) {
    const candidate = toHex(mix(fg, target, step / 200));
    if (contrastRatio(candidate, bg) >= minimum) {
      return candidate;
    }
  }
  return toHex(target);
}
