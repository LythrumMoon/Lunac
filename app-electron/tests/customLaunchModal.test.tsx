// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CustomLaunchModal } from "../src/renderer/windows/launcher/CustomLaunchModal";
import {
  CUSTOM_LAUNCH_BUILTIN,
  CUSTOM_LAUNCH_STORAGE_KEY,
  addCustomLaunch,
  customLaunchResult,
  loadCustomLaunches,
  parseCustomKeywords,
  saveCustomLaunches,
  updateCustomLaunch,
  type CustomLaunchEntry,
} from "../src/renderer/windows/launcher/customLaunches";

const ENTRY: CustomLaunchEntry = {
  id: "custom-launch:d:/tools/code.exe",
  name: "编辑器",
  target: "D:/tools/Code.exe",
  args: "--new-window",
  keywords: ["zd", "editor"],
  delayMs: 500,
};

beforeEach(() => {
  localStorage.clear();
});

afterEach(cleanup);

describe("custom launch store", () => {
  it("splits trigger keywords on commas, semicolons and newlines", () => {
    expect(parseCustomKeywords("zd，编辑器; editor\nZD")).toEqual(["zd", "编辑器", "editor"]);
  });

  it("round-trips keywords and delay through localStorage", () => {
    const { entries, added } = addCustomLaunch([], {
      name: "编辑器",
      target: "D:/tools/Code.exe",
      args: "--new-window",
      keywords: ["zd", "editor"],
      delayMs: 500,
    });
    expect(added?.keywords).toEqual(["zd", "editor"]);
    expect(added?.delayMs).toBe(500);
    saveCustomLaunches(entries);
    const reloaded = loadCustomLaunches();
    expect(reloaded).toHaveLength(1);
    expect(reloaded[0].keywords).toEqual(["zd", "editor"]);
    expect(reloaded[0].delayMs).toBe(500);
    expect(localStorage.getItem(CUSTOM_LAUNCH_STORAGE_KEY)).toContain("D:/tools/Code.exe");
  });

  it("rejects duplicate targets and updates an entry in place", () => {
    const first = addCustomLaunch([], { name: "编辑器", target: "D:/tools/Code.exe" });
    const duplicate = addCustomLaunch(first.entries, { name: "另一个", target: "D:/tools/Code.exe" });
    expect(duplicate.added).toBeNull();
    expect(duplicate.entries).toHaveLength(1);

    const { entries, updated } = updateCustomLaunch(first.entries, first.added!.id, {
      name: "编辑器（新）",
      target: "D:/tools/Code.exe",
      keywords: ["zd"],
    });
    expect(updated?.name).toBe("编辑器（新）");
    expect(entries).toHaveLength(1);
    expect(entries[0].keywords).toEqual(["zd"]);
    // 不存在的 id 不得新建条目。
    expect(updateCustomLaunch(entries, "custom-launch:missing", {
      name: "x",
      target: "y",
    }).updated).toBeNull();
  });

  it("exposes the builtin entry for ziding / 自定义启动", () => {
    expect(CUSTOM_LAUNCH_BUILTIN.keywords).toContain("ziding");
    expect(CUSTOM_LAUNCH_BUILTIN.keywords).toContain("自定义启动");
    const row = customLaunchResult(ENTRY);
    expect(row.keywords).toEqual(expect.arrayContaining(["zd", "editor", "编辑器"]));
  });
});

describe("CustomLaunchModal", () => {
  const setup = (entries: CustomLaunchEntry[] = []) => {
    const handlers = {
      onAdd: vi.fn(() => true),
      onUpdate: vi.fn(() => true),
      onRemove: vi.fn(),
      onRun: vi.fn(),
      onClose: vi.fn(),
      onPickFile: vi.fn(async () => "D:/picked/tool.exe"),
    };
    render(<CustomLaunchModal entries={entries} {...handlers} />);
    return handlers;
  };

  it("renders an empty state and creates an entry from the standalone editor", () => {
    const handlers = setup();
    expect(screen.getByTestId("launcher-custom-launch")).toBeTruthy();
    expect(screen.getByText(/还没有自定义启动项/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "+ 新增启动项" }));
    fireEvent.change(screen.getByLabelText("名称"), { target: { value: "终端" } });
    fireEvent.change(screen.getByLabelText("触发关键词"), { target: { value: "zd, term" } });
    fireEvent.change(screen.getByLabelText("目标路径或命令"), {
      target: { value: "wt.exe" },
    });
    fireEvent.change(screen.getByLabelText("启动参数（可选）"), { target: { value: "-d ." } });
    fireEvent.change(screen.getByLabelText("延迟 ms（可选）"), { target: { value: "300" } });
    fireEvent.click(screen.getByRole("button", { name: "新增" }));

    expect(handlers.onAdd).toHaveBeenCalledWith({
      name: "终端",
      target: "wt.exe",
      args: "-d .",
      keywords: ["zd", "term"],
      delayMs: 300,
    });
  });

  it("filters rows and edits an existing entry", () => {
    const handlers = setup([ENTRY]);
    expect(screen.getByText("编辑器")).toBeTruthy();
    expect(screen.getByText(/zd \/ editor/)).toBeTruthy();

    fireEvent.change(screen.getByLabelText("搜索启动项"), { target: { value: "没有这个" } });
    expect(screen.queryByText("编辑器")).toBeNull();
    fireEvent.change(screen.getByLabelText("搜索启动项"), { target: { value: "editor" } });
    expect(screen.getByText("编辑器")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "编辑" }));
    expect((screen.getByLabelText("名称") as HTMLInputElement).value).toBe("编辑器");
    fireEvent.change(screen.getByLabelText("名称"), { target: { value: "编辑器 Pro" } });
    fireEvent.click(screen.getByRole("button", { name: "保存修改" }));
    expect(handlers.onUpdate).toHaveBeenCalledWith(ENTRY.id, {
      name: "编辑器 Pro",
      target: "D:/tools/Code.exe",
      args: "--new-window",
      keywords: ["zd", "editor"],
      delayMs: 500,
    });
  });

  it("runs, removes and picks a target file through the host picker", async () => {
    const handlers = setup([ENTRY]);
    fireEvent.click(screen.getByRole("button", { name: "运行" }));
    expect(handlers.onRun).toHaveBeenCalledWith(ENTRY);

    fireEvent.click(screen.getByRole("button", { name: "删除" }));
    expect(handlers.onRemove).toHaveBeenCalledWith(ENTRY.id);

    fireEvent.click(screen.getByRole("button", { name: "+ 新增启动项" }));
    fireEvent.click(screen.getByRole("button", { name: "选择文件" }));
    await waitFor(() => expect(handlers.onPickFile).toHaveBeenCalled());
    await waitFor(() =>
      expect((screen.getByLabelText("目标路径或命令") as HTMLInputElement).value).toBe(
        "D:/picked/tool.exe",
      ),
    );
    // 名称留空时用文件名兜底，省一次手输。
    expect((screen.getByLabelText("名称") as HTMLInputElement).value).toBe("tool.exe");
  });
});
