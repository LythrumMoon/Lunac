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

  it("keeps the page controls in the title row and always appends a custom answer", () => {
    const onSubmit = vi.fn();
    const request: ApprovalRequest = {
      id: "q2",
      kind: "question",
      title: "Pick one",
      pages: [
        {
          id: "page1",
          title: "Choose a scope",
          options: [
            { id: "a", label: "Only chat" },
            { id: "b", label: "Chat + tests" },
          ],
        },
      ],
    };
    render(
      <ApprovalDock
        running
        onStop={() => undefined}
        onSubmit={onSubmit}
        requests={[request]}
      />,
    );

    // 翻页图标在标题行、紧挨页码；右下角只剩「提交」与「停止」。
    expect(screen.getByText("1 / 1")).toBeTruthy();
    expect(screen.getByRole("button", { name: "上一页" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "下一页" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "提交" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "停止" })).toBeTruthy();

    // 无论模型给了几个选项，末项恒定是「其他（自定义补充）」。
    const custom = screen.getByTestId("approval-custom-option");
    expect(custom.textContent).toBe("其他（自定义补充）");
    expect(screen.queryByTestId("approval-custom-input")).toBeNull();

    fireEvent.click(custom);
    fireEvent.change(screen.getByTestId("approval-custom-input"), {
      target: { value: "只要纯文本，不要图表" },
    });
    fireEvent.click(screen.getByRole("button", { name: "提交" }));
    expect(onSubmit).toHaveBeenCalledWith("q2", "allow", {
      answers: { page1: ["只要纯文本，不要图表"] },
    });
  });

  it("renders nothing when there are no pending requests", () => {
    const { container } = render(<ApprovalDock requests={[]} />);
    expect(container.firstChild).toBeNull();
  });

  it("offers allow once / allow this directory for session / deny on outside-workspace requests", () => {
    const onSubmit = vi.fn();
    render(
      <ApprovalDock
        onSubmit={onSubmit}
        requests={[
          {
            id: "out-1",
            kind: "tool",
            title: "请求执行 Edit",
            command: "D:\\outside\\file.txt",
            outsideWorkspace: true,
          },
        ]}
      />,
    );
    const card = document.querySelector(".lunac-approval") as HTMLElement;
    expect(card.getAttribute("data-outside-workspace")).toBe("true");

    fireEvent.click(screen.getByRole("button", { name: "允许一次" }));
    expect(onSubmit).toHaveBeenLastCalledWith("out-1", "allow");

    fireEvent.click(screen.getByRole("button", { name: "本次会话允许该目录" }));
    expect(onSubmit).toHaveBeenLastCalledWith("out-1", "allow", {
      sessionAllowOutsideWorkspace: true,
    });

    fireEvent.click(screen.getByRole("button", { name: "拒绝" }));
    expect(onSubmit).toHaveBeenLastCalledWith("out-1", "deny");
  });
});

