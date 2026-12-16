// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { themeStore } from "../src/renderer/stores/themeStore";
import {
  AppearancePane,
  PREVIEW_SCENES,
} from "../src/renderer/windows/settings/AppearancePane";

afterEach(() => {
  cleanup();
  delete (window as unknown as { lunac?: unknown }).lunac;
});

describe("AppearancePane embedded theme editor", () => {
  it("mounts the three-scene preview inline and drops the standalone window hand-off", () => {
    const openWindow = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac: unknown }).lunac = { openWindow };
    render(<AppearancePane />);

    expect(screen.queryByTestId("appearance-open-theme-editor")).toBeNull();
    expect(openWindow).not.toHaveBeenCalled();
    const canvas = screen.getByTestId("appearance-preview");
    expect(canvas.getAttribute("data-scene")).toBe("launcher");

    const scenes = screen.getAllByRole("tab");
    expect(scenes).toHaveLength(PREVIEW_SCENES.length);
    fireEvent.click(screen.getByRole("tab", { name: "音乐插件" }));
    expect(canvas.getAttribute("data-scene")).toBe("music");
    fireEvent.click(screen.getByRole("tab", { name: "AI 插件" }));
    expect(canvas.getAttribute("data-scene")).toBe("chat");
  });

  it("resets a single colour card back to the default palette", () => {
    render(<AppearancePane initialOverrides={{ accent: "#2288ff" }} />);
    const accent = screen.getByLabelText("主色色值") as HTMLInputElement;
    expect(accent.value).toBe("#2288ff");

    fireEvent.click(screen.getByRole("button", { name: "重置主色" }));
    expect(themeStore.customOverrides.accent).toBeUndefined();
  });

  it("tunes the backdrop blur and opacity next to the background picker", () => {
    render(<AppearancePane />);
    // Fire with the label wired as the range's accessible name.
    const blur = screen.getByLabelText("毛玻璃强度") as HTMLInputElement;
    fireEvent.change(blur, { target: { value: "28" } });
    expect(themeStore.backgroundBlur).toBe(28);
    const opacity = screen.getByLabelText("背景透明度") as HTMLInputElement;
    fireEvent.change(opacity, { target: { value: "55" } });
    expect(themeStore.backgroundOpacity).toBe(0.55);
  });
});