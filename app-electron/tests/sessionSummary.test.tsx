// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { ChatTurn } from "../src/renderer/windows/chat/ChatStream";
import {
  MODEL_TITLE_MAX,
  SESSION_GLOBAL_TITLE_MAX,
  TURN_SUBTITLE_MAX,
  UNTITLED_SESSION,
  UNTITLED_TURN,
  buildSessionTree,
  buildSessionTurnNodes,
  diffLabel,
  fileCountLabel,
  initialExpansion,
  normalizeModelTitle,
  sessionModifiedFileCount,
  sessionTreeFromProjects,
  shouldSummarizeTitle,
  summarizeTurnSubtitle,
  summarizeWholeSession,
  turnRowKey,
} from "../src/renderer/windows/chat/sessionSummary";
import { SessionTreeView } from "../src/renderer/windows/preview/SessionTreeView";
import { ChatStore } from "../src/renderer/stores/chatStore";

afterEach(cleanup);

describe("2.4-A 模型语义标题", () => {
  it("只在首轮完成或又攒够 2 轮后重问一次模型", () => {
    expect(shouldSummarizeTitle(0, 0)).toBe(false);
    expect(shouldSummarizeTitle(1, 0)).toBe(true);
    expect(shouldSummarizeTitle(2, 1)).toBe(false);
    expect(shouldSummarizeTitle(3, 1)).toBe(true);
    expect(shouldSummarizeTitle(3, 3)).toBe(false);
  });

  it("把模型输出过闸：剥掉壳、引号与句末标点，再掐到 16 字", () => {
    expect(MODEL_TITLE_MAX).toBe(16);
    expect(normalizeModelTitle("标题：《重构审批卡的三个边界问题》")).toBe(
      "重构审批卡的三个边界问题",
    );
    expect(normalizeModelTitle('  "Antigravity 内联引用芯片设计"  ')).toBe(
      "Antigravity 内联引…",
    );
    expect(normalizeModelTitle("第一行\n第二行")).toBe("第一行");
    expect(normalizeModelTitle("   ")).toBe("");
  });
});

/** Minimal turn builder: only the fields the summariser reads. */
function turn(overrides: Partial<ChatTurn> & { id: string }): ChatTurn {
  return {
    revision: 1,
    answer: "",
    ...overrides,
  } as ChatTurn;
}

describe("whole-session title summarisation", () => {
  it("re-titles the session as turns are added instead of freezing turn one", () => {
    const session = { id: "s1", title: "新对话" };

    // Batch 2：会话标题就是用户首句，不再叠「样式 ·」这类关键词前缀。
    const first = summarizeWholeSession(session, [turn({ id: "t1", user: "帮我修一个样式问题" })]);
    expect(first).toBe("修一个样式问题");
    expect(first).not.toContain("新对话");
    expect(first).not.toContain("·");

    const second = summarizeWholeSession(session, [
      turn({ id: "t1", user: "帮我修一个样式问题" }),
      turn({ id: "t2", user: "再补一下会话测试" }),
    ]);
    // 追加回合不再把第二句的关键词拼进标题：标题仍是首句的自然片段。
    expect(second).toBe(first);
    expect(second).not.toContain("·");
    expect(second.length).toBeLessThanOrEqual(SESSION_GLOBAL_TITLE_MAX);

    const third = summarizeWholeSession(session, [
      turn({ id: "t3", user: "然后重构日志模块" }),
    ]);
    expect(third).toContain("重构");
    expect(third).not.toBe(second);
    expect(third.length).toBeLessThanOrEqual(SESSION_GLOBAL_TITLE_MAX);
  });

  it("keeps a hand-typed title when titleLocked is set", () => {
    const locked = { id: "s1", title: "我的数据库迁移", titleLocked: true };
    const turns = [turn({ id: "t1", user: "重构一下样式和测试" })];
    expect(summarizeWholeSession(locked, turns)).toBe("我的数据库迁移");

    // Unlocking (the default) lets the summariser take over again.
    expect(
      summarizeWholeSession({ id: "s1", title: "我的数据库迁移" }, turns),
    ).not.toBe("我的数据库迁移");
  });

  it("falls back to the stored title when there is nothing to summarise", () => {
    expect(summarizeWholeSession({ id: "s1", title: "只读会话" }, [])).toBe("只读会话");
    expect(summarizeWholeSession({ id: "s1", title: "" }, [])).toBe(UNTITLED_SESSION);
  });

  it("uses the assistant answer when a turn has no user prompt", () => {
    const title = summarizeWholeSession({ id: "s1", title: "" }, [
      turn({ id: "t1", answer: "修复了登录代理的日志输出" }),
    ]);
    expect(title).toContain("修复");
  });
});

