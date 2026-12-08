// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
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
    // Fixed header: a quiet 会话 label plus the icon-only project button.
    const header = rail.children[0] as HTMLElement;
    expect(within(header).getByText("会话")).toBeTruthy();
    expect(within(header).queryByRole("button", { name: "添加项目" })).toBeNull();
    expect(screen.getByRole("button", { name: "新建对话" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "AI 设置" })).toBeTruthy();
  });

  it("puts an icon-only 添加项目 button in the header when wired", () => {
    const onAddProject = vi.fn();
    render(<SessionSidebar sessions={sessions} onAddProject={onAddProject} />);
    const header = document.querySelector(".lunac-session-rail__header") as HTMLElement;
    const button = within(header).getByRole("button", { name: "添加项目" });
    expect(button.getAttribute("title")).toBe("添加项目");
    expect(button.textContent).toBe("");
    expect(button.querySelector("svg")).not.toBeNull();
    fireEvent.click(button);
    expect(onAddProject).toHaveBeenCalledTimes(1);
  });

  it("shows the empty state when there are no sessions", () => {
    render(<SessionSidebar sessions={[]} />);
    expect(screen.getByText("暂无历史会话")).toBeTruthy();
  });

  it("lists a freshly started session immediately instead of the empty state", () => {
    const live = session({
      id: "live",
      title: "修复通知横幅",
      status: "running",
      activity: "thinking",
      workspace: "D:/work/lunac",
      modifiedFiles: ["D:/work/lunac/a.ts"],
      updatedAt: Date.now(),
    });
    render(<SessionSidebar sessions={[live]} activeSessionId="live" />);
    expect(screen.queryByText("暂无历史会话")).toBeNull();
    const row = document.querySelector('[data-session-id="live"]');
    expect(row).not.toBeNull();
    expect(row?.textContent).toContain("修复通知横幅");
    expect(row?.textContent).toContain("1 文件");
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
    // Row text is just the title; the status lives on a dot and its tooltip.
    expect(row?.querySelector(".lunac-session-rail__title")?.textContent).toBe("正在改样式");
    expect(row?.querySelector(".lunac-session-rail__dot")?.getAttribute("data-tone")).toBe(
      "accent",
    );
    expect(row?.querySelector(".lunac-session-rail__dot")?.getAttribute("title")).toBe("正在编辑");
    expect(row?.textContent).toContain("2 文件");
    expect(row?.textContent).toContain("lunac");
    expect(document.querySelector('[data-session-id="wait"]')?.getAttribute("data-status")).toBe(
      "waiting_approval",
    );
    expect(
      document
        .querySelector('[data-session-id="wait"] .lunac-session-rail__dot')
        ?.getAttribute("data-tone"),
    ).toBe("warning");
    expect(
      document
        .querySelector('[data-session-id="done"] .lunac-session-rail__dot')
        ?.getAttribute("data-tone"),
    ).toBe("success");
    expect(
      (document.querySelector('[data-session-id="done"] .lunac-session-rail__title')?.textContent),
    ).toBe("已完成");
  });

  it("never renders a 续跑 button or 可断点续跑 badge", () => {
    const onResume = vi.fn();
    render(
      <SessionSidebar sessions={sessions} onResumeSession={onResume} />,
    );
    // No resume affordance anywhere; the row itself is the "可续跑" session.
    expect(screen.queryAllByRole("button", { name: /续跑 / })).toHaveLength(0);
    expect(screen.queryByText("可断点续跑")).toBeNull();
    expect(document.querySelector(".lunac-session-rail__resume")).toBeNull();
    expect(document.querySelector(".lunac-session-rail__resume-chip")).toBeNull();
    // The resumable session still renders as a normal row.
    const row = document.querySelector('[data-session-id="resume"]');
    expect(row?.querySelector(".lunac-session-rail__title")?.textContent).toBe("可续跑");
    expect(onResume).not.toHaveBeenCalled();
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

describe("SessionSidebar 运行中 / 静默中 grouping", () => {
  it("splits running sessions from quiet ones with counts", () => {
    render(<SessionSidebar sessions={sessions} runningSessionIds={["run"]} />);
    const running = document.querySelector('[data-group="running"]') as HTMLElement;
    const idle = document.querySelector('[data-group="idle"]') as HTMLElement;
    expect(running).not.toBeNull();
    expect(idle).not.toBeNull();
    // run + wait (waiting_approval) are live; resume + done are quiet.
    expect(running.textContent).toContain("运行中");
    expect(
      running.querySelector(".lunac-session-rail__group-count")?.textContent,
    ).toBe("2");
    expect(running.querySelector('[data-session-id="run"]')).not.toBeNull();
    expect(running.querySelector('[data-session-id="wait"]')).not.toBeNull();
    expect(idle.textContent).toContain("静默中");
    expect(idle.querySelector(".lunac-session-rail__group-count")?.textContent).toBe("2");
    expect(idle.querySelector('[data-session-id="resume"]')).not.toBeNull();
    expect(idle.querySelector('[data-session-id="done"]')).not.toBeNull();
  });

  it("counts a session listed in runningSessionIds as running", () => {
    render(
      <SessionSidebar
        sessions={[session({ id: "idle-status", title: "空闲状态", status: "idle" })]}
        runningSessionIds={["idle-status"]}
      />,
    );
    const running = document.querySelector('[data-group="running"]') as HTMLElement;
    expect(running.querySelector('[data-session-id="idle-status"]')).not.toBeNull();
    expect(document.querySelector('[data-group="idle"]')).toBeNull();
  });

  it("collapses and re-expands a group through its chevron header", () => {
    render(<SessionSidebar sessions={sessions} runningSessionIds={["run"]} />);
    const head = () => screen.getByRole("button", { name: "静默中 2" });
    expect(head().getAttribute("aria-expanded")).toBe("true");
    fireEvent.click(head());
    expect(head().getAttribute("aria-expanded")).toBe("false");
    expect(document.querySelector('[data-session-id="done"]')).toBeNull();
    // The running group is unaffected.
    expect(document.querySelector('[data-session-id="run"]')).not.toBeNull();
    fireEvent.click(head());
    expect(head().getAttribute("aria-expanded")).toBe("true");
    expect(document.querySelector('[data-session-id="done"]')).not.toBeNull();
  });

  it("orders 运行中 before 静默中", () => {
    render(<SessionSidebar sessions={sessions} runningSessionIds={["run"]} />);
    const groups = Array.from(document.querySelectorAll(".lunac-session-rail__group")).map(
      (element) => element.getAttribute("data-group"),
    );
    expect(groups).toEqual(["running", "idle"]);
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
