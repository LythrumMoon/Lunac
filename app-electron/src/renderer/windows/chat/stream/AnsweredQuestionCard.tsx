/**
 * Collapsed AskUserQuestion result card plus the helpers that turn one
 * finished tool call into question / answer pairs.
 *
 * Extracted verbatim from ChatStream.tsx (Slice M3) as a pure structural
 * split; the moved symbols keep their original names and bodies.
 */

import { useState } from "react";

import { clipExcerpt } from "./formatters";
import type { ChatAction } from "./agentEventParsing";

export interface AnsweredQuestion {
  question: string;
  answer: string;
}

/**
 * 3.3-A：从 `AskUserQuestion` 的 `tool_use` 输入取回原问题，再把 `tool_result`
 * 里那句英文 `User has answered your questions: "question-0" = "..."` 拆成逐条
 * 问答。两边的编号对不上时退回 `question-N` 落单显示，绝不吞掉用户的答案。
 */
export function questionAnswerPairs(
  questions: readonly string[],
  output: string,
): AnsweredQuestion[] {
  const pairs: AnsweredQuestion[] = [];
  const pattern = /"([^"]+)"\s*=\s*"([^"]*)"/g;
  let match = pattern.exec(output);
  while (match) {
    const key = match[1] ?? "";
    const answer = (match[2] ?? "").trim();
    const numbered = /^question-(\d+)$/.exec(key);
    const byIndex = numbered ? questions[Number(numbered[1])] : undefined;
    const byText = questions.find((entry) => entry === key);
    if (answer) {
      pairs.push({ question: byIndex ?? byText ?? key, answer });
    }
    match = pattern.exec(output);
  }
  return pairs;
}

/** 解析一个已完成 `AskUserQuestion` 动作里的「原问题 → 用户答案」。 */
export function answeredQuestions(action: ChatAction): AnsweredQuestion[] {
  if (action.tool !== "AskUserQuestion") {
    return [];
  }
  const output = (action.output ?? "").trim();
  if (!output) {
    return [];
  }
  const questions: string[] = [];
  if (action.raw) {
    try {
      const parsed: unknown = JSON.parse(action.raw);
      const list = (parsed as { questions?: unknown })?.questions;
      if (Array.isArray(list)) {
        for (const entry of list) {
          const record = entry as { question?: unknown; header?: unknown };
          const text =
            typeof record?.question === "string" && record.question
              ? record.question
              : typeof record?.header === "string"
                ? record.header
                : "";
          questions.push(text);
        }
      }
    } catch {
      // 输入不是 JSON 时只按 `question-N` 编号兜底，不阻断渲染。
    }
  }
  return questionAnswerPairs(questions, output);
}

/** 折叠态那一行的答案预览（多题用分号串起来，再截断）。 */
export function answeredPreview(pairs: readonly AnsweredQuestion[], max = 42): string {
  return clipExcerpt(
    pairs
      .map((pair) => pair.answer)
      .filter((answer) => answer.length > 0)
      .join("；"),
    max,
  );
}

/**
 * 3.3-A：`AskUserQuestion` 问完后的极简折叠卡片。
 *
 * 常态一行 `已回答 · <答案预览>`；点开逐条列出原问题与用户答案。
 */
export function AnsweredQuestionCard({ action }: { action: ChatAction }) {
  const [open, setOpen] = useState(false);
  const pairs = answeredQuestions(action);
  if (pairs.length === 0) {
    return null;
  }
  return (
    <div
      className="lunac-answered-card"
      data-testid="answered-question-card"
      data-open={open ? "true" : "false"}
    >
      <button
        type="button"
        className="lunac-answered-card__summary"
        aria-expanded={open}
        aria-label={`已回答 ${pairs.length} 题${open ? "，收起" : "，展开"}`}
        onClick={() => setOpen((current) => !current)}
      >
        <svg
          className="lunac-answered-card__check"
          width="11"
          height="11"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2.4"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M4 12.5l5 5L20 6.5" />
        </svg>
        <span className="lunac-answered-card__label">已回答</span>
        <span className="lunac-answered-card__sep" aria-hidden="true">
          ·
        </span>
        <span className="lunac-answered-card__preview">{answeredPreview(pairs)}</span>
        <svg
          className="lunac-answered-card__chevron"
          width="10"
          height="10"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M9 6l6 6l-6 6" />
        </svg>
      </button>
      {open ? (
        <ul className="lunac-answered-card__list">
          {pairs.map((pair, index) => (
            <li key={`${pair.question}:${index}`} className="lunac-answered-card__item">
              <span className="lunac-answered-card__question">{pair.question}</span>
              <span className="lunac-answered-card__answer">{pair.answer}</span>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}
