import { describe, expect, it } from "vitest";

import {
  decodePreviewState,
  encodePreviewState,
  WORKSPACE_TAB,
} from "../src/renderer/windows/preview/PreviewPanel";
import {
  reorderPreviewTabs,
  tabTitleFromPath,
  type PreviewTab,
} from "../src/renderer/windows/preview/TabBar";

const fileA: PreviewTab = { id: "file:a", title: "a.ts", kind: "file", target: "D:/p/a.ts" };
const fileB: PreviewTab = { id: "file:b", title: "b.ts", kind: "file", target: "D:/p/b.ts" };

describe("preview tab state", () => {
  it("encodes only rebuildable tabs and keeps the workspace tab", () => {
    const state = encodePreviewState([fileA, { ...fileB }], fileB.id);
    expect(state.tabs.map((tab) => tab.id)).toEqual([WORKSPACE_TAB.id, fileA.id, fileB.id]);
    expect(state.active).toBe(fileB.id);

    const fallback = encodePreviewState([fileA], "missing");
    expect(fallback.active).toBe(WORKSPACE_TAB.id);
  });

  it("decodes valid state and repairs missing workspace / active tab", () => {
    const decoded = decodePreviewState({
      tabs: [fileA, { id: "", title: "bad", kind: "file" }, { id: "x", title: "x", kind: "change" }],
      active: "file:a",
    });
    expect(decoded.tabs[0].id).toBe(WORKSPACE_TAB.id);
    expect(decoded.tabs).toHaveLength(2);
    expect(decoded.active).toBe("file:a");

    expect(decodePreviewState("not json").tabs).toEqual([WORKSPACE_TAB]);
    expect(decodePreviewState(null).active).toBe(WORKSPACE_TAB.id);
    expect(decodePreviewState({ tabs: [fileA] }).active).toBe(WORKSPACE_TAB.id);
  });

  it("reorders movable tabs but never moves or targets workspace", () => {
    const tabs = [WORKSPACE_TAB, fileA, fileB];
    expect(reorderPreviewTabs(tabs, 2, 1).map((tab) => tab.id)).toEqual([
      WORKSPACE_TAB.id,
      fileB.id,
      fileA.id,
    ]);
    expect(reorderPreviewTabs(tabs, 1, 0).map((tab) => tab.id)).toEqual([
      WORKSPACE_TAB.id,
      fileA.id,
      fileB.id,
    ]);
    expect(reorderPreviewTabs(tabs, 0, 2).map((tab) => tab.id)).toEqual([
      WORKSPACE_TAB.id,
      fileA.id,
      fileB.id,
    ]);
  });

  it("derives a tab title from either separator", () => {
    expect(tabTitleFromPath("D:\\work\\src\\a.ts")).toBe("a.ts");
    expect(tabTitleFromPath("/home/user/b.ts")).toBe("b.ts");
  });
});
