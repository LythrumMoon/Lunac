// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { TaskStatusBar } from "../src/renderer/windows/chat/TaskStatusBar";
import type { TodoItem } from "../src/renderer/windows/chat/stream/TodoWidgets";

afterEach(cleanup);

const sampleTodos: TodoItem[] = [
  { content: "梳理 ChatWindow 现状", status: "completed" },
  { content: "实现常驻任务栏", status: "in_progress", activeForm: "正在实现常驻任务栏" },
  { content: "补单元测试", status: "pending" },
];

describe("TaskStatusBar", () => {
  it("空待办且无后台命令时零占位", () => {
    const { container } = render(<TaskStatusBar todos={[]} runningCommand={null} />);
    expect(container.firstChild).toBeNull();
    expect(screen.queryByTestId("chat-task-status-bar")).toBeNull();
  });

  it("展示进度计数并区分三种待办状态", () => {
    render(<TaskStatusBar todos={sampleTodos} runningCommand={null} />);
    const bar = screen.getByTestId("chat-task-status-bar");
    expect(bar.textContent).toContain("1/3");
    expect(bar.textContent).toContain("正在实现常驻任务栏");
    expect(screen.getAllByTestId("task-status-item-completed")).toHaveLength(1);
    expect(screen.getAllByTestId("task-status-item-in_progress")).toHaveLength(1);
    expect(screen.getAllByTestId("task-status-item-pending")).toHaveLength(1);
  });

  it("支持展开与收起切换", () => {
    render(<TaskStatusBar todos={sampleTodos} runningCommand={null} />);
    const toggle = screen.getByTestId("task-status-toggle");
    expect(screen.getByTestId("task-status-list")).toBeTruthy();
    expect(toggle.getAttribute("aria-expanded")).toBe("true");

    fireEvent.click(toggle);
    expect(screen.queryByTestId("task-status-list")).toBeNull();
    expect(toggle.getAttribute("aria-expanded")).toBe("false");

    fireEvent.click(toggle);
    expect(screen.getByTestId("task-status-list")).toBeTruthy();
  });

  it("超过 6 项待办时默认收起为单行摘要", () => {
    const many: TodoItem[] = Array.from({ length: 7 }, (_, index) => ({
      content: `任务 ${index + 1}`,
      status: index === 0 ? "in_progress" : "pending",
    }));
    render(<TaskStatusBar todos={many} runningCommand={null} />);
    expect(screen.queryByTestId("task-status-list")).toBeNull();
    expect(screen.getByTestId("chat-task-status-bar").textContent).toContain("0/7");
  });

  it("展示后台命令胶囊，点击中止触发回调", () => {
    const onStopCommand = vi.fn();
    render(
      <TaskStatusBar todos={[]} runningCommand="npm run build --watch" onStopCommand={onStopCommand} />,
    );
    const bar = screen.getByTestId("chat-task-status-bar");
    expect(bar.getAttribute("data-running")).toBe("true");
    expect(screen.getByTestId("task-status-command-summary").textContent).toContain("npm run build");

    fireEvent.click(screen.getByTestId("task-status-stop"));
    expect(onStopCommand).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("task-status-toggle"));
    expect(screen.getByTestId("task-status-command-line").textContent).toContain(
      "npm run build --watch",
    );
  });

  it("长命令摘要截断但完整命令保留在展开态", () => {
    const long = `pnpm exec vitest run --pool=threads ${"tests/veryLongSuiteName.test.tsx ".repeat(4)}`;
    render(<TaskStatusBar todos={[]} runningCommand={long} onStopCommand={() => undefined} />);
    const summary = screen.getByTestId("task-status-command-summary");
    expect(summary.textContent?.endsWith("…")).toBe(true);
    expect(summary.textContent?.length).toBeLessThan(long.length);
    fireEvent.click(screen.getByTestId("task-status-toggle"));
    expect(screen.getByTestId("task-status-command-line").textContent).toContain(long.trim());
  });

  it("仅在待办与后台命令同时存在时同栏展示胶囊与计数", () => {
    render(
      <TaskStatusBar todos={sampleTodos} runningCommand="npm test" onStopCommand={() => undefined} />,
    );
    const bar = screen.getByTestId("chat-task-status-bar");
    expect(bar.textContent).toContain("1/3");
    expect(screen.getByTestId("task-status-command-summary").textContent).toContain("npm test");
  });

  it("多后台命令展示活跃数量、逐条摘要/耗时与独立停止按钮", () => {
    const onStopCommand = vi.fn();
    const now = Date.now();
    render(
      <TaskStatusBar
        todos={[]}
        runningCommands={[
          { id: "cmd-1", label: "npm run build --watch", startedAt: now - 5_000, kind: "command" },
          { id: "term-1", label: "pnpm dev --port 5173", startedAt: now - 65_000, kind: "terminal" },
        ]}
        onStopCommand={onStopCommand}
      />,
    );
    const bar = screen.getByTestId("chat-task-status-bar");
    expect(bar.getAttribute("data-running")).toBe("true");
    expect(bar.getAttribute("data-command-count")).toBe("2");
    expect(screen.getByTestId("task-status-commands-count").textContent).toContain("后台运行 2 项");
    expect(screen.queryByTestId("task-status-commands-list")).toBeNull();
    fireEvent.click(screen.getByTestId("task-status-toggle"));
    expect(screen.getByTestId("task-status-commands-list")).toBeTruthy();

    const first = screen.getByTestId("task-status-command-item-cmd-1");
    const second = screen.getByTestId("task-status-command-item-term-1");
    expect(first.textContent).toContain("npm run build --watch");
    expect(first.textContent).toContain("命令");
    expect(second.textContent).toContain("pnpm dev --port 5173");
    expect(second.textContent).toContain("终端");
    expect(screen.getByTestId("task-status-command-elapsed-cmd-1").textContent).toMatch(/\d+s/);
    expect(screen.getByTestId("task-status-command-elapsed-term-1").textContent).toMatch(
      /1m \d{2}s/,
    );

    fireEvent.click(screen.getByTestId("task-status-command-stop-term-1"));
    expect(onStopCommand).toHaveBeenCalledWith("term-1");
    expect(onStopCommand).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("task-status-toggle"));
    expect(screen.queryByTestId("task-status-commands-list")).toBeNull();
  });

  it("多命令与待办同时存在时兼容旧单条命令胶囊", () => {
    render(
      <TaskStatusBar
        todos={sampleTodos}
        runningCommand="npm test"
        runningCommands={[
          { id: "task-1", label: "indexing workspace", startedAt: Date.now(), kind: "task" },
        ]}
        onStopCommand={() => undefined}
      />,
    );
    expect(screen.getByTestId("task-status-commands-count").textContent).toContain("后台运行 1 项");
    expect(screen.getByTestId("task-status-command-summary").textContent).toContain("npm test");
    expect(screen.getByTestId("task-status-command-item-task-1").textContent).toContain("任务");
  });
});
