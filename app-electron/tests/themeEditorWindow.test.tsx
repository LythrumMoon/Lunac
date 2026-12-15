// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { ThemedBackdrop } from "../src/renderer/components/ThemedBackdrop";
import {
  BACKGROUND_BLUR_KEY,
  BACKGROUND_IMAGE_KEY,
  BACKGROUND_OPACITY_KEY,
  OVERRIDES_KEY,
  themeStore,
} from "../src/renderer/stores/themeStore";
import { ThemeEditorWindow } from "../src/renderer/windows/settings/ThemeEditorWindow";

beforeEach(() => {
  window.localStorage.clear();
  themeStore.reset();
  themeStore.setBackgroundImage(null);
  themeStore.setBackgroundBlur(12);
  themeStore.setBackgroundOpacity(0.35);
});

afterEach(cleanup);

describe("ThemedBackdrop", () => {
  it("costs nothing without a picture and paints the picture otherwise", () => {
    const { container } = render(<ThemedBackdrop scope="chat" />);
    expect(container.querySelector(".lunac-themed-backdrop")).toBeNull();

    act(() => themeStore.setBackgroundImage("data:image/png;base64,AA"));
    expect(screen.getByTestId("themed-backdrop")).toBeTruthy();
    expect(screen.getByTestId("themed-backdrop-image").style.backgroundImage).toContain(
      "data:image/png;base64,AA",
    );
  });
});

describe("themeStore background fields", () => {
  it("persists blur, opacity and overrides and clamps out-of-range values", () => {
    themeStore.setBackgroundBlur(99);
    expect(themeStore.backgroundBlur).toBe(32);
    expect(window.localStorage.getItem(BACKGROUND_BLUR_KEY)).toBe("32");

    themeStore.setBackgroundBlur(-4);
    expect(themeStore.backgroundBlur).toBe(0);

    themeStore.setBackgroundOpacity(0);
    expect(themeStore.backgroundOpacity).toBe(0.05);
    expect(window.localStorage.getItem(BACKGROUND_OPACITY_KEY)).toBe("0.05");

    themeStore.setOverrides({ accent: "#3a7bd5" });
    expect(window.localStorage.getItem(OVERRIDES_KEY)).toContain("#3a7bd5");
  });

  it("writes the background CSS variables onto the document root", () => {
    const store = themeStore;
    const root = document.createElement("div");
    store.setBackgroundImage("data:image/png;base64,AA");
    store.setBackgroundBlur(20);
    store.setBackgroundOpacity(0.6);
    store.applyToDocument(root);
    expect(root.style.getPropertyValue("--lunac-bg-image")).toBe(
      'url("data:image/png;base64,AA")',
    );
    expect(root.style.getPropertyValue("--lunac-bg-blur")).toBe("20px");
    expect(root.style.getPropertyValue("--lunac-bg-opacity")).toBe("0.6");

    store.setBackgroundImage(null);
    store.applyToDocument(root);
    expect(root.style.getPropertyValue("--lunac-bg-image")).toBe("none");
  });

  it("reloads from another window's storage write and notifies subscribers", () => {
    let notified = 0;
    const off = themeStore.subscribe(() => {
      notified += 1;
    });
    window.localStorage.setItem(BACKGROUND_BLUR_KEY, "24");
    window.localStorage.setItem(BACKGROUND_OPACITY_KEY, "0.8");
    window.localStorage.setItem(BACKGROUND_IMAGE_KEY, "data:image/png;base64,BB");
    window.localStorage.setItem(OVERRIDES_KEY, JSON.stringify({ accent: "#3a7bd5" }));

    act(() => {
      window.dispatchEvent(new StorageEvent("storage", { key: OVERRIDES_KEY }));
    });

    expect(themeStore.backgroundBlur).toBe(24);
    expect(themeStore.backgroundOpacity).toBe(0.8);
    expect(themeStore.backgroundImage).toBe("data:image/png;base64,BB");
    // Store the override verbatim; the WCAG guard may adjust the drawn value.
    expect(themeStore.customOverrides.accent).toBe("#3a7bd5");
    expect(notified).toBeGreaterThan(0);
    off();
  });
});

describe("ThemeEditorWindow", () => {
  it("switches the three preview scenes and reflects live blur/opacity", () => {
    render(<ThemeEditorWindow />);
    const preview = screen.getByTestId("theme-editor-preview");
    expect(preview.getAttribute("data-scene")).toBe("launcher");

    fireEvent.click(screen.getByRole("tab", { name: "音乐插件" }));
    expect(preview.getAttribute("data-scene")).toBe("music");
    fireEvent.click(screen.getByRole("tab", { name: "AI 插件" }));
    expect(preview.getAttribute("data-scene")).toBe("chat");

    fireEvent.change(screen.getByLabelText("毛玻璃强度"), { target: { value: "20" } });
    expect(screen.getByTestId("theme-editor-blur-value").textContent).toBe("20px");
    fireEvent.change(screen.getByLabelText("背景透明度"), { target: { value: "70" } });
    expect(screen.getByTestId("theme-editor-opacity-value").textContent).toBe("70%");
  });

  it("applies a hex colour, reports the WCAG contrast and resets to defaults", () => {
    render(<ThemeEditorWindow />);
    fireEvent.blur(screen.getByLabelText("正文文字色值"), {
      target: { value: "#333333" },
    });
    expect(screen.getByTestId("theme-editor-contrast-guard").textContent).toContain("text");

    fireEvent.click(screen.getByRole("button", { name: "恢复默认主题" }));
    expect(themeStore.resolved.tokens.background).toBe("#16181b");
    expect(themeStore.backgroundBlur).toBe(12);
    expect(screen.queryByTestId("theme-editor-contrast-guard")).toBeNull();
  });
});