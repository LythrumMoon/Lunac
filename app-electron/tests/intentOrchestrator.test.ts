import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ConvergedPlanController,
  MAX_SUBTASKS,
  classifyPromptIntent,
  formatConvergedPrompt,
  formatTodoSeedBlock,
  seedTodoItems,
  splitIntoSubtasks,
} from "../src/renderer/windows/chat/IntentOrchestrator";

afterEach(() => {
  vi.useRealTimers();
});

describe("classifyPromptIntent", () => {
  it("treats slash commands and short prompts as direct", () => {
    expect(classifyPromptIntent("/new")).toBe("direct");
    expect(classifyPromptIntent("fix the typo")).toBe("direct");
    expect(classifyPromptIntent("一句话")).toBe("direct");
  });

  it("detects numbered and connector-heavy multi-intent prompts", () => {
    expect(classifyPromptIntent("1. add store\n2. add tests")).toBe("orchestrated");
    expect(classifyPromptIntent("① style\n② test")).toBe("orchestrated");
    const long = `${"a".repeat(101)} 并且 update docs 还有 run tests`;
    expect(classifyPromptIntent(long)).toBe("orchestrated");
    expect(classifyPromptIntent("look at these", 2)).toBe("orchestrated");
  });
});

describe("splitIntoSubtasks", () => {
  it("strips numbered/bullet prefixes and caps at eight items", () => {
    const text = ["1. first", "2、second", "- third", "• fourth"].join("\n");
    expect(splitIntoSubtasks(text).map((item) => item.detail)).toEqual([
      "first",
      "second",
      "third",
      "fourth",
    ]);
    const many = Array.from({ length: 12 }, (_, index) => `${index + 1}. item ${index}`).join("\n");
    expect(splitIntoSubtasks(many)).toHaveLength(MAX_SUBTASKS);
  });

  it("splits one line on multi-intent connectors", () => {
    const items = splitIntoSubtasks("update the store 另外 add tests 同时 update docs");
    expect(items.map((item) => item.detail)).toEqual([
      "update the store",
      "add tests",
      "update docs",
    ]);
  });
});

describe("converged prompt formatting", () => {
  it("emits deterministic micro-orders and a TodoWrite seed block", () => {
    const plan = {
      rawMessages: ["1. add store\n2. add tests"],
      attachments: [],
      subtasks: splitIntoSubtasks("1. add store\n2. add tests"),
    };
    expect(seedTodoItems(plan)).toEqual(["add store", "add tests"]);
    const seed = formatTodoSeedBlock(plan);
    expect(seed).toContain("初始清单");
    expect(seed).toContain("[in_progress] add store");
    expect(seed).toContain("[pending] add tests");
    const prompt = formatConvergedPrompt(plan);
    expect(prompt).toContain("请按微工单逐项执行");
    expect(prompt).toContain("1. add store");
    expect(prompt).toContain("2. add tests");
    expect(prompt).toContain(seed);
  });
});

describe("ConvergedPlanController", () => {
  it("counts down 5s and dispatches the formatted prompt", () => {
    vi.useFakeTimers();
    const dispatch = vi.fn();
    const controller = new ConvergedPlanController();
    controller.stage("1. add store\n2. add tests", ["C:\\a.bmp"], dispatch);
    expect(controller.getSnapshot().secondsRemaining).toBe(5);
    expect(controller.getSnapshot().plan?.subtasks).toHaveLength(2);

    vi.advanceTimersByTime(4_000);
    expect(controller.getSnapshot().secondsRemaining).toBe(1);
    expect(dispatch).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1_000);
    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch.mock.calls[0][0]).toContain("请按微工单逐项执行");
    expect(dispatch.mock.calls[0][1]).toEqual(["C:\\a.bmp"]);
    expect(controller.getSnapshot().plan).toBeNull();
    expect(controller.getSnapshot().lastDispatchedTodoItems).toEqual(["add store", "add tests"]);
    expect(controller.getSnapshot().lastDispatchWasOrchestrated).toBe(true);
    controller.dispose();
  });

  it("pauses on hover and resumes the remaining countdown", () => {
    vi.useFakeTimers();
    const dispatch = vi.fn();
    const controller = new ConvergedPlanController();
    controller.stage("one task", [], dispatch);
    vi.advanceTimersByTime(2_000);
    controller.pauseCountdown();
    expect(controller.getSnapshot().paused).toBe(true);
    vi.advanceTimersByTime(10_000);
    expect(dispatch).not.toHaveBeenCalled();
    expect(controller.getSnapshot().secondsRemaining).toBe(3);

    controller.resumeCountdown();
    vi.advanceTimersByTime(3_000);
    expect(dispatch).toHaveBeenCalledTimes(1);
    controller.dispose();
  });

  it("coalesces burst follow-ups into one plan and resets the window", () => {
    vi.useFakeTimers();
    const dispatch = vi.fn();
    const controller = new ConvergedPlanController();
    controller.stage("first", [], dispatch);
    vi.advanceTimersByTime(3_000);
    expect(controller.getSnapshot().secondsRemaining).toBe(2);

    controller.absorbFollowUp("second", ["a.png"]);
    controller.absorbFollowUp("", ["a.png", "b.png"]);
    const snapshot = controller.getSnapshot();
    expect(snapshot.secondsRemaining).toBe(5);
    expect(snapshot.plan?.rawMessages).toEqual(["first", "second"]);
    expect(snapshot.plan?.subtasks).toHaveLength(2);
    expect(snapshot.plan?.attachments).toEqual(["a.png", "b.png"]);

    vi.advanceTimersByTime(5_000);
    expect(dispatch).toHaveBeenCalledTimes(1);
    controller.dispose();
  });

  it("supports raw dispatch, editing, toggling and cancellation", () => {
    vi.useFakeTimers();
    const dispatch = vi.fn();
    const controller = new ConvergedPlanController();
    controller.stage("first 并且 second", [], dispatch);
    const firstId = controller.getSnapshot().plan!.subtasks[0].id;

    controller.toggleEditing();
    controller.updateSubtaskDetail(firstId, "rewritten detail");
    controller.toggleSubtask(firstId);
    expect(controller.getSnapshot().editing).toBe(true);
    expect(controller.getSnapshot().plan!.subtasks[0].detail).toBe("rewritten detail");
    expect(controller.getSnapshot().plan!.subtasks[0].enabled).toBe(false);

    controller.sendRawNow();
    expect(dispatch.mock.calls[0][0]).toBe("first 并且 second");
    expect(controller.getSnapshot().lastDispatchedTodoItems).toEqual([]);

    controller.stage("cancel me", [], dispatch);
    controller.cancel();
    expect(controller.getSnapshot().plan).toBeNull();
    vi.advanceTimersByTime(10_000);
    expect(dispatch).toHaveBeenCalledTimes(1);
    controller.dispose();
  });
});
