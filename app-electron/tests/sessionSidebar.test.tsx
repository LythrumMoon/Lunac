// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { ChatSessionMeta } from "../src/renderer/stores/chatStore";
import {
  SessionSidebar,
  SESSION_RAIL_WIDTH,
  sessionTimeLabel,
  sessionWorkspaceName,
  shouldAutoCollapse,
} from "../src/renderer/windows/chat/SessionSidebar";

afterEach(() => {
  cleanup();
  window.innerWidth = 1024;
});

function session(overrides: Partial<ChatSessionMeta>): ChatSessionMeta {
  return {
    id: "s1",
    title: "会话",
    slot: "chat1",
    status: "idle",
    activity: "idle",
    createdAt: Date.now() - 3_600_000,
    updatedAt: Date.now() - 60_000,
    messageCount: 0,
    workspace: "",
    modifiedFiles: [],
    interruptedPrompt: "",
    retryCount: 0,
    ...overrides,
  };
}

const sessions: ChatSessionMeta[] = [
  session({
    id: "run",
    slot: "chat1",
    title: "正在改样式",
    status: "running",
    activity: "thinking",
    messageCount: 4,
    workspace: "D:/work/lunac",
    modifiedFiles: ["d:\\work\\lunac\\a.ts", "d:\\work\\lunac\\b.ts"],
  }),
  session({
    id: "wait",
    slot: "chat2",
    title: "等待审批",
    status: "waiting_approval",
    activity: "waiting_approval",
    messageCount: 2,
  }),
  session({
    id: "resume",
    slot: "chat3",
    title: "可续跑",
    status: "resumable",
    activity: "idle",
    interruptedPrompt: "finish",
  }),
  session({
    id: "done",
    slot: "chat4",
    title: "已完成",
    status: "completed",
    activity: "idle",
    messageCount: 9,
  }),
];

describe("SessionSidebar layout", () => {
  it("renders the 250px rail, 40px header and bottom action footer", () => {
    render(
      <SessionSidebar
        sessions={sessions}
        activeSessionId="run"
        runningSessionIds={["run"]}
        activities={{ run: "editing" }}
      />,
    );
    const rail = screen.getByTestId("session-rail");
    expect(rail.style.width).toBe(`${SESSION_RAIL_WIDTH}px`);
    expect(rail.style.width).toBe("250px");
    expect(rail.getAttribute("aria-label")).toBe("会话");
    expect(rail.children[0].className).toContain("lunac-session-rail__header");
    expect(rail.lastElementChild?.className).toContain("lunac-session-rail__actions");
    expect(rail.lastElementChild?.tagName).toBe("FOOTER");
    expect(screen.queryByText("会话")).toBeNull();
    expect(screen.getByRole("button", { name: "新建对话" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "AI 设置" })).toBeTruthy();
  });

  it("shows the empty state when there are no sessions", () => {
    render(<SessionSidebar sessions={[]} />);
    expect(screen.getByText("暂无历史会话")).toBeTruthy();
  });
});

describe("SessionSidebar session rows", () => {
  it("marks the active row and renders live activity, status and file chip", () => {
    render(
      <SessionSidebar
        sessions={sessions}
        activeSessionId="run"
        runningSessionIds={["run"]}
        activities={{ run: "editing" }}
      />,
    );
    const row = document.querySelector('[data-session-id="run"]');
    expect(row?.getAttribute("data-active")).toBe("true");
    expect(row?.getAttribute("data-status")).toBe("running");
    expect(row?.querySelector('[data-activity="editing"]')).not.toBeNull();
    expect(row?.textContent).toContain("运行中");
    expect(row?.textContent).toContain("2 文件");
    expect(row?.textContent).toContain("lunac");
    expect(document.querySelector('[data-session-id="wait"]')?.getAttribute("data-status")).toBe(
      "waiting_approval",
    );
    expect(screen.getByText("待审批")).toBeTruthy();
    expect(document.querySelector('[data-session-id="done"]')?.textContent).toContain("已完成");
  });

  it("offers one-click resume only for resumable sessions", () => {
    const onResume = vi.fn();
    render(
      <SessionSidebar sessions={sessions} onResumeSession={onResume} />,
    );
    const resume = screen.getByRole("button", { name: "续跑 可续跑" });
    fireEvent.click(resume);
    expect(onResume).toHaveBeenCalledWith("resume");
    expect(screen.queryByRole("button", { name: "续跑 正在改样式" })).toBeNull();
  });

  it("selects and deletes rows without crossing the click targets", () => {
    const onSelect = vi.fn();
    const onDelete = vi.fn();
    render(
      <SessionSidebar
        sessions={sessions}
        onSelectSession={onSelect}
        onDeleteSession={onDelete}
      />,
    );
    const row = document.querySelector('[data-session-id="wait"]')!;
    fireEvent.click(row);
    expect(onSelect).toHaveBeenCalledWith("wait");

    onSelect.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "删除会话 等待审批" }));
    expect(onDelete).toHaveBeenCalledWith("wait");
    expect(onSelect).not.toHaveBeenCalled();
  });

  it("wires the new-chat and AI-settings actions", () => {
    const onNew = vi.fn();
    const onSettings = vi.fn();
    render(
      <SessionSidebar sessions={[]} onNewSession={onNew} onOpenSettings={onSettings} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "新建对话" }));
    fireEvent.click(screen.getByRole("button", { name: "AI 设置" }));
    expect(onNew).toHaveBeenCalledTimes(1);
    expect(onSettings).toHaveBeenCalledTimes(1);
  });
});

describe("SessionSidebar auto-collapse", () => {
  it("collapses below 760px or when preview is open", () => {
    expect(shouldAutoCollapse(759)).toBe(true);
    expect(shouldAutoCollapse(760)).toBe(false);
    expect(shouldAutoCollapse(1200, true)).toBe(true);

    const { rerender } = render(<SessionSidebar sessions={sessions} />);
    expect(screen.queryByTestId("session-rail")).not.toBeNull();

    rerender(<SessionSidebar sessions={sessions} previewOpen />);
    expect(screen.queryByTestId("session-rail")).toBeNull();

    rerender(<SessionSidebar sessions={sessions} collapsed />);
    expect(screen.queryByTestId("session-rail")).toBeNull();
  });

  it("reacts to a narrow viewport resize", () => {
    render(<SessionSidebar sessions={sessions} />);
    expect(screen.queryByTestId("session-rail")).not.toBeNull();
    window.innerWidth = 700;
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });
    expect(screen.queryByTestId("session-rail")).toBeNull();
  });
});

describe("SessionSidebar helpers", () => {
  it("derives the workspace label and relative time", () => {
    expect(sessionWorkspaceName("D:\\work\\lunac")).toBe("lunac");
    expect(sessionWorkspaceName("")).toBe("默认工作区");
    const now = Date.UTC(2026, 11, 5, 12, 0, 0);
    expect(sessionTimeLabel(now - 30_000, now)).toBe("刚刚");
    expect(sessionTimeLabel(now - 5 * 60_000, now)).toBe("5 分钟前");
    expect(sessionTimeLabel(now - 3 * 3_600_000, now)).toBe("3 小时前");
  });
});
