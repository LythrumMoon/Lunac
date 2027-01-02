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
 */
export function applyAnswerStreamFrame(
  state: AnswerStreamState,
  patch: AgentEventPatch,
  event: Record<string, unknown>,
): AnswerStreamState {
  let answer = state.answer ?? "";
  let timelineSteps = state.timelineSteps;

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
  return { answer, timelineSteps };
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
  last: { answer?: string | undefined; timelineSteps?: TimelineStep[] | undefined },
  frame: AnswerCompletionFrame,
): { answer: string; timelineSteps?: TimelineStep[] | undefined } {
  const streamed = (last.answer ?? "").trim();
  let answer = streamed
    ? (last.answer ?? "")
    : (frame.text ?? frame.result ?? frame.legacyNote ?? last.answer ?? "");
  if (answer.trim() || !frame.allowPromotion) {
    return { answer, timelineSteps: last.timelineSteps };
  }
  const promoted = promoteTrailingStepNote(last.timelineSteps);
  if (!promoted.answer.trim()) {
    return { answer, timelineSteps: last.timelineSteps };
  }
  return {
    answer: promoted.answer,
    timelineSteps: promoted.steps.length > 0 ? promoted.steps : undefined,
  };
}