describe("ApprovalDock multi-page approvals", () => {
  const pending: ApprovalRequest[] = [
    { id: "c1", kind: "tool", title: "Run build", command: "npm run build" },
    { id: "c2", kind: "tool", title: "Run tests", command: "npm test" },
    { id: "c3", kind: "tool", title: "Format files", command: "npx prettier --write ." },
  ];

  it("paginates one request per page with < 1 / N > controls", () => {
    const onSubmit = vi.fn();
    render(<ApprovalDock requests={pending} onSubmit={onSubmit} />);

    expect(screen.getByText("1 / 3")).toBeTruthy();
    expect(screen.getByText("Run build")).toBeTruthy();
    expect(screen.queryByText("Run tests")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "下一条" }));
    expect(screen.getByText("2 / 3")).toBeTruthy();
    expect(screen.getByText("Run tests")).toBeTruthy();
    expect(screen.queryByText("Run build")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "下一条" }));
    expect(screen.getByText("3 / 3")).toBeTruthy();
    expect(screen.getByRole("button", { name: "下一条" })).toHaveProperty("disabled", true);

    fireEvent.click(screen.getByRole("button", { name: "上一条" }));
    expect(screen.getByText("2 / 3")).toBeTruthy();
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("folds the batch summary, pager and 全部通过 under the card header", () => {
    render(<ApprovalDock requests={pending} onSubmit={vi.fn()} />);
    const card = document.querySelector(".lunac-approval") as HTMLElement;
    const header = card.querySelector(".lunac-approval__bar") as HTMLElement;
    // Batch 1: the strip used to float above the cards in its own row.
    expect(document.querySelector(".lunac-approval-dock__bar")).toBeNull();
    expect(header.textContent).toContain("3 条待审批命令");
    expect(header.querySelector(".lunac-approval__pager")).not.toBeNull();
    expect(header.querySelector(".lunac-approval__batch")).not.toBeNull();
    expect(header.textContent).toContain("1 / 3");
    expect(header.querySelectorAll(".lunac-approval__bulk")).toHaveLength(2);
  });

  it("loops 全部通过 over every pending request when no batch callback is given", () => {
    const onSubmit = vi.fn();
    render(<ApprovalDock requests={pending} onSubmit={onSubmit} />);
    fireEvent.click(screen.getAllByRole("button", { name: "全部通过" })[0]);
    expect(onSubmit.mock.calls).toEqual([
      ["c1", "allow"],
      ["c2", "allow"],
      ["c3", "allow"],
    ]);
  });

  it("loops 全部拒绝 over every pending request when no batch callback is given", () => {
    const onSubmit = vi.fn();
    render(<ApprovalDock requests={pending} onSubmit={onSubmit} />);
    fireEvent.click(screen.getAllByRole("button", { name: "全部拒绝" })[0]);
    expect(onSubmit.mock.calls).toEqual([
      ["c1", "deny"],
      ["c2", "deny"],
      ["c3", "deny"],
    ]);
  });

  it("prefers the dedicated batch callbacks when the host passes them", () => {
    const onSubmit = vi.fn();
    const onAllowAll = vi.fn();
    const onDenyAll = vi.fn();
    render(
      <ApprovalDock
        requests={pending}
        onSubmit={onSubmit}
        onAllowAll={onAllowAll}
        onDenyAll={onDenyAll}
      />,
    );
    fireEvent.click(screen.getAllByRole("button", { name: "全部通过" })[0]);
    expect(onAllowAll).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getAllByRole("button", { name: "全部拒绝" })[0]);
    expect(onDenyAll).toHaveBeenCalledTimes(1);
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("shows 单个允许 / 单个拒绝 / 单个不再提醒 on a paginated page", () => {
    const onSubmit = vi.fn();
    render(<ApprovalDock requests={pending} onSubmit={onSubmit} />);

    fireEvent.click(screen.getByRole("button", { name: "单个允许" }));
    expect(onSubmit).toHaveBeenLastCalledWith("c1", "allow");

    fireEvent.click(screen.getByRole("button", { name: "下一条" }));
    fireEvent.click(screen.getByRole("button", { name: "单个拒绝" }));
    expect(onSubmit).toHaveBeenLastCalledWith("c2", "deny");

    fireEvent.click(screen.getByRole("button", { name: "单个不再提醒" }));
    expect(onSubmit).toHaveBeenLastCalledWith("c2", "allow", { alwaysAllow: true });
  });

  it("routes 单个不再提醒 through onAllowAlways when provided", () => {
    const onAllowAlways = vi.fn();
    const onSubmit = vi.fn();
    render(
      <ApprovalDock requests={pending} onSubmit={onSubmit} onAllowAlways={onAllowAlways} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "单个不再提醒" }));
    expect(onAllowAlways).toHaveBeenCalledWith("c1");
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("clamps the page index when the request list shrinks", () => {
    const { rerender } = render(<ApprovalDock requests={pending} />);
    fireEvent.click(screen.getByRole("button", { name: "下一条" }));
    fireEvent.click(screen.getByRole("button", { name: "下一条" }));
    expect(screen.getByText("3 / 3")).toBeTruthy();

    rerender(<ApprovalDock requests={[pending[0]]} />);
    expect(screen.queryByText("3 / 3")).toBeNull();
    expect(screen.getByText("Run build")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "全部通过" })).toBeNull();
  });
});

describe("DockedStatusStrip", () => {
  it("collapses to nothing when the background queue is empty", () => {
    const { container } = render(<DockedStatusStrip backgroundCount={0} />);
    expect(container.firstChild).toBeNull();
  });

  // Item 6: todo lives inline in the conversation turn, so the docked strip is
  // background-only and must never render a 待办 pill again.
  it("shows the background pill and panel without a 待办 entry", () => {
    const onToggle = vi.fn();
    const onStop = vi.fn();
    render(
      <DockedStatusStrip
        backgroundCount={1}
        active="background"
        onToggle={onToggle}
        onStop={onStop}
        backgroundContent={<div>background list</div>}
      />,
    );
    const strip = document.querySelector<HTMLElement>(".lunac-dock-strip")!;
    expect(strip).toBeTruthy();
    expect(screen.queryByRole("button", { name: /待办/ })).toBeNull();
    expect(screen.getByText("background list")).toBeTruthy();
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