describe("per-turn sub-titles", () => {
  it("summarises each turn on its own, capped at TURN_SUBTITLE_MAX", () => {
    const turns = [
      turn({ id: "t1", user: "先检查一下 daemon 的握手逻辑" }),
      turn({ id: "t2", user: "然后把这个很长的需求写成一段话：修会话侧边栏的标题逻辑，再补测试，最后提交" }),
    ];
    const nodes = buildSessionTurnNodes(turns);
    expect(nodes).toHaveLength(2);
    expect(nodes[0].title).toContain("daemon");
    expect(nodes[0].index).toBe(1);
    expect(nodes[1].index).toBe(2);
    for (const node of nodes) {
      expect(node.title.length).toBeLessThanOrEqual(TURN_SUBTITLE_MAX);
    }
    // Different turns get different labels — this is what level 2 shows.
    expect(nodes[0].title).not.toBe(nodes[1].title);
  });

  it("labels an empty turn instead of rendering a blank row", () => {
    expect(summarizeTurnSubtitle({ id: "t1", answer: "" } as ChatTurn, 0)).toBe(UNTITLED_TURN);
  });

  it("collects the files written by that specific turn", () => {
    const nodes = buildSessionTurnNodes([
      turn({
        id: "t1",
        user: "改 a",
        files: [{ path: "D:/p/a.ts", status: "M", additions: 3, deletions: 1 }],
      }),
      turn({
        id: "t2",
        user: "加 b",
        files: [
          { path: "D:/p/b.ts", status: "A", additions: 5, deletions: 0 },
          { path: "D:/p/B.TS", status: "M", additions: 1, deletions: 2 },
        ],
      }),
    ]);
    expect(nodes[0].files).toHaveLength(1);
    // Windows paths are case-insensitive inside one turn.
    expect(nodes[1].files).toHaveLength(1);
    expect(nodes[1].files[0]).toMatchObject({
      status: "M",
      additions: 6,
      deletions: 2,
    });
  });

  it("counts distinct session files, not turn entries", () => {
    const turns = [
      turn({ id: "t1", user: "a", files: [{ path: "D:/p/a.ts", status: "M", additions: 1, deletions: 0 }] }),
      turn({ id: "t2", user: "b", files: [{ path: "d:/p/A.ts", status: "M", additions: 2, deletions: 0 }] }),
    ];
    expect(sessionModifiedFileCount(turns)).toBe(1);
  });
});

describe("session tree model", () => {
  it("puts the active session first and keeps every other session", () => {
    const nodes = buildSessionTree(
      [
        { id: "s1", title: "甲" },
        { id: "s2", title: "乙" },
      ],
      "s2",
      (id) => (id === "s2" ? [turn({ id: "t1", user: "改样式" })] : []),
    );
    expect(nodes.map((node) => node.id)).toEqual(["s2", "s1"]);
    expect(nodes[0].turns).toHaveLength(1);
    expect(nodes[1].turns).toHaveLength(0);
  });

  it("expands only the active session and no turn rows by default", () => {
    const nodes = buildSessionTree([{ id: "s1" }, { id: "s2" }], "s1", () => []);
    const expansion = initialExpansion(nodes, "s1");
    expect([...expansion.sessions]).toEqual(["s1"]);
    expect(expansion.turns.size).toBe(0);
    // An unknown active id expands nothing rather than throwing.
    expect(initialExpansion(nodes, "nope").sessions.size).toBe(0);
  });

  it("derives a three-level tree from Preview projects", () => {
    const nodes = sessionTreeFromProjects([
      {
        sessions: [
          {
            id: "s1",
            title: "样式重构",
            files: [{ path: "D:/p/a.ts", status: "M", additions: 2, deletions: 1 }],
            turns: [
              turn({ id: "t1", user: "先改样式", files: [{ path: "D:/p/a.ts", status: "M", additions: 2, deletions: 1 }] }),
              turn({ id: "t2", user: "再补测试", files: [{ path: "D:/p/a.test.ts", status: "A", additions: 9, deletions: 0 }] }),
            ],
          },
        ],
      },
    ]);
    expect(nodes).toHaveLength(1);
    expect(nodes[0].title).toBe("样式重构");
    expect(nodes[0].fileCount).toBe(2);
    expect(nodes[0].turns.map((item) => item.title)).toEqual(["先改样式", "再补测试"]);
  });

  it("still builds a tree from the file list when no transcript exists", () => {
    const nodes = sessionTreeFromProjects([
      { sessions: [{ id: "s1", title: "无记录", files: [{ path: "D:/p/a.ts" }] }] },
    ]);
    expect(nodes[0].turns).toHaveLength(1);
    expect(nodes[0].turns[0].files[0]).toMatchObject({ status: "M", additions: 0, deletions: 0 });
    expect(nodes[0].fileCount).toBe(1);
  });

  it("formats the level-1 badge and the level-3 diff labels", () => {
    expect(fileCountLabel(0)).toBe("0 个文件");
    expect(fileCountLabel(3)).toBe("3 个文件");
    expect(diffLabel({ path: "a", status: "M", additions: 3, deletions: 1 })).toBe("+3 / -1");
    expect(diffLabel({ path: "a", status: "M", additions: 0, deletions: 0 })).toBe("");
    expect(turnRowKey("s1", "t1")).toBe("s1::t1");
  });
});

