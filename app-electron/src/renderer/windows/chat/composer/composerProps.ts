/**
 * ChatInputCard 的对外 props 契约与模型 / 审批方式选项常量。
 */

import type { ReactNode } from "react";
import type {
  CommandChip,
  InputAttachment,
  ModelOption,
  PersonaOption,
  QuoteChip,
  RunMode,
  ThinkingEffort,
  TokenUsage,
  UsageDetails,
} from "./types";

export interface ChatInputCardProps {
  value: string;
  onChange: (value: string) => void;
  onSend?: (value: string) => void;
  onStop?: () => void;
  running?: boolean;
  attachments?: readonly InputAttachment[];
  onAddAttachment?: () => void;
  onAddProject?: () => void;
  onOpenArena?: () => void;
  onOpenKnowledge?: () => void;
  onOpenMemory?: () => void;
  onRemoveAttachment?: (id: string) => void;
  /**
   * Batch 5：点击附件卡片「在文件管理器中打开」。缺省时走
   * `window.lunac.revealInFolder`，再退到 daemon 的 `/api/core/fs/reveal`。
   */
  onRevealAttachment?: (path: string) => void;
  /** Files dropped onto the card or pasted with Ctrl+V. */
  onAttachFiles?: (attachments: InputAttachment[]) => void;
  personas?: readonly PersonaOption[];
  activePersonaId?: string;
  onSelectPersona?: (id: string) => void;
  models?: readonly ModelOption[];
  activeModelId?: string;
  onSelectModel?: (id: string) => void;
  thinkingEffort?: ThinkingEffort;
  onThinkingEffortChange?: (effort: ThinkingEffort) => void;
  /**
   * Batch 5 / Model-1：按模型 id 独立改思考力度。传了它，弹窗里的分段只改
   * **那一行模型**；没传则退化为旧的全局回调。
   */
  onModelThinkingEffortChange?: (modelId: string, effort: ThinkingEffort) => void;
  runMode?: RunMode;
  onRunModeChange?: (mode: RunMode) => void;
  /** Opens the universal workspace search from the input toolbar. */
  onOpenSearch?: () => void;
  /** Toggles the independent side-question drawer. */
  sideChatOpen?: boolean;
  onOpenSideChat?: () => void;
  /** Real session token usage shown in the left half of the dual slot. */
  tokenUsage?: TokenUsage;
  /** Context-window occupancy shown in the right half; defaults to `tokenUsage`. */
  contextUsage?: TokenUsage;
  /** Input / output / reasoning / cache / cost / duration for the hover panel. */
  usageDetails?: UsageDetails;
  /** Right hover capsule: opens the 上下文 tab in the preview workspace. */
  onOpenContextTab?: () => void;
  /** 上下文标签页当前是否在工作站前台显示（高亮底部「上下文」胶囊）。 */
  contextTabActive?: boolean;
  /** Batch 5 / UI-2：用量面板里的「查看详细用量」→「AI 设置 → 用量与成本」。 */
  onOpenUsageSettings?: () => void;
  /** Passages quoted from the stream, rendered as chips above the textarea. */
  quotes?: readonly QuoteChip[];
  onRemoveQuote?: (id: string) => void;
  /** Slash commands staged as chips. */
  commands?: readonly CommandChip[];
  onRemoveCommand?: (id: string) => void;
  /** Batch 3 / Quote-1：内联 `@` 引用面板的「跳转」，交给对话流定位原文。 */
  onJumpToQuote?: (excerpt: string) => void;
  minLines?: number;
  /**
   * Batch 2B：侧对话内嵌模式。隐藏主对话专属元素（用量 / 上下文双进度条、
   * 人格胶囊、审批方式胶囊），并收紧输入区高度；其余（蓝色引用胶囊、附件
   * 芯片、模型切换器、发送 / 停止）与主对话完全同款。
   */
  compactSide?: boolean;
  /** 侧对话右下角的可选插槽（如「同步主上下文」icon 开关），位于发送按钮左侧。 */
  trailingSlot?: ReactNode;
}

export const RUN_MODE_DESCRIPTIONS: Readonly<Record<RunMode, string>> = {
  allowlist: "白名单内的工具自动放行，其余写入与命令仍逐次询问。",
  manual: "每一次写入、命令与网络访问都会先询问你。",
  auto: "完全自动执行，不再逐次询问；请只在可信工作区使用。",
};

export const THINKING_EFFORTS: ReadonlyArray<{ id: ThinkingEffort; label: string }> = [
  { id: "off", label: "关" },
  { id: "low", label: "低" },
  { id: "medium", label: "中" },
  { id: "high", label: "高" },
];

/** Effort always renders as `思考 关 / 思考 低 / 思考 中 / 思考 高`, pill and pager alike. */
export function effortLabel(effort: ThinkingEffort): string {
  const row = THINKING_EFFORTS.find((item) => item.id === effort);
  return `思考 ${row?.label ?? "中"}`;
}

/** 未知 / 空字符串 → `undefined`，由调用方决定回落值。 */
export function parseThinkingEffort(value?: string | null): ThinkingEffort | undefined {
  const text = (value ?? "").trim().toLowerCase();
  return text === "off" || text === "low" || text === "medium" || text === "high"
    ? text
    : undefined;
}

/** Batch 5 / Model-1：某个模型自己的思考力度；没存过就回退到全局默认值。 */
export function thinkingEffortForModel(
  model?: Pick<ModelOption, "thinkingEffort"> | null,
  fallback: ThinkingEffort = "medium",
): ThinkingEffort {
  return parseThinkingEffort(model?.thinkingEffort) ?? fallback;
}

/**
 * Batch 2 / 独立思考力度：模型选择弹窗里某一行的选中档位。
 *
 * - 该模型自己存过 `thinkingEffort` → 用它；
 * - 否则只有**当前激活模型**才回落到全局 `thinkingEffort`；
 * - 未激活且没单独设过的模型 → `undefined`（未覆盖态，一个档位都不亮）。
 *
 * 这样改了模型 A 的档位，模型 B 不会跟着一起亮。
 */
export function modelRowEffort(
  model: Pick<ModelOption, "thinkingEffort"> | null | undefined,
  isActive: boolean,
  globalEffort: ThinkingEffort = "medium",
): ThinkingEffort | undefined {
  return parseThinkingEffort(model?.thinkingEffort) ?? (isActive ? globalEffort : undefined);
}

/** Batch 5 / UI-2：底栏左侧胶囊文案（用量 + 缓存命中率）。 */
export const USAGE_CAPSULE_LABEL = "用量";
/** Batch 5 / UI-2：底栏右侧胶囊文案。 */
export const CONTEXT_CAPSULE_LABEL = "上下文";
/** Batch 5 / UI-2：用量独立面板里跳去设置页的入口。 */
export const USAGE_DETAIL_ENTRY_LABEL = "查看详细用量";

export const RUN_MODES: ReadonlyArray<{ id: RunMode; label: string }> = [
  { id: "allowlist", label: "白名单" },
  { id: "manual", label: "逐次询问" },
  { id: "auto", label: "完全自动" },
];

/**
 * Row subtitle in the model card: the provider prefix when the id carries one
 * (`openai:gpt-5` -> `OpenAI`), otherwise plain `自定义模型`.
 */
export function modelRowSubtitle(id: string): string {
  const separator = id.indexOf(":");
  if (separator <= 0) {
    return "自定义模型";
  }
  const provider = id.slice(0, separator).trim();
  return provider ? `${provider.slice(0, 1).toUpperCase()}${provider.slice(1)}` : "自定义模型";
}
