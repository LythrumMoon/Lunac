import { describe, expect, it, vi } from "vitest";

import {
  ChatStore,
  activityForSession,
  appendTimelineFileChange,
  appendTimelineStepNote,
  appendTimelineThinking,
  demoteFinalAnswerToStepNote,
  effectiveSessionStatus,
  nextTimelineSeq,
  sessionActivityLabel,
  sortTimelineSteps,
  upsertTimelineAction,
  type TimelineStep,
} from "../src/renderer/stores/chatStore";

function makeStore() {
  let clock = 1_000;
  return new ChatStore({ now: () => clock++ });
}

describe("ChatStore state machine", () => {
  it("walks idle -> running -> waiting_approval -> completed", () => {
    const store = makeStore();
    const session = store.createSession({ title: "First" });
    expect(session.status).toBe("idle");
    expect(session.slot).toBe("chat1");

    store.startRun(session.id);
    expect(store.getSession(session.id)?.status).toBe("running");
    expect(store.getSnapshot().runningSessionIds).toEqual([session.id]);

    store.requestApproval(session.id);
    expect(store.getSession(session.id)?.status).toBe("waiting_approval");
    expect(store.getSnapshot().activities[session.id]).toBe("waiting_approval");
    expect(store.getSnapshot().runningSessionIds).toEqual([]);

    store.approve(session.id);
    expect(store.getSession(session.id)?.status).toBe("running");

    store.complete(session.id);
    expect(store.getSession(session.id)?.status).toBe("completed");
    expect(store.getSession(session.id)?.activity).toBe("idle");
  });

  it("marks an interrupted turn resumable with its last prompt", () => {
    const store = makeStore();
    const session = store.createSession();
    store.startRun(session.id);
    store.interrupt(session.id, "finish the refactor");
    const interrupted = store.getSession(session.id)!;
    expect(interrupted.status).toBe("resumable");
    expect(interrupted.interruptedPrompt).toBe("finish the refactor");

    store.resume(session.id);
    expect(store.getSession(session.id)?.status).toBe("running");
  });

  it("keeps activity and status helpers aligned with Flutter", () => {
    const store = makeStore();
    const session = store.createSession();
    store.requestApproval(session.id);
    const waiting = store.getSession(session.id)!;
    expect(effectiveSessionStatus(waiting, [])).toBe("waiting_approval");
    expect(activityForSession(waiting, {})).toBe("waiting_approval");
    expect(sessionActivityLabel("running_cmd")).toBe("正在执行命令");
  });
});

describe("ChatStore parallel slots", () => {
  it("gives every session its own slot and never stops the others", () => {
    const store = makeStore();
    const a = store.createSession({ title: "A" });
    const b = store.createSession({ title: "B" });
    const c = store.createSession({ title: "C" });
    expect(new Set([a.slot, b.slot, c.slot]).size).toBe(3);
    expect(a.slot).toBe("chat1");
    expect(c.slot).toBe("chat3");

    store.startRun(a.id);
    store.startRun(b.id);
    expect(store.getSnapshot().runningSessionIds.sort()).toEqual([a.id, b.id].sort());

    store.selectSession(a.id);
    const d = store.createSession({ title: "D" });
    expect(store.getSnapshot().activeSessionId).toBe(d.id);
    expect(store.getSession(a.id)?.status).toBe("running");
    expect(store.getSession(b.id)?.status).toBe("running");
    expect(d.slot).toBe("chat4");
  });

  it("isolates activities and modified files between slots", () => {
    const store = makeStore();
    const a = store.createSession({ title: "A", workspace: "D:/work/one" });
    const b = store.createSession({ title: "B", workspace: "D:/work/two" });
    store.startRun(a.id);
    store.startRun(b.id);

    store.setActivity(a.id, "editing");
    store.addModifiedFile(a.id, "D:/work/one/src/App.tsx");

    expect(store.getSnapshot().activities[a.id]).toBe("editing");
    expect(store.getSnapshot().activities[b.id]).toBe("thinking");
    expect(store.getSession(a.id)?.modifiedFiles).toEqual(["d:\\work\\one\\src\\app.tsx"]);
    expect(store.getSession(b.id)?.modifiedFiles).toEqual([]);

    store.complete(a.id);
    expect(store.getSession(b.id)?.status).toBe("running");
  });
});

describe("ChatStore retry", () => {
  it("preserves modified files and only bumps the retry counter", () => {
    const store = makeStore();
    const session = store.createSession({ title: "Retry", workspace: "D:/proj" });
    store.startRun(session.id);
    store.addModifiedFile(session.id, "D:/proj/src/a.ts");
    store.addModifiedFile(session.id, "D:\\proj\\src\\A.TS");
    store.setModifiedFiles(session.id, ["D:/proj/src/a.ts", "D:/proj/src/b.ts"]);
    store.setMessageCount(session.id, 6);
    const before = store.getSession(session.id)!;

    store.retry(session.id);
    const after = store.getSession(session.id)!;
    expect(after.status).toBe("running");
    expect(after.retryCount).toBe(1);
    expect(after.modifiedFiles).toEqual(before.modifiedFiles);
    expect(after.modifiedFiles).toEqual(["d:\\proj\\src\\a.ts", "d:\\proj\\src\\b.ts"]);
    expect(after.messageCount).toBe(6);
  });

  it("deduplicates canonical variants of the same file", () => {
    const store = makeStore();
    const session = store.createSession({ workspace: "D:/proj" });
    expect(store.addModifiedFile(session.id, "D:/proj/src/a.ts")).toBe(true);
    expect(store.addModifiedFile(session.id, "d:\\proj\\src\\A.TS")).toBe(false);
    expect(store.getSession(session.id)?.modifiedFiles).toHaveLength(1);
  });
});

