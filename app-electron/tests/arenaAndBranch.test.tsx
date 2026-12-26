// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

import { ArenaComparePanel } from "../src/renderer/windows/chat/ArenaComparePanel";
import {
  BranchMiniMap,
  recordForkRelation,
} from "../src/renderer/windows/chat/BranchMiniMap";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

describe("ArenaComparePanel & BranchMiniMap", () => {
  it("renders two model lanes with custom pickers (zero native select)", () => {
    const onClose = vi.fn();
    render(
      <ArenaComparePanel
        models={[
          { id: "m1", name: "DeepSeek Flash", model: "deepseek-v4.1-flash" },
          { id: "m2", name: "Gemini Pro", model: "gemini-2.5-pro" },
        ]}
        onClose={onClose}
      />,
    );

    expect(screen.getByTestId("arena-lane-a")).toBeTruthy();
    expect(screen.getByTestId("arena-lane-b")).toBeTruthy();
    expect(document.querySelectorAll("select").length).toBe(0);

    fireEvent.click(screen.getByLabelText("选择模型 A"));
    fireEvent.click(screen.getByRole("option", { name: /Gemini Pro/ }));
    expect(screen.getByLabelText("选择模型 A").textContent).toContain("Gemini Pro");
  });

  it("renders a causal branch tree for forked sessions and switches branches on click", () => {
    recordForkRelation("root-1", "fork-1");
    recordForkRelation("root-1", "fork-2");
    const onSelect = vi.fn();

    render(
      <BranchMiniMap
        sessions={[
          { id: "root-1", title: "主线排查" },
          { id: "fork-1", title: "方案 A 分支" },
          { id: "fork-2", title: "方案 B 分支" },
        ]}
        activeSessionId="fork-1"
        onSelectSession={onSelect}
      />,
    );

    expect(screen.getByTestId("branch-mini-map")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "方案 B 分支" }));
    expect(onSelect).toHaveBeenCalledWith("fork-2");
  });
});
