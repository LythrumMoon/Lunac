// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ApprovalDock,
  type ApprovalRequest,
} from "../src/renderer/windows/chat/ApprovalDock";
import { ChecklistUserBubble, ConvergedTaskCard } from "../src/renderer/windows/chat/ConvergedTaskCard";
import { DockedStatusStrip } from "../src/renderer/windows/chat/DockedStatusStrip";
import { ConvergedPlanController } from "../src/renderer/windows/chat/IntentOrchestrator";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("ApprovalDock", () => {
  it("approves or denies an in-place tool request while keeping Stop", () => {
    const onSubmit = vi.fn();
    const onStop = vi.fn();
    render(
      <ApprovalDock
        running
        onStop={onStop}
        onSubmit={onSubmit}
        requests={[
          {
            id: "a1",
            kind: "tool",
            title: "Run tests",
            command: "npm test",
            description: "The agent wants to run the suite.",
          },
        ]}
      />,
    );
    expect(screen.getByText("Run tests")).toBeTruthy();
    expect(screen.getByText("npm test")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "允许" }));
    expect(onSubmit).toHaveBeenCalledWith("a1", "allow");

    cleanup();
    render(
      <ApprovalDock
        running
        onStop={onStop}
        onSubmit={onSubmit}
        requests={[{ id: "a2", kind: "tool", title: "Delete file" }]}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "拒绝" }));
    expect(onSubmit).toHaveBeenCalledWith("a2", "deny");
    expect(screen.getByRole("button", { name: "停止" })).toBeTruthy();
  });

  it("walks a multi-page AskUserQuestion and submits all answers", () => {
    const onSubmit = vi.fn();
    const onStop = vi.fn();
    const request: ApprovalRequest = {
      id: "q1",
      kind: "question",
      title: "Clarify the task",
      pages: [
        {
          id: "page1",
          title: "Choose a scope",
          options: [
            { id: "a", label: "Only chat", description: "Minimal" },
            { id: "b", label: "Chat + tests" },
          ],
        },
        {
          id: "page2",
          title: "Choose a style",
          options: [
            { id: "x", label: "Antigravity" },
            { id: "y", label: "Classic" },
          ],
        },
      ],
    };
    render(<ApprovalDock running onStop={onStop} onSubmit={onSubmit} requests={[request]} />);
    expect(screen.getByText("1 / 2")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /Only chat/ }));
    fireEvent.click(screen.getByRole("button", { name: "下一页" }));

    expect(screen.getByText("2 / 2")).toBeTruthy();
    expect(screen.getByRole("button", { name: "停止" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /Antigravity/ }));
    fireEvent.click(screen.getByRole("button", { name: "提交" }));
    expect(onSubmit).toHaveBeenCalledWith("q1", "allow", {
      answers: { page1: ["a"], page2: ["x"] },
    });
  });

  it("renders nothing when there are no pending requests", () => {
    const { container } = render(<ApprovalDock requests={[]} />);
    expect(container.firstChild).toBeNull();
  });
});

describe("DockedStatusStrip", () => {
  it("collapses to nothing when both queues are empty", () => {
    const { container } = render(<DockedStatusStrip todoCount={0} backgroundCount={0} />);
    expect(container.firstChild).toBeNull();
  });

  it("shows only non-empty pills and the active panel without a gap", () => {
    const onToggle = vi.fn();
    const onStop = vi.fn();
    render(
      <DockedStatusStrip
        todoCount={2}
        backgroundCount={1}
        active="todo"
        onToggle={onToggle}
        onStop={onStop}
        todoContent={<div>todo list</div>}
        backgroundContent={<div>background list</div>}
      />,
    );
    const strip = document.querySelector<HTMLElement>(".lunac-dock-strip")!;
    expect(strip).toBeTruthy();
    expect(screen.getByText("todo list")).toBeTruthy();
    expect(screen.queryByText("background list")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /待办/ }));
    expect(onToggle).toHaveBeenCalledWith("todo");
    fireEvent.click(screen.getByRole("button", { name: /后台/ }));
    expect(onToggle).toHaveBeenCalledWith("background");
    fireEvent.click(screen.getByRole("button", { name: "停止" }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });
});

describe("ConvergedTaskCard", () => {
  it("pauses the countdown on hover and dispatches immediately on click", () => {
    vi.useFakeTimers();
    const dispatch = vi.fn();
    const controller = new ConvergedPlanController();
    controller.stage("1. add store\n2. add tests", [], dispatch);
    render(<ConvergedTaskCard controller={controller} />);

    expect(screen.getByText(/已自动整理为 2 项微工单/)).toBeTruthy();
    expect(screen.getByText("5s 后自动执行")).toBeTruthy();
    const card = document.querySelector(".lunac-converged-card")!;
    fireEvent.mouseEnter(card);
    expect(screen.getByText("已暂停 · 可继续补充发送")).toBeTruthy();
    fireEvent.mouseLeave(card);
    expect(screen.getByText("5s 后自动执行")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "取消 add store" }));
    expect(screen.getByText(/已自动整理为 1 项微工单/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "立即执行" }));
    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch.mock.calls[0][0]).toContain("请按微工单逐项执行");
    controller.dispose();
  });

  it("shows the raw prompt of a checklist bubble only on hover", () => {
    render(
      <ChecklistUserBubble items={["add store", "add tests"]} rawPrompt="secret raw prompt" />,
    );
    expect(screen.getByText("微工单 · 2 项")).toBeTruthy();
    expect(screen.getByText("add store")).toBeTruthy();
    expect(screen.queryByText("secret raw prompt")).toBeNull();
    fireEvent.mouseEnter(document.querySelector(".lunac-checklist-bubble")!);
    expect(screen.getByText("原始消息")).toBeTruthy();
    expect(screen.getByText("secret raw prompt")).toBeTruthy();
    fireEvent.mouseLeave(document.querySelector(".lunac-checklist-bubble")!);
    expect(screen.queryByText("secret raw prompt")).toBeNull();
  });
});