describe("ChatStore title lock", () => {
  it("locks a manual rename and refuses later summary writes", () => {
    const store = new ChatStore({ now: () => 1 });
    const session = store.createSession({ id: "s1", title: "新对话" });
    expect(session.titleLocked).toBeUndefined();

    expect(store.renameSession("s1", "手工标题")).toBe(true);
    expect(store.getSession("s1")?.title).toBe("手工标题");
    expect(store.getSession("s1")?.titleLocked).toBe(true);

    // The summariser may no longer overwrite it.
    expect(store.applySummaryTitle("s1", "自动标题")).toBe(false);
    expect(store.getSession("s1")?.title).toBe("手工标题");

    // An empty rename is rejected and does not unlock anything.
    expect(store.renameSession("s1", "   ")).toBe(false);
    expect(store.getSession("s1")?.titleLocked).toBe(true);
  });

  it("accepts summary titles for unlocked sessions and skips no-op writes", () => {
    const store = new ChatStore({ now: () => 1 });
    store.createSession({ id: "s1", title: "新对话" });
    expect(store.applySummaryTitle("s1", "重构 · 样式")).toBe(true);
    expect(store.getSession("s1")?.title).toBe("重构 · 样式");
    expect(store.applySummaryTitle("s1", "重构 · 样式")).toBe(false);
    expect(store.applySummaryTitle("missing", "x")).toBe(false);
  });
});

