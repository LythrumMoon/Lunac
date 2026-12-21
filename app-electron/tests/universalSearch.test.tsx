// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  BUILTIN_COMMANDS,
  SOURCE_LABELS,
  UniversalSearch,
  buildUniversalSearchItems,
  filterUniversalSearch,
  isUniversalSearchShortcut,
  scoreUniversalSearchItem,
  type UniversalSearchItem,
  type UniversalSearchSources,
} from "../src/renderer/components/UniversalSearch";

afterEach(cleanup);

const sources: UniversalSearchSources = {
  sessions: [
    { id: "s1", title: "Refactor preview panel", workspace: "D:/work/lunac" },
    { id: "s2", title: "Fix installer layout", workspace: "D:/work/lunac" },
  ],
  files: [
    { path: "D:/work/lunac/src/renderer/windows/preview/PreviewPanel.tsx" },
    { path: "D:/work/lunac/src/renderer/windows/chat/ChatStream.tsx" },
  ],
  hunks: [
    {
      path: "D:/work/lunac/src/renderer/windows/preview/PreviewPanel.tsx",
      lines: [
        { kind: "same", text: "unchanged", oldLine: 1, newLine: 1 },
        { kind: "add", text: "const universalSearch = true;", newLine: 42 },
        { kind: "del", text: "const legacySearch = false;", oldLine: 43 },
      ],
    },
  ],
};

describe("universal search index", () => {
  it("indexes all four sources", () => {
    const items = buildUniversalSearchItems(sources);
    const kinds = new Set(items.map((item) => item.source));
    expect(kinds).toEqual(new Set(["session", "file", "command", "hunk"]));
    expect(items.filter((item) => item.source === "session")).toHaveLength(2);
    expect(items.filter((item) => item.source === "file")).toHaveLength(2);
    expect(items.filter((item) => item.source === "command")).toHaveLength(
      BUILTIN_COMMANDS.length,
    );
    expect(items.filter((item) => item.source === "hunk")).toHaveLength(2);
  });

  it("can omit built-in commands", () => {
    const items = buildUniversalSearchItems({ ...sources, includeCommands: false });
    expect(items.some((item) => item.source === "command")).toBe(false);
  });

  it("keeps new-side line numbers for added hunks and old-side for deletions", () => {
    const hunks = buildUniversalSearchItems(sources).filter(
      (item) => item.source === "hunk",
    );
    expect(hunks.map((item) => item.line)).toEqual([42, 43]);
    expect(hunks[0].title).toBe("+const universalSearch = true;");
    expect(hunks[1].title).toBe("-const legacySearch = false;");
  });

  it("filters each source by its own text", () => {
    const items = buildUniversalSearchItems(sources);
    expect(filterUniversalSearch(items, "Refactor").map((item) => item.source)).toEqual([
      "session",
    ]);
    expect(filterUniversalSearch(items, "ChatStream").map((item) => item.source)).toEqual([
      "file",
    ]);
    expect(filterUniversalSearch(items, "terminal").map((item) => item.source)).toEqual([
      "command",
    ]);
    expect(filterUniversalSearch(items, "legacySearch").map((item) => item.source)).toEqual([
      "hunk",
    ]);
  });

  it("requires every token and ranks exact title hits first", () => {
    const items = buildUniversalSearchItems(sources);
    expect(filterUniversalSearch(items, "preview panel")).not.toHaveLength(0);
    expect(filterUniversalSearch(items, "preview nonexistent")).toHaveLength(0);

    const exact: UniversalSearchItem = {
      id: "file:exact",
      source: "file",
      title: "terminal",
      subtitle: "D:/terminal",
    };
    const loose: UniversalSearchItem = {
      id: "command:terminal",
      source: "command",
      title: "Open Terminal",
      subtitle: "打开终端",
    };
    expect(scoreUniversalSearchItem(exact, "terminal")).toBeGreaterThan(
      scoreUniversalSearchItem(loose, "terminal"),
    );
  });

  it("returns the full list for an empty query", () => {
    const items = buildUniversalSearchItems(sources);
    expect(filterUniversalSearch(items, "   ")).toHaveLength(items.length);
  });

  it("recognises Ctrl+P and Cmd+P but not Alt+P", () => {
    const base = { key: "p", ctrlKey: false, metaKey: false, altKey: false };
    expect(isUniversalSearchShortcut({ ...base, ctrlKey: true })).toBe(true);
    expect(isUniversalSearchShortcut({ ...base, metaKey: true })).toBe(true);
    expect(isUniversalSearchShortcut({ ...base, ctrlKey: true, altKey: true })).toBe(false);
    expect(isUniversalSearchShortcut({ ...base, key: "k", ctrlKey: true })).toBe(false);
  });

  it("indexes side chats as their own source with a 侧对话 label", () => {
    expect(SOURCE_LABELS["side-chat"]).toBe("侧对话");
    const withSideChats = buildUniversalSearchItems({
      ...sources,
      sideChats: [
        { id: "sc-1", title: "为什么这里会黑", sourceSessionTitle: "排查桌宠剪影" },
        { id: "sc-2", title: "独立的旁问" },
      ],
    });
    const rows = withSideChats.filter((item) => item.source === "side-chat");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toMatchObject({
      id: "side-chat:sc-1",
      source: "side-chat",
      title: "为什么这里会黑",
      subtitle: "来自：排查桌宠剪影",
      sideChatId: "sc-1",
    });
    expect(rows[1].subtitle).toBe("侧对话");
    expect(rows[0].keywords).toContain("侧对话");
  });

  it("finds side chats by title and by the 旁问 keyword", () => {
    const items = buildUniversalSearchItems({
      ...sources,
      sideChats: [{ id: "sc-1", title: "为什么这里会黑", sourceSessionTitle: "排查桌宠剪影" }],
    });
    const byTitle = filterUniversalSearch(items, "为什么这里会黑");
    expect(byTitle[0]).toMatchObject({ source: "side-chat", sideChatId: "sc-1" });
    const byKeyword = filterUniversalSearch(items, "旁问");
    expect(byKeyword.some((item) => item.sideChatId === "sc-1")).toBe(true);
  });
});

