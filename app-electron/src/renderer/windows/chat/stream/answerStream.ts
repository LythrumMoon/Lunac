/**
 * Answer-buffer reconciliation for one streamed agent frame.
 *
 * Pure helpers behind `useChatAgentStream`: the answer bubble must keep every
 * text block that follows the last `tool_use` of a frame, and only the text
 * that preceded the tool call is demoted into the collapsed timeline.
 */

import {
  appendTimelineCommentaryNote,
  demoteFinalAnswerToStepNote,
  promoteTrailingStepNote,
  type TimelineStep,
} from "../../../stores/chatStore";
import {
  appendStreamedText,
  eventHasToolUse,
  type AgentEventPatch,
} from "./agentEventParsing";

export interface AnswerStreamState {
  answer: string;
  timelineSteps?: TimelineStep[] | undefined;
  /** 收到 `system/verify_reminder` 且主回答已存在后锁定主回答，后续文本归入核验条。 */
  verificationLocked?: boolean | undefined;
  /** 收尾核验补跑轮产出的简短核验说明。 */
  verificationNote?: string | undefined;
}

/** 判断是否为后端发出的收尾编译/类型检查补跑提醒帧。 */
export function isVerifyReminderEvent(event: Record<string, unknown>): boolean {
  return (
    event.type === "system" &&
    (event.subtype === "verify_reminder" || event.internal_phase === "verify_followup")
  );
}

/**
 * 判断一段阶段说明是否包含实质长文或 Markdown 结构（表格 / 多级标题 / 代码块 / 长文）。
 * 命中时在过程区走完整 Markdown 渲染，绝不压平换行成灰字砖墙。
 */
export function isSubstantialRichNote(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed) {
    return false;
  }
  if (trimmed.length > 240) {
    return true;
  }
  if (trimmed.includes("```")) {
    return true;
  }
  if (/^\s*#{1,4}\s+\S/m.test(trimmed)) {
    return true;
  }
  if (/\n\|[^\n]+\|/.test(trimmed)) {
    return true;
  }
  const nonEmptyLines = trimmed.split(/\r?\n/).filter((line) => line.trim().length > 0);
  if (nonEmptyLines.length >= 4 && (/\*\*[^*]+\*\*/.test(trimmed) || /^\s*[-*•\d]+[.)]?\s+/m.test(trimmed))) {
    return true;
  }
  return false;
}

/**
 * Apply one patch to the turn's answer buffer + timeline.
 *
 * - `assistant` whole frames arrive already split by block order
 *   (`patch.commentary` = text before the last `tool_use`, `patch.text` = text
 *   after it), so trailing reply text never gets demoted.
 * - Streaming `content_block_start` (tool_use) and other raw frames carry no
 *   block order: everything accumulated so far precedes the tool call, so it is
 *   demoted as before.
 * - Once `verificationLocked` is set (after `system/verify_reminder`), the
 *   existing main `answer` stays locked in place and follow-up verification text
 *   is routed into `verificationNote`.
 */
export function applyAnswerStreamFrame(
  state: AnswerStreamState,
  patch: AgentEventPatch,
  event: Record<string, unknown>,
): AnswerStreamState {
  let answer = state.answer ?? "";
  let timelineSteps = state.timelineSteps;
  let verificationLocked = Boolean(state.verificationLocked);
  let verificationNote = state.verificationNote ?? "";

  if (isVerifyReminderEvent(event)) {
    if (answer.trim().length > 0) {
      verificationLocked = true;
    }
    return {
      answer,
      timelineSteps,
      verificationLocked: verificationLocked || undefined,
      verificationNote: verificationNote || undefined,
    };
  }

  if (verificationLocked) {
    // 核验补跑轮：主回答锁定不动，绝不降级成 step_note；核验说明收入独立核验条。
    if (patch.commentary) {
      verificationNote = appendStreamedText(verificationNote, patch.commentary);
    }
    if (patch.text) {
      verificationNote = appendStreamedText(verificationNote, patch.text);
    }
    if (patch.result && !verificationNote.trim() && patch.result.trim() !== answer.trim()) {
      verificationNote = patch.result;
    }
    return {
      answer,
      timelineSteps,
      verificationLocked: true,
      verificationNote: verificationNote || undefined,
    };
  }

  if (patch.commentary) {
    timelineSteps = appendTimelineCommentaryNote(timelineSteps, patch.commentary);
  }
  if (patch.text) {
    answer = appendStreamedText(answer, patch.text);
  }
  if (patch.result && !answer.trim()) {
    answer = patch.result;
  }
  if (patch.kind !== "answer" && eventHasToolUse(event)) {
    const demoted = demoteFinalAnswerToStepNote(timelineSteps, answer);
    timelineSteps = demoted.steps;
    answer = demoted.answer;
  }
  return {
    answer,
    timelineSteps,
    verificationLocked: undefined,
    verificationNote: verificationNote || undefined,
  };
}

export interface AnswerCompletionFrame {
  /** Trailing answer text carried by the completing patch itself. */
  text?: string | undefined;
  /** Final answer from a `result` frame. */
  result?: string | undefined;
  /** Legacy `{delta}` / `{text}` terminal frame. */
  legacyNote?: string | undefined;
  /** Only a clean, non-failed finish may promote a trailing note. */
  allowPromotion: boolean;
}

/**
 * Pick the final answer when a turn completes. When nothing streamed into the
 * answer buffer but the timeline ends with a `step_note`, that note is the
 * last output the model produced: promote it back into the answer bubble.
 */
export function resolveCompletedAnswer(
  last: {
    answer?: string | undefined;
    timelineSteps?: TimelineStep[] | undefined;
    verificationLocked?: boolean | undefined;
    verificationNote?: string | undefined;
  },
  frame: AnswerCompletionFrame,
): {
  answer: string;
  timelineSteps?: TimelineStep[] | undefined;
  verificationNote?: string | undefined;
} {
  const streamed = (last.answer ?? "").trim();
  let verificationNote = (last.verificationNote ?? "").trim();
  if (last.verificationLocked && streamed) {
    const trailingVerify = (frame.text ?? frame.result ?? frame.legacyNote ?? "").trim();
    if (!verificationNote && trailingVerify && trailingVerify !== streamed) {
      verificationNote = trailingVerify;
    }
    return {
      answer: last.answer ?? "",
      timelineSteps: last.timelineSteps,
      verificationNote: verificationNote || undefined,
    };
  }
  let answer = streamed
    ? (last.answer ?? "")
    : (frame.text ?? frame.result ?? frame.legacyNote ?? last.answer ?? "");
  if (answer.trim() || !frame.allowPromotion) {
    return {
      answer,
      timelineSteps: last.timelineSteps,
      verificationNote: verificationNote || undefined,
    };
  }
  const promoted = promoteTrailingStepNote(last.timelineSteps);
  if (!promoted.answer.trim()) {
    return {
      answer,
      timelineSteps: last.timelineSteps,
      verificationNote: verificationNote || undefined,
    };
  }
  return {
    answer: promoted.answer,
    timelineSteps: promoted.steps.length > 0 ? promoted.steps : undefined,
    verificationNote: verificationNote || undefined,
  };
}
