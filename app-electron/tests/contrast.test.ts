import { describe, expect, it } from "vitest";

import {
  bestTextOn,
  composite,
  contrastRatio,
  ensureContrast,
  parseColor,
  relativeLuminance,
  toHex,
} from "../src/renderer/utils/contrast";

describe("parseColor", () => {
  it("expands shorthand and alpha hex", () => {
    expect(parseColor("#abc")).toEqual({ r: 170, g: 187, b: 204, a: 1 });
    expect(parseColor("#abcd")).toEqual({ r: 170, g: 187, b: 204, a: 221 / 255 });
    expect(parseColor("#1b1e22")).toEqual({ r: 27, g: 30, b: 34, a: 1 });
  });

  it("parses rgb and rgba functional notation", () => {
    expect(parseColor("rgb(27, 30, 34)")).toEqual({ r: 27, g: 30, b: 34, a: 1 });
    expect(parseColor("rgba(207, 200, 187, 0.14)")).toEqual({
      r: 207,
      g: 200,
      b: 187,
      a: 0.14,
    });
  });

  it("rejects unsupported values", () => {
    expect(() => parseColor("rebeccapurple")).toThrow();
    expect(() => parseColor("#12")).toThrow();
  });
});

describe("contrastRatio", () => {
  it("scores black on white at 21:1 and identical colors at 1:1", () => {
    expect(contrastRatio("#000000", "#ffffff")).toBeCloseTo(21, 4);
    expect(contrastRatio("#1b1e22", "#1b1e22")).toBeCloseTo(1, 4);
  });

  it("keeps the default body text well above AA", () => {
    expect(contrastRatio("#f2f1ee", "#1b1e22")).toBeGreaterThanOrEqual(4.5);
  });

  it("composites translucent foregrounds over the background", () => {
    const solid = composite(parseColor("rgba(255, 255, 255, 0.5)"), parseColor("#000000"));
    expect(toHex(solid)).toBe("#808080");
    expect(relativeLuminance(solid)).toBeGreaterThan(0);
  });
});

describe("ensureContrast", () => {
  it("leaves already-compliant colors untouched", () => {
    expect(ensureContrast("#f2f1ee", "#1b1e22")).toBe("#f2f1ee");
  });

  it("lifts a low-contrast custom text color to at least 4.5:1", () => {
    const fixed = ensureContrast("#333333", "#1b1e22");
    expect(fixed).not.toBe("#333333");
    expect(contrastRatio(fixed, "#1b1e22")).toBeGreaterThanOrEqual(4.5);
  });

  it("moves toward black when the surface is light", () => {
    const fixed = ensureContrast("#dddddd", "#ffffff");
    expect(contrastRatio(fixed, "#ffffff")).toBeGreaterThanOrEqual(4.5);
    expect(relativeLuminance(parseColor(fixed))).toBeLessThan(0.2);
  });
});

describe("bestTextOn", () => {
  it("picks white on dark and black on light surfaces", () => {
    expect(bestTextOn("#1b1e22")).toBe("#ffffff");
    expect(bestTextOn("#f0f1f4")).toBe("#000000");
  });
});
