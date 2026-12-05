// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";

import {
  defaultThemeTokens,
  resolveTheme,
  ThemeStore,
  tokensToCssVariables,
} from "../src/renderer/stores/themeStore";
import { contrastRatio } from "../src/renderer/utils/contrast";

describe("defaultThemeTokens", () => {
  it("keeps the exact 3-tier graphite surfaces from the Flutter palette", () => {
    expect(defaultThemeTokens.surfaceNav).toBe("#141518");
    expect(defaultThemeTokens.surface).toBe("#1b1e22");
    expect(defaultThemeTokens.surfaceRaised).toBe("#222429");
    expect(defaultThemeTokens.accent).toBe("#cfc8bb");
    expect(defaultThemeTokens.border).toBe("rgba(255, 255, 255, 0.12)");
    expect(defaultThemeTokens.divider).toBe("rgba(207, 200, 187, 0.14)");
  });

  it("maps every token to a --lunac-* CSS variable", () => {
    const vars = tokensToCssVariables(defaultThemeTokens);
    expect(vars["--lunac-surface-nav"]).toBe("#141518");
    expect(vars["--lunac-surface"]).toBe("#1b1e22");
    expect(vars["--lunac-surface-raised"]).toBe("#222429");
    expect(vars["--lunac-border"]).toBe("rgba(255, 255, 255, 0.12)");
  });
});

describe("resolveTheme", () => {
  it("merges overrides onto the fixed palette", () => {
    const { tokens, adjusted } = resolveTheme({ surfaceRaised: "#2b2e33" });
    expect(tokens.surfaceRaised).toBe("#2b2e33");
    expect(tokens.surfaceNav).toBe(defaultThemeTokens.surfaceNav);
    expect(adjusted).toEqual([]);
  });

  it("guards low-contrast custom text against the surface", () => {
    const { tokens, adjusted } = resolveTheme({ text: "#333333" });
    expect(adjusted).toContain("text");
    expect(tokens.text).not.toBe("#333333");
    expect(contrastRatio(tokens.text, tokens.surface)).toBeGreaterThanOrEqual(4.5);
  });

  it("derives the divider seam from a custom accent", () => {
    const { tokens, adjusted } = resolveTheme({ accent: "#3a7bd5" });
    expect(tokens.divider).toBe("rgba(58, 123, 213, 0.14)");
    expect(contrastRatio(tokens.accent, tokens.surface)).toBeGreaterThanOrEqual(4.5);
    expect(adjusted).not.toContain("divider");
  });
});

describe("ThemeStore", () => {
  it("notifies subscribers and resets back to defaults", () => {
    const store = new ThemeStore();
    const listener = vi.fn();
    store.subscribe(listener);

    const resolved = store.setOverrides({ surface: "#101216", text: "#111111" });
    expect(resolved.tokens.surface).toBe("#101216");
    expect(contrastRatio(resolved.tokens.text, "#101216")).toBeGreaterThanOrEqual(4.5);
    expect(listener).toHaveBeenCalledTimes(1);

    store.reset();
    expect(store.resolved.tokens).toEqual(defaultThemeTokens);
    expect(listener).toHaveBeenCalledTimes(2);
  });

  it("can reset a single token without dropping the others", () => {
    const store = new ThemeStore();
    store.setOverrides({ surfaceRaised: "#2b2e33", surfaceHover: "#33373d" });
    const resolved = store.resetToken("surfaceHover");
    expect(resolved.tokens.surfaceRaised).toBe("#2b2e33");
    expect(resolved.tokens.surfaceHover).toBe(defaultThemeTokens.surfaceHover);
  });

  it("writes resolved tokens to a document root when provided", () => {
    const store = new ThemeStore();
    const root = document.createElement("div");
    store.applyToDocument(root);
    expect(root.style.getPropertyValue("--lunac-surface")).toBe("#1b1e22");
  });
});
