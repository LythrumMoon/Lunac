// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

import {
  isLiveArtifactBlock,
  LiveArtifactCard,
} from "../src/renderer/windows/chat/LiveArtifactCard";

afterEach(cleanup);

describe("LiveArtifactCard", () => {
  it("detects substantial HTML and SVG blocks while ignoring tiny snippets or other languages", () => {
    expect(isLiveArtifactBlock("html", "<div><h1>Hello Lunac Interactive</h1></div>")).toBe(true);
    expect(isLiveArtifactBlock("svg", '<svg viewBox="0 0 100 100"><circle cx="50" cy="50" r="40"/></svg>')).toBe(true);
    expect(isLiveArtifactBlock("ts", "const x = <div>not html</div>;")).toBe(false);
    expect(isLiveArtifactBlock("html", "<b>hi</b>")).toBe(false);
  });

  it("switches between sandboxed preview iframe and source view and supports pop-out", () => {
    const detachPreviewTab = vi.fn();
    (window as unknown as { lunac?: unknown }).lunac = { detachPreviewTab };

    render(
      <LiveArtifactCard
        language="html"
        code="<section><h2>Dashboard Widget</h2><button>Click</button></section>"
      />,
    );

    const iframe = screen.getByTitle("交互预览 · HTML") as HTMLIFrameElement;
    expect(iframe.getAttribute("sandbox")).toBe("allow-scripts");

    fireEvent.click(screen.getByRole("button", { name: "源码" }));
    expect(screen.getByText(/Dashboard Widget/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "独立窗" }));
    expect(detachPreviewTab).toHaveBeenCalledTimes(1);
  });
});