describe("ChatStore snapshot", () => {
  it("notifies subscribers and keeps a stable snapshot between changes", () => {
    const store = makeStore();
    const listener = vi.fn();
    store.subscribe(listener);
    const before = store.getSnapshot();
    expect(store.getSnapshot()).toBe(before);

    const session = store.createSession();
    expect(listener).toHaveBeenCalledTimes(1);
    expect(store.getSnapshot()).not.toBe(before);
    expect(store.getSnapshot().sessions[0].id).toBe(session.id);
  });

  it("selects, deletes and falls back to the next active session", () => {
    const store = makeStore();
    const a = store.createSession({ title: "A" });
    const b = store.createSession({ title: "B" });
    expect(store.selectSession(a.id)).toBe(true);
    expect(store.getSnapshot().activeSessionId).toBe(a.id);

    expect(store.deleteSession(a.id)).toBe(true);
    expect(store.getSession(a.id)).toBeNull();
    expect(store.getSnapshot().activeSessionId).toBe(b.id);
    expect(store.deleteSession("missing")).toBe(false);
  });
});

describe("timeline step reducers", () => {
  it("assigns monotonic seq numbers and sorts strictly by seq", () => {
    let steps: TimelineStep[] = [];
    steps = appendTimelineThinking(steps, "先看仓库结构", 500);
    steps = appendTimelineStepNote(steps, "我先确认入口。");
    steps = upsertTimelineAction(steps, {
      id: "tool-1",
      kind: "run",
      target: "npm test",
      command: "npm test",
      status: "running",
    });
    steps = appendTimelineFileChange(steps, {
      path: "D:\\work\\a.ts",
      status: "M",
      additions: 2,
      deletions: 1,
    });
    steps = appendTimelineThinking(steps, "测试通过后再构建", 300);
    steps = upsertTimelineAction(steps, {
      id: "tool-2",
      kind: "run",
      target: "npm run build",
      command: "npm run build",
      status: "done",
    });

    expect(steps.map((step) => step.seq)).toEqual([1, 2, 3, 4, 5, 6]);
    expect(steps.map((step) => step.kind)).toEqual([
      "thinking",
      "step_note",
      "action",
      "file_change",
      "thinking",
      "action",
    ]);
    expect(nextTimelineSeq(steps)).toBe(7);

    const shuffled = [steps[2], steps[0], steps[5], steps[1], steps[4], steps[3]];
    expect(sortTimelineSteps(shuffled).map((step) => step.seq)).toEqual([
      1, 2, 3, 4, 5, 6,
    ]);
  });

  it("updates the same action row without consuming another seq", () => {
    let steps = upsertTimelineAction([], {
      id: "tool-1",
      kind: "run",
      target: "npm test",
      status: "running",
    });
    steps = upsertTimelineAction(steps, {
      id: "tool-1",
      kind: "run",
      target: "npm test",
      command: "npm test",
      output: "PASS 42 tests",
      status: "done",
    });
    expect(steps).toHaveLength(1);
    expect(steps[0]).toMatchObject({
      kind: "action",
      seq: 1,
      action: { command: "npm test", output: "PASS 42 tests", status: "done" },
    });
  });

  it("demotes mid-turn text into step_note and clears the final answer buffer", () => {
    const demoted = demoteFinalAnswerToStepNote([], "我先读取配置，然后修改入口。");
    expect(demoted.answer).toBe("");
    expect(demoted.steps).toHaveLength(1);
    expect(demoted.steps[0]).toMatchObject({
      kind: "step_note",
      seq: 1,
      text: "我先读取配置，然后修改入口。",
    });

    const blank = demoteFinalAnswerToStepNote(demoted.steps, "   \n");
    expect(blank.steps).toHaveLength(1);
    expect(blank.answer).toBe("   \n");

    const final = demoteFinalAnswerToStepNote(demoted.steps, "最终结论");
    expect(final.steps).toHaveLength(2);
    expect(final.answer).toBe("");
  });

  it("does not duplicate an identical trailing step_note", () => {
    let steps = appendTimelineStepNote([], "同一句旁白");
    steps = appendTimelineStepNote(steps, "同一句旁白");
    expect(steps).toHaveLength(1);
  });

  it("keeps the largest duration when a later frame reports 0ms", () => {
    let steps = appendTimelineThinking([], "先看仓库结构", 12_400);
    expect(steps[0]).toMatchObject({ kind: "thinking", durationMs: 12_400 });

    // The terminal summary frame re-sends its thinking with a zero measurement.
    steps = appendTimelineThinking(steps, "，再看入口", 0);
    expect(steps).toHaveLength(1);
    expect(steps[0]).toMatchObject({ kind: "thinking", durationMs: 12_400 });
    expect((steps[0] as { text: string }).text).toBe("先看仓库结构，再看入口");

    // An omitted duration never drops what was already measured either.
    steps = appendTimelineThinking(steps, "。", undefined);
    expect(steps[0]).toMatchObject({ durationMs: 12_400 });

    // A longer burst still wins.
    steps = appendTimelineThinking(steps, "", 1);
    steps = appendTimelineThinking(steps, "继续", 9_000);
    expect(steps[0]).toMatchObject({ durationMs: 12_400 });
  });
});