describe("SessionTreeView 3-level tree", () => {
  const nodes = buildSessionTree(
    [
      { id: "s1", title: "会话一" },
      { id: "s2", title: "会话二" },
    ],
    "s1",
    (id) =>
      id === "s1"
        ? [
            turn({
              id: "t1",
              user: "先改样式",
              files: [{ path: "D:/p/a.ts", status: "M", additions: 3, deletions: 1 }],
            }),
            turn({
              id: "t2",
              user: "再补测试",
              files: [{ path: "D:/p/b.ts", status: "A", additions: 5, deletions: 0 }],
            }),
          ]
        : [turn({ id: "t9", user: "另一个会话的轮次" })],
  );

  it("renders level 1, level 2 and level 3 with real values", () => {
    render(<SessionTreeView nodes={nodes} activeSessionId="s1" />);

    // Level 1: both sessions, only the active one is open.
    const s1 = document.querySelector('[data-session-id="s1"]') as HTMLElement;
    const s2 = document.querySelector('[data-session-id="s2"]') as HTMLElement;
    expect(s1.dataset.open).toBe("true");
    expect(s2.dataset.open).toBe("false");
    expect(s1.dataset.active).toBe("true");
    expect(s2.dataset.active).toBe("false");
    // File-count badge on the level-1 row.
    expect(s1.querySelector(".lunac-session-tree__count")?.textContent).toBe("2 个文件");

    // Level 2: one row per turn of the OPEN session only.
    // 会话标题现在就是用户首句，和轮次副标题字面相同 ⇒ 断言限定在轮次行内。
    expect(document.querySelector('[data-turn-id="t1"]')?.textContent).toContain("先改样式");
    expect(document.querySelector('[data-turn-id="t2"]')?.textContent).toContain("再补测试");
    // s2 的会话标题本身就是它首句 ⇒ 用轮次行的存在性判断「没展开」。
    expect(document.querySelector('[data-turn-id="t9"]')).toBeNull();

    // Level 3 is closed until the turn row is opened.
    expect(document.querySelectorAll(".lunac-session-tree__file")).toHaveLength(0);
  });

  it("collapses and expands each level independently", () => {
    render(<SessionTreeView nodes={nodes} activeSessionId="s1" />);
    const sessionTwisty = () =>
      document.querySelector(
        '[data-session-id="s1"] > .lunac-session-tree__row .lunac-session-tree__twisty',
      ) as HTMLElement;
    const turnTwisty = () =>
      document.querySelector(
        '[data-turn-id="t1"] > .lunac-session-tree__row .lunac-session-tree__twisty',
      ) as HTMLElement;

    // Open one turn: its files appear, the sibling turn stays closed.
    fireEvent.click(turnTwisty());
    expect(document.querySelectorAll(".lunac-session-tree__file")).toHaveLength(1);
    expect(document.querySelector('[data-turn-id="t1"]')?.getAttribute("data-open")).toBe("true");
    expect(document.querySelector('[data-turn-id="t2"]')?.getAttribute("data-open")).toBe("false");

    // Opening the sibling keeps the first one open.
    fireEvent.click(
      document.querySelector(
        '[data-turn-id="t2"] > .lunac-session-tree__row .lunac-session-tree__twisty',
      ) as HTMLElement,
    );
    expect(document.querySelectorAll(".lunac-session-tree__file")).toHaveLength(2);

    // Collapsing the session hides level 2 without touching the turn state.
    fireEvent.click(sessionTwisty());
    expect(document.querySelector('[data-turn-id="t1"]')).toBeNull();
    expect(document.querySelector('[data-session-id="s1"]')?.getAttribute("data-open")).toBe("false");

    // Re-opening it brings the turn rows back, still expanded.
    fireEvent.click(sessionTwisty());
    expect(document.querySelector('[data-turn-id="t1"]')?.textContent).toContain("先改样式");
    expect(document.querySelectorAll(".lunac-session-tree__file")).toHaveLength(2);
  });

  it("expands a collapsed session from its title and reports the session click", () => {
    const onSelectSession = vi.fn();
    render(
      <SessionTreeView nodes={nodes} activeSessionId="s1" onSelectSession={onSelectSession} />,
    );
    const title = document.querySelector(
      '[data-session-id="s2"] .lunac-session-tree__title',
    ) as HTMLElement;
    fireEvent.click(title);
    expect(onSelectSession).toHaveBeenCalledWith("s2");
    expect(document.querySelector('[data-session-id="s2"]')?.getAttribute("data-open")).toBe("true");
    // Its own turn is now on screen.
    expect(document.querySelector('[data-turn-id="t9"]')?.textContent).toContain(
      "另一个会话的轮次",
    );
  });

  it("fires the file callback with path, session and turn", () => {
    const onOpenFile = vi.fn();
    render(<SessionTreeView nodes={nodes} activeSessionId="s1" onOpenFile={onOpenFile} />);
    fireEvent.click(
      document.querySelector(
        '[data-turn-id="t1"] > .lunac-session-tree__row .lunac-session-tree__twisty',
      ) as HTMLElement,
    );
    const file = document.querySelector(".lunac-session-tree__file") as HTMLElement;
    // File name, status badge and diff all render on the level-3 row.
    expect(file.textContent).toContain("a.ts");
    expect(file.textContent).toContain("M");
    expect(file.textContent).toContain("+3 / -1");
    fireEvent.click(file);
    expect(onOpenFile).toHaveBeenCalledWith("D:/p/a.ts", "s1", "t1");
  });

  it("highlights the clicked turn and reports it", () => {
    const onSelectTurn = vi.fn();
    render(<SessionTreeView nodes={nodes} activeSessionId="s1" onSelectTurn={onSelectTurn} />);
    fireEvent.click(screen.getByText("再补测试"));
    expect(onSelectTurn).toHaveBeenCalledWith("s1", "t2");
    expect(document.querySelector('[data-turn-id="t2"]')?.getAttribute("data-active")).toBe("true");
    expect(document.querySelector('[data-turn-id="t1"]')?.getAttribute("data-active")).toBe("false");
  });

  it("shows an empty state instead of a blank panel", () => {
    render(<SessionTreeView nodes={[]} activeSessionId={null} />);
    expect(screen.getByText("还没有会话")).toBeTruthy();
  });
});
