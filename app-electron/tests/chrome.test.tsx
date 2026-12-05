// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { Toast, ToastViewport, type ToastItem } from "../src/renderer/components/Toast";
import { WindowHeader } from "../src/renderer/components/WindowHeader";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("WindowHeader", () => {
  it("renders the 40px drag header with title and unified controls", () => {
    render(
      <WindowHeader
        title="AI 助手"
        pinned
        onTogglePin={() => undefined}
        onMinimize={() => undefined}
        onClose={() => undefined}
      />,
    );
    const header = document.querySelector(".lunac-window-header");
    expect(header).not.toBeNull();
    expect(header?.getAttribute("data-pinned")).toBe("true");
    expect(screen.getByText("AI 助手")).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "置顶" }).getAttribute("aria-pressed"),
    ).toBe("true");
    expect(screen.getByRole("button", { name: "最小化" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "关闭" })).toBeTruthy();
  });

  it("wires pin, minimize and close callbacks", () => {
    const onTogglePin = vi.fn();
    const onMinimize = vi.fn();
    const onClose = vi.fn();
    render(
      <WindowHeader
        title="音乐"
        onTogglePin={onTogglePin}
        onMinimize={onMinimize}
        onClose={onClose}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "置顶" }));
    fireEvent.click(screen.getByRole("button", { name: "最小化" }));
    fireEvent.click(screen.getByRole("button", { name: "关闭" }));
    expect(onTogglePin).toHaveBeenCalledTimes(1);
    expect(onMinimize).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("keeps close red only while hovered", () => {
    render(<WindowHeader title="预览" onClose={() => undefined} />);
    const close = screen.getByRole("button", { name: "关闭" });
    fireEvent.mouseEnter(close);
    const label = screen.getByText("关闭", { selector: ".lunac-hover-reveal__label" });
    expect(label.style.color).toBe("var(--lunac-danger)");
  });
});

const infoToast: ToastItem = { id: 7, message: "已复制命令", severity: "info", duration: 3000 };

describe("Toast", () => {
  it("auto-dismisses after its duration", () => {
    vi.useFakeTimers();
    const onDismiss = vi.fn();
    render(<Toast item={infoToast} onDismiss={onDismiss} />);
    expect(screen.getByRole("status").textContent).toContain("已复制命令");
    expect(onDismiss).not.toHaveBeenCalled();
    act(() => {
      vi.advanceTimersByTime(3000);
    });
    expect(onDismiss).toHaveBeenCalledWith(7);
  });

  it("dismisses immediately from the close button", () => {
    const onDismiss = vi.fn();
    render(<Toast item={infoToast} onDismiss={onDismiss} />);
    fireEvent.click(screen.getByRole("button", { name: "关闭提示" }));
    expect(onDismiss).toHaveBeenCalledWith(7);
    expect(screen.getByRole("status").getAttribute("data-severity")).toBe("info");
  });

  it("renders a stack with per-severity markers", () => {
    render(
      <ToastViewport
        toasts={[
          { ...infoToast, id: 1, severity: "success", message: "已完成" },
          { ...infoToast, id: 2, severity: "danger", message: "失败", duration: 0 },
        ]}
        onDismiss={() => undefined}
      />,
    );
    const toasts = document.querySelectorAll(".lunac-toast");
    expect(toasts).toHaveLength(2);
    expect(toasts[0].getAttribute("data-severity")).toBe("success");
    expect(toasts[1].getAttribute("data-severity")).toBe("danger");
  });
});
