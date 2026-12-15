// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { themeStore } from "../src/renderer/stores/themeStore";
import { AppearancePane } from "../src/renderer/windows/settings/AppearancePane";

afterEach(() => {
  cleanup();
  delete (window as unknown as { lunac?: unknown }).lunac;
});

describe("AppearancePane theme editor hand-off", () => {
  it("opens the standalone theme-editor window", () => {
    const openWindow = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac: unknown }).lunac = { openWindow };
    render(<AppearancePane />);

    fireEvent.click(screen.getByTestId("appearance-open-theme-editor"));
    expect(openWindow).toHaveBeenCalledWith("theme-editor");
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