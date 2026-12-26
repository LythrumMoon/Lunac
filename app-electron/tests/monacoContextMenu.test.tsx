// @vitest-environment jsdom
/**
 * F2：Lunac 自定义中文右键菜单。
 *
 * Monaco 自带的英文菜单被 `contextmenu: false` 关掉，改由 `MonacoContextMenu`
 * 渲染。这里只测菜单本身：条目齐全、按状态禁用、Esc / 外部点击 / 滚动 / 缩放
 * 都能收起。
 */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { MonacoContextMenu } from "../src/renderer/windows/preview/MonacoContextMenu";

afterEach(cleanup);

const ITEM_IDS = [
  "quote",
  "explain",
  "refactor",
  "copy",
  "copyRef",
  "selectAll",
  "reveal",
] as const;

const renderMenu = (props: Partial<Parameters<typeof MonacoContextMenu>[0]> = {}) => {
  const onAction = vi.fn();
  const onClose = vi.fn();
  render(
    <MonacoContextMenu x={120} y={90} hasSelection onAction={onAction} onClose={onClose} {...props} />,
  );
  return { onAction, onClose };
};

describe("Lunac Monaco context menu", () => {
  it("renders the Chinese AI-first items, no emoji", () => {
    renderMenu();
    const labels = screen.getAllByRole("menuitem").map((item) => item.textContent ?? "");
    expect(labels.join("|")).toContain("引用选中代码到对话");
    expect(labels.join("|")).toContain("让 AI 解释选中代码");
    expect(labels.join("|")).toContain("让 AI 重构选中代码");
    expect(labels.join("|")).toContain("复制路径与行号");
    expect(labels.join("|")).toContain("在资源管理器中打开");
    // 只有线性 SVG，没有 emoji。
    expect(document.body.textContent ?? "").not.toMatch(/\p{Extended_Pictographic}/u);
  });

  it("offers 保存 (Ctrl+S) only while editing", () => {
    renderMenu({ editable: false });
    expect(screen.queryByTestId("monaco-menu-save")).toBeNull();
    cleanup();

    renderMenu({ editable: true, dirty: true });
    const save = screen.getByTestId("monaco-menu-save");
    expect(save.textContent).toContain("保存 (Ctrl+S)");
    expect((save as HTMLButtonElement).disabled).toBe(false);
  });

  it("disables the selection actions without a selection", () => {
    renderMenu({ hasSelection: false });
    for (const id of ["quote", "explain", "refactor", "copy", "copyRef"]) {
      expect((screen.getByTestId(`monaco-menu-${id}`) as HTMLButtonElement).disabled).toBe(true);
    }
    expect((screen.getByTestId("monaco-menu-selectAll") as HTMLButtonElement).disabled).toBe(false);
  });

  it("reports the clicked action and closes", () => {
    const { onAction, onClose } = renderMenu();
    fireEvent.click(screen.getByTestId("monaco-menu-explain"));
    expect(onAction).toHaveBeenCalledWith("explain");
    expect(onClose).toHaveBeenCalled();
  });

  it("closes on Escape, outside click, scroll and resize", () => {
    const { onClose } = renderMenu();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    fireEvent.mouseDown(document.body);
    expect(onClose).toHaveBeenCalledTimes(2);

    fireEvent.scroll(window);
    expect(onClose).toHaveBeenCalledTimes(3);

    fireEvent(window, new Event("resize"));
    expect(onClose).toHaveBeenCalledTimes(4);
  });

  it("keeps every menu item id wired", () => {
    renderMenu({ editable: true, dirty: true });
    for (const id of ITEM_IDS) {
      expect(screen.getByTestId(`monaco-menu-${id}`)).toBeTruthy();
    }
  });
});
