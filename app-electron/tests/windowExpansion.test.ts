import { describe, expect, it, vi } from "vitest";

import {
  CHAT_PREVIEW_EXPAND_WIDTH,
  ChatWindowExpansion,
  planChatPreviewExpansion,
  type BoundsRect,
} from "../src/main/windowExpansion";

const WORK_AREA: BoundsRect = { x: 0, y: 0, width: 1920, height: 1040 };

class FakeBoundsTarget {
  bounds: BoundsRect;
  readonly applied: BoundsRect[] = [];

  constructor(bounds: BoundsRect) {
    this.bounds = { ...bounds };
  }

  getBounds(): BoundsRect {
    return { ...this.bounds };
  }

  setBounds(bounds: BoundsRect): void {
    this.bounds = { ...bounds };
    this.applied.push({ ...bounds });
  }
}

describe("planChatPreviewExpansion", () => {
  it("grows the window to the right when the work area has room", () => {
    const plan = planChatPreviewExpansion(
      { x: 100, y: 40, width: 1000, height: 800 },
      WORK_AREA,
    );
    expect(plan.expanded).toBe(true);
    expect(plan.shifted).toBe(0);
    expect(plan.bounds).toEqual({
      x: 100,
      y: 40,
      width: 1000 + CHAT_PREVIEW_EXPAND_WIDTH,
      height: 800,
    });
  });

  it("shifts x left when the grown right edge crosses the monitor edge", () => {
    const plan = planChatPreviewExpansion(
      { x: 1000, y: 0, width: 900, height: 800 },
      WORK_AREA,
    );
    expect(plan.expanded).toBe(true);
    expect(plan.bounds.width).toBe(1320);
    expect(plan.bounds.x).toBe(600);
    expect(plan.shifted).toBe(400);
    expect(plan.bounds.x + plan.bounds.width).toBe(1920);
  });

  it("caps at the work area width and reports fallback once fully covered", () => {
    const wide = planChatPreviewExpansion(
      { x: 0, y: 0, width: 1800, height: 800 },
      WORK_AREA,
    );
    expect(wide.expanded).toBe(true);
    expect(wide.bounds.width).toBe(1920);
    expect(wide.bounds.x).toBe(0);

    const full = planChatPreviewExpansion(
      { x: 0, y: 0, width: 1920, height: 800 },
      WORK_AREA,
    );
    expect(full.expanded).toBe(false);
    expect(full.bounds.width).toBe(1920);
  });

  it("never shifts past the work-area origin on an offset monitor", () => {
    const workArea: BoundsRect = { x: 1920, y: 0, width: 1920, height: 1040 };
    const plan = planChatPreviewExpansion(
      { x: 2000, y: 0, width: 1900, height: 800 },
      workArea,
    );
    expect(plan.bounds.width).toBe(1920);
    expect(plan.bounds.x).toBe(1920);
    expect(plan.shifted).toBe(80);
  });

  it("ignores a negative expansion and preserves the original bounds", () => {
    const bounds: BoundsRect = { x: 10, y: 20, width: 500, height: 400 };
    const plan = planChatPreviewExpansion(bounds, WORK_AREA, -50);
    expect(plan.expanded).toBe(false);
    expect(plan.shifted).toBe(0);
    expect(plan.bounds).toEqual(bounds);
  });

  it("rounds a fractional expansion width", () => {
    const plan = planChatPreviewExpansion(
      { x: 0, y: 0, width: 500, height: 400 },
      WORK_AREA,
      100.6,
    );
    expect(plan.bounds.width).toBe(601);
  });
});

describe("ChatWindowExpansion", () => {
  it("expands once and restores the captured baseline on collapse", () => {
    const target = new FakeBoundsTarget({ x: 300, y: 20, width: 900, height: 700 });
    const expansion = new ChatWindowExpansion({ workAreaFor: () => WORK_AREA });

    expect(expansion.setExpanded(target, true)).toEqual({
      expanded: true,
      fallback: false,
    });
    expect(target.bounds).toEqual({ x: 300, y: 20, width: 1320, height: 700 });

    expect(expansion.setExpanded(target, true)).toEqual({
      expanded: true,
      fallback: false,
    });
    expect(target.applied).toHaveLength(1);

    expect(expansion.setExpanded(target, false)).toEqual({
      expanded: false,
      fallback: false,
    });
    expect(target.bounds).toEqual({ x: 300, y: 20, width: 900, height: 700 });
  });

  it("shifts left near the right edge and restores the original x", () => {
    const target = new FakeBoundsTarget({ x: 1000, y: 0, width: 900, height: 700 });
    const expansion = new ChatWindowExpansion({ workAreaFor: () => WORK_AREA });

    expansion.setExpanded(target, true);
    expect(target.bounds.x).toBe(600);

    expansion.setExpanded(target, false);
    expect(target.bounds).toEqual({ x: 1000, y: 0, width: 900, height: 700 });
  });

  it("reports fallback at max work-area width without touching bounds", () => {
    const target = new FakeBoundsTarget({ x: 0, y: 0, width: 1920, height: 700 });
    const expansion = new ChatWindowExpansion({ workAreaFor: () => WORK_AREA });

    expect(expansion.setExpanded(target, true)).toEqual({
      expanded: false,
      fallback: true,
    });
    expect(target.applied).toHaveLength(0);

    expect(expansion.setExpanded(target, false)).toEqual({
      expanded: false,
      fallback: false,
    });
    expect(target.applied).toHaveLength(0);
  });

  it("retries after a fallback once the work area grows", () => {
    let workArea: BoundsRect = { ...WORK_AREA, width: 1600 };
    const target = new FakeBoundsTarget({ x: 0, y: 0, width: 1600, height: 700 });
    const expansion = new ChatWindowExpansion({
      workAreaFor: () => workArea,
      expandBy: 200,
    });

    expect(expansion.setExpanded(target, true).fallback).toBe(true);
    workArea = { ...workArea, width: 1920 };
    expect(expansion.setExpanded(target, true)).toEqual({
      expanded: true,
      fallback: false,
    });
    expect(target.bounds.width).toBe(1800);
  });

  it("reset drops the baseline so a later collapse is a no-op", () => {
    const target = new FakeBoundsTarget({ x: 100, y: 10, width: 800, height: 600 });
    const expansion = new ChatWindowExpansion({ workAreaFor: () => WORK_AREA });

    expansion.setExpanded(target, true);
    expansion.reset();
    expect(expansion.setExpanded(target, false)).toEqual({
      expanded: false,
      fallback: false,
    });
    expect(target.applied).toHaveLength(1);
  });

  it("clamps the restored width and x to the current work area", () => {
    let workArea: BoundsRect = { ...WORK_AREA };
    const target = new FakeBoundsTarget({ x: 1200, y: 0, width: 700, height: 700 });
    const expansion = new ChatWindowExpansion({ workAreaFor: () => workArea });

    expansion.setExpanded(target, true);
    workArea = { x: 0, y: 0, width: 1000, height: 1040 };
    expansion.setExpanded(target, false);

    expect(target.bounds.width).toBe(700);
    expect(target.bounds.x).toBe(300);
  });

  it("queries the work area for the window's current bounds", () => {
    const target = new FakeBoundsTarget({ x: 40, y: 10, width: 800, height: 600 });
    const workAreaFor = vi.fn(() => WORK_AREA);
    const expansion = new ChatWindowExpansion({ workAreaFor });

    expansion.setExpanded(target, true);
    expect(workAreaFor).toHaveBeenCalledWith({ x: 40, y: 10, width: 800, height: 600 });
  });
});
