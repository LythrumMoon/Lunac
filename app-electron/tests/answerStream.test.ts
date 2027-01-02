import { describe, expect, it } from "vitest";

import {
  appendTimelineCommentaryNote,
  appendTimelineStepNote,
  upsertTimelineAction,
  type TimelineStep,
} from "../src/renderer/stores/chatStore";
import {
  agentEventPatch,
  assistantTextParts,
  mergeChatActions,
  type ChatAction,
} from "../src/renderer/windows/chat/stream/agentEventParsing";
import {
  applyAnswerStreamFrame,
  isSubstantialRichNote,
  isVerifyReminderEvent,
  resolveCompletedAnswer,
} from "../src/renderer/windows/chat/stream/answerStream";

interface TurnState {
  answer: string;
  timelineSteps?: TimelineStep[] | undefined;
  actions?: ChatAction[] | undefined;
  verificationLocked?: boolean | undefined;
  verificationNote?: string | undefined;
}

const textBlock = (text: string) => ({ type: "text", text });
const toolBlock = (id: string, name: string) => ({
  type: "tool_use",
  id,
  name,
  input: {},
});
const assistantFrame = (content: unknown[]) => ({
  type: "assistant",
  message: { role: "assistant", content },
});
const textDelta = (text: string) => ({
  type: "stream_event",
  event: { type: "content_block_delta", delta: { type: "text_delta", text } },
});
const toolStart = (id: string, name: string) => ({
  type: "stream_event",
  event: {
    type: "content_block_start",
    content_block: { type: "tool_use", id, name, input: {} },
  },
});

/**
 * Mirrors the non-terminal / terminal branches of `useChatAgentStream` on top
 * of the pure helpers, so the three stream shapes can be replayed end to end.
 */
function feed(state: TurnState, ev: Record<string, unknown>): TurnState {
  const patch = agentEventPatch(ev);
  if (!patch) {
    return state;
  }
  if (patch.completed) {
    const resolved = resolveCompletedAnswer(state, {
      text: patch.text,
      result: patch.result,
      legacyNote: "",
      allowPromotion: ev.type === "result" && ev.subtype === "success",
    });
    return { ...state, answer: resolved.answer, timelineSteps: resolved.timelineSteps };
  }
  let steps = state.timelineSteps;
  const applied = applyAnswerStreamFrame(
    { answer: state.answer, timelineSteps: steps },
    patch,
    ev,
  );
  steps = applied.timelineSteps;
  let actions = state.actions;
  const incoming = patch.actions ?? [];
  if (incoming.length > 0) {
    actions = mergeChatActions(actions, incoming);
    for (const actionPatch of incoming) {
      const merged = actions.find((action) => action.id === actionPatch.id);
      if (merged) {
        steps = upsertTimelineAction(steps, merged);
      }
    }
  }
  return { answer: applied.answer, timelineSteps: steps, actions };
}

const noteTexts = (state: TurnState) =>
  (state.timelineSteps ?? [])
    .filter((step) => step.kind === "step_note")
    .map((step) => (step.kind === "step_note" ? step.text : ""));

describe("assistant frame block order", () => {
  it("splits text before the last tool_use from the trailing answer", () => {
    const parts = assistantTextParts([
      textBlock("先看下配置。"),
      toolBlock("t1", "Read"),
      textBlock("最终结论如下。"),
    ]);
    expect(parts).toEqual({ commentary: "先看下配置。", answer: "最终结论如下。" });
  });

  it("keeps every text block when the frame has no tool call", () => {
    expect(assistantTextParts([textBlock("最终答复")])).toEqual({
      commentary: "",
      answer: "最终答复",
    });
    expect(assistantTextParts([toolBlock("t1", "Read")])).toEqual({
      commentary: "",
      answer: "",
    });
  });

  it("emits commentary and trailing text as separate patch fields", () => {
    const patch = agentEventPatch(
      assistantFrame([
        textBlock("先看下配置。"),
        toolBlock("t1", "Read"),
        textBlock("最终结论如下。"),
      ]),
    );
    expect(patch).toMatchObject({
      kind: "answer",
      commentary: "先看下配置。",
      text: "最终结论如下。",
    });
    expect(patch?.actions).toHaveLength(1);
  });

  it("puts all text of a tool-less assistant frame into text", () => {
    const patch = agentEventPatch(assistantFrame([textBlock("最终答复")]));
    expect(patch).toMatchObject({ kind: "answer", text: "最终答复" });
    expect(patch?.commentary).toBeUndefined();
  });
});

describe("applyAnswerStreamFrame", () => {
  it("demotes only the commentary of a single assistant frame with a tool_use", () => {
    let state: TurnState = { answer: "" };
    state = feed(
      state,
      assistantFrame([textBlock("我先读一下文件。"), toolBlock("t1", "Read")]),
    );
    expect(state.answer).toBe("");
    expect(noteTexts(state)).toEqual(["我先读一下文件。"]);
    expect(
      (state.timelineSteps ?? []).some((step) => step.kind === "action"),
    ).toBe(true);
  });

  it("keeps text that follows the tool_use inside the same assistant frame", () => {
    let state: TurnState = { answer: "" };
    state = feed(
      state,
      assistantFrame([
        textBlock("我先读。"),
        toolBlock("t1", "Read"),
        textBlock("最终答复。"),
      ]),
    );
    expect(state.answer).toBe("最终答复。");
    expect(noteTexts(state)).toEqual(["我先读。"]);
  });

  it("does not duplicate a commentary already demoted by the tool_use start frame", () => {
    let state: TurnState = { answer: "" };
    state = feed(state, textDelta("我先读文件。"));
    state = feed(state, toolStart("t1", "Read"));
    expect(state.answer).toBe("");
    expect((state.timelineSteps ?? []).map((step) => step.kind)).toEqual([
      "step_note",
      "action",
    ]);

    state = feed(
      state,
      assistantFrame([textBlock("我先读文件。"), toolBlock("t1", "Read")]),
    );
    expect(state.answer).toBe("");
    expect(noteTexts(state)).toEqual(["我先读文件。"]);
  });

  it("keeps the streamed trailing answer when the assistant frame repeats it", () => {
    let state: TurnState = { answer: "" };
    state = feed(state, textDelta("先检查入口。"));
    state = feed(state, toolStart("t1", "Read"));
    state = feed(state, textDelta("全部通过，结论是没有问题。"));
    expect(state.answer).toBe("全部通过，结论是没有问题。");

    state = feed(
      state,
      assistantFrame([
        textBlock("先检查入口。"),
        toolBlock("t1", "Read"),
        textBlock("全部通过，结论是没有问题。"),
      ]),
    );
    expect(state.answer).toBe("全部通过，结论是没有问题。");
    expect(noteTexts(state)).toEqual(["先检查入口。"]);
  });

  it("still demotes accumulated text on a raw tool_use start frame", () => {
    let state: TurnState = { answer: "" };
    state = feed(state, textDelta("先确认当前实现。"));
    expect(state.answer).toBe("先确认当前实现。");
    state = feed(state, toolStart("t1", "Read"));
    expect(state.answer).toBe("");
    expect(noteTexts(state)).toEqual(["先确认当前实现。"]);
  });
});

describe("resolveCompletedAnswer", () => {
  it("keeps a streamed trailing answer even when the completion frame carries the full result", () => {
    const resolved = resolveCompletedAnswer(
      { answer: "全部通过。", timelineSteps: [appendTimelineStepNote([], "过程旁白")[0]] },
      {
        text: undefined,
        result: "先检查入口。全部通过。",
        legacyNote: "",
        allowPromotion: true,
      },
    );
    expect(resolved.answer).toBe("全部通过。");
  });

  it("uses the result frame text when nothing streamed", () => {
    const resolved = resolveCompletedAnswer(
      { answer: "" },
      { text: undefined, result: "最终结论", legacyNote: "", allowPromotion: true },
    );
    expect(resolved.answer).toBe("最终结论");
  });

  it("promotes a trailing step_note back into the answer on a clean finish", () => {
    let steps: TimelineStep[] = [];
    steps = appendTimelineStepNote(steps, "最终答复：已修好。");
    const resolved = resolveCompletedAnswer(
      { answer: "", timelineSteps: steps },
      { text: undefined, result: undefined, legacyNote: "", allowPromotion: true },
    );
    expect(resolved.answer).toBe("最终答复：已修好。");
    expect(resolved.timelineSteps).toBeUndefined();
  });

  it("refuses to promote when the turn paused or failed", () => {
    let steps: TimelineStep[] = [];
    steps = appendTimelineStepNote(steps, "我先看看这个文件。");
    const resolved = resolveCompletedAnswer(
      { answer: "", timelineSteps: steps },
      { text: undefined, result: undefined, legacyNote: "", allowPromotion: false },
    );
    expect(resolved.answer).toBe("");
    expect(resolved.timelineSteps).toHaveLength(1);
  });

  it("does not promote when an action step follows the trailing note", () => {
    let steps: TimelineStep[] = [];
    steps = appendTimelineStepNote(steps, "我先看看这个文件。");
    steps = upsertTimelineAction(steps, {
      id: "t1",
      kind: "analyze",
      target: "Read",
      tool: "Read",
      status: "done",
    });
    const resolved = resolveCompletedAnswer(
      { answer: "", timelineSteps: steps },
      { text: undefined, result: undefined, legacyNote: "", allowPromotion: true },
    );
    expect(resolved.answer).toBe("");
    expect(resolved.timelineSteps).toHaveLength(2);
  });
});

describe("appendTimelineCommentaryNote", () => {
  it("skips commentary that already exists as an earlier step_note even with action rows after it", () => {
    let steps: TimelineStep[] = [];
    steps = appendTimelineCommentaryNote(steps, "先确认当前实现。");
    steps = upsertTimelineAction(steps, {
      id: "t1",
      kind: "analyze",
      target: "Read",
      tool: "Read",
      status: "running",
    });
    steps = appendTimelineCommentaryNote(steps, "先确认当前实现。");
    expect(steps.filter((step) => step.kind === "step_note")).toHaveLength(1);
  });

  it("appends commentary that is genuinely new", () => {
    let steps: TimelineStep[] = [];
    steps = appendTimelineCommentaryNote(steps, "先确认当前实现。");
    steps = appendTimelineCommentaryNote(steps, "改完再跑测试。");
    expect(steps.filter((step) => step.kind === "step_note")).toHaveLength(2);
  });
});

describe("replayed turns", () => {
  it("text -> hidden tool -> no further text still surfaces the final answer", () => {
    let state: TurnState = { answer: "" };
    state = feed(state, textDelta("最终答复：已修好。"));
    state = feed(state, toolStart("td1", "TodoWrite"));
    expect(state.answer).toBe("");
    state = feed(
      state,
      assistantFrame([
        textBlock("最终答复：已修好。"),
        toolBlock("td1", "TodoWrite"),
      ]),
    );
    expect(noteTexts(state)).toEqual(["最终答复：已修好。"]);

    state = feed(state, { type: "result", subtype: "success", result: "" });
    expect(state.answer).toBe("最终答复：已修好。");
  });

  it("text -> visible tool -> result frame restores the final answer", () => {
    let state: TurnState = { answer: "" };
    state = feed(state, textDelta("最终答复：已修好。"));
    state = feed(state, toolStart("t1", "Read"));
    state = feed(
      state,
      assistantFrame([
        textBlock("最终答复：已修好。"),
        toolBlock("t1", "Read"),
      ]),
    );
    expect(state.answer).toBe("");
    expect(noteTexts(state)).toEqual(["最终答复：已修好。"]);

    state = feed(state, {
      type: "result",
      subtype: "success",
      result: "最终答复：已修好。",
    });
    expect(state.answer).toBe("最终答复：已修好。");
  });

  it("plain text completion keeps the streamed answer", () => {
    let state: TurnState = { answer: "" };
    state = feed(state, textDelta("最终答复。"));
    state = feed(state, assistantFrame([textBlock("最终答复。")]));
    state = feed(state, { type: "result", subtype: "success", result: "最终答复。" });
    expect(state.answer).toBe("最终答复。");
    expect(noteTexts(state)).toEqual([]);
  });

  it("locks main report on verify_reminder and routes follow-up into verificationNote", () => {
    const mainReport = "## 结论\n\n| 机制 | 触发条件 |\n| --- | --- |\n| 实测 | 仓库无改动 |";
    let state: TurnState = { answer: "" };
    state = feed(state, textDelta(mainReport));
    const verifyEvent = {
      type: "system",
      subtype: "verify_reminder",
      internal_phase: "verify_followup",
    };
    expect(isVerifyReminderEvent(verifyEvent)).toBe(true);
    state = { ...state, verificationLocked: true };
    // Follow-up git status tool_use must NOT demote the main report!
    const afterTool = applyAnswerStreamFrame(
      {
        answer: state.answer,
        timelineSteps: state.timelineSteps,
        verificationLocked: state.verificationLocked,
        verificationNote: state.verificationNote,
      },
      agentEventPatch(toolStart("v1", "Cmd"))!,
      toolStart("v1", "Cmd"),
    );
    expect(afterTool.answer).toBe(mainReport);
    expect(noteTexts(afterTool)).toEqual([]);

    const afterVerifyReply = applyAnswerStreamFrame(
      afterTool,
      agentEventPatch(textDelta("核验通过：仓库无未提交源码改动。"))!,
      textDelta("核验通过：仓库无未提交源码改动。"),
    );
    expect(afterVerifyReply.answer).toBe(mainReport);
    expect(afterVerifyReply.verificationNote).toBe("核验通过：仓库无未提交源码改动。");

    const done = resolveCompletedAnswer(afterVerifyReply, {
      result: "核验通过：仓库无未提交源码改动。",
      allowPromotion: true,
    });
    expect(done.answer).toBe(mainReport);
    expect(done.verificationNote).toBe("核验通过：仓库无未提交源码改动。");
  });

  it("classifies long prose and Markdown tables/headings as rich notes", () => {
    expect(isSubstantialRichNote("我先读一下配置。")).toBe(false);
    expect(isSubstantialRichNote("## 标题\n正文")).toBe(true);
    expect(isSubstantialRichNote("总结：\n| A | B |\n| - | - |")).toBe(true);
    expect(isSubstantialRichNote("x".repeat(250))).toBe(true);
  });
});