describe("UniversalSearch overlay", () => {
  const items = buildUniversalSearchItems(sources);

  it("filters live and selects with the keyboard", () => {
    const onSelect = vi.fn();
    const onClose = vi.fn();
    render(
      <UniversalSearch open items={items} onSelect={onSelect} onClose={onClose} />,
    );
    const input = screen.getByRole("combobox", { name: "全局搜索输入" });
    fireEvent.change(input, { target: { value: "installer" } });
    expect(screen.getByText("Fix installer layout")).toBeTruthy();
    expect(screen.queryByText("Refactor preview panel")).toBeNull();

    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onSelect).toHaveBeenCalledWith(
      expect.objectContaining({ source: "session", sessionId: "s2" }),
    );
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closes on Escape and on backdrop click", () => {
    const onClose = vi.fn();
    const { rerender } = render(
      <UniversalSearch open items={items} onSelect={() => undefined} onClose={onClose} />,
    );
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "关闭搜索" }));
    expect(onClose).toHaveBeenCalledTimes(2);

    rerender(
      <UniversalSearch
        open={false}
        items={items}
        onSelect={() => undefined}
        onClose={onClose}
      />,
    );
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("selects a result with the mouse", () => {
    const onSelect = vi.fn();
    render(
      <UniversalSearch open items={items} onSelect={onSelect} onClose={() => undefined} />,
    );
    fireEvent.click(screen.getByText("Terminal"));
    expect(onSelect).toHaveBeenCalledWith(
      expect.objectContaining({ source: "command", command: "terminal" }),
    );
  });
});
