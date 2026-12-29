import { useEffect, useRef, useState } from "react";

/**
 * Batch 14：自由输入的受控数字草稿框（EQ `dB` / `Q` / `Hz`、Preamp、延迟、平衡、
 * 高低音…… 全部数字文本框都走它）。
 *
 * 为什么不用 `type="number"`：浏览器的 number 输入在内容被删空时 `value` 就变
 * `""`，旧写法立刻把 `Number("") === 0` 写回外部的 `value={...}` —— 用户刚想
 * 敲 `-`（负号）或 `.`（小数点）就被 0 顶回去，根本没法输。这里保持 `draft`
 * 字符串：
 *   · 聚焦编辑期间，`""` / `"-"` / `"."` / `"-."` / `"-0."` 等中间态自由存在，
 *     绝不在 `onChange` 时强制回退 0；
 *   · 只有能解析成合法有限数字（`/^[+-]?\d+(\.\d+)?$/`）时才 `onCommit(clamp(num))`
 *     更新外部 DSP 参数；外部值变化不回写正在编辑的草稿；
 *   · 失焦 / 回车：合法数字则 commit 并格式化，空值或只有符号则回退到上一次
 *     有效值（或 `fallback`）并退出编辑态；Esc 取消本次编辑回到原值。
 */
export interface DraftNumberInputProps {
  value: number;
  onCommit: (value: number) => void;
  /** 外部 clamp（超范围时夹回合法区间后再写回 DSP）。 */
  clamp?: (value: number) => number;
  /** 未聚焦时的展示格式（默认一位小数）。 */
  format?: (value: number) => string;
  className?: string;
  "aria-label": string;
  min?: number;
  max?: number;
  step?: number;
  disabled?: boolean;
  /** 清空 / 只输符号后失焦时回退的值（不给就用上一次有效值）。 */
  fallback?: number;
}

export const DRAFT_NUMBER_PATTERN = /^[+-]?\d+(\.\d+)?$/;

export function DraftNumberInput({
  value,
  onCommit,
  clamp,
  format,
  className,
  min,
  max,
  step,
  disabled,
  fallback,
  ...aria
}: DraftNumberInputProps) {
  const display = format ? format(value) : String(Number(value.toFixed(1)));
  const [draft, setDraft] = useState(display);
  const [focused, setFocused] = useState(false);
  const lastValid = useRef(value);
  /** 聚焦那一刻的值：Esc 取消本次编辑就回到它。 */
  const focusStart = useRef(value);

  // 未聚焦时跟随外部值；聚焦编辑期间绝不覆写用户正在敲的草稿。
  useEffect(() => {
    if (!focused) {
      setDraft(display);
      lastValid.current = value;
    }
  }, [display, focused, value]);

  const normalize = (parsed: number) => (clamp ? clamp(parsed) : parsed);

  const commitDraft = (raw: string): number | null => {
    const trimmed = raw.trim();
    if (!DRAFT_NUMBER_PATTERN.test(trimmed)) {
      return null;
    }
    const parsed = Number(trimmed);
    if (!Number.isFinite(parsed)) {
      return null;
    }
    return normalize(parsed);
  };

  return (
    <input
      {...aria}
      className={className}
      type="text"
      inputMode="decimal"
      autoComplete="off"
      spellCheck={false}
      min={min}
      max={max}
      step={step}
      disabled={disabled}
      value={focused ? draft : display}
      onFocus={(event) => {
        setFocused(true);
        setDraft(event.target.value);
        lastValid.current = value;
        focusStart.current = value;
      }}
      onChange={(event) => {
        const next = event.target.value;
        setDraft(next);
        const committed = commitDraft(next);
        if (committed !== null) {
          lastValid.current = committed;
          onCommit(committed);
        }
      }}
      onBlur={() => {
        // Esc 已经退出编辑态：这次 blur 不得把草稿再提交一遍。
        if (!focused) {
          return;
        }
        const committed = commitDraft(draft) ?? lastValid.current ?? fallback ?? 0;
        if (commitDraft(draft) === null) {
          // 空 / 只有符号：回退到上一次有效值，并把它写回 DSP（不一致时）。
          onCommit(committed);
        }
        lastValid.current = committed;
        setFocused(false);
        setDraft(format ? format(committed) : String(Number(committed.toFixed(1))));
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.currentTarget.blur();
          return;
        }
        if (event.key === "Escape") {
          // 取消本次编辑：回到聚焦时的原值并退出编辑态（不失焦也能看到结果）。
          event.preventDefault();
          event.stopPropagation();
          const original = focusStart.current;
          setDraft(format ? format(original) : String(Number(original.toFixed(1))));
          setFocused(false);
          if (original !== value) {
            onCommit(original);
          }
        }
      }}
    />
  );
}
