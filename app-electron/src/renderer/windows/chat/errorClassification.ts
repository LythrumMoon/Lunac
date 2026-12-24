/**
 * Turns raw agent / transport failures into short, user-facing cards.
 *
 * Only system-level fatal failures (`network` / `model` / `process`, plus an
 * unknown terminal failure) may render a ChatErrorCard. Tool execution errors
 * (`tool`) are recoverable model-facing errors: they stay in the timeline and
 * must never be written to `turn.error` or flip the turn to `执行出错`.
 *
 * The raw text (stderr, HTTP bodies, command lines) is never thrown away: it is
 * kept in `technical` and only shown inside the expandable "技术详情" fold.
 */

export type ChatErrorCategory = "network" | "model" | "process" | "tool" | "unknown";

export interface ClassifiedChatError {
  category: ChatErrorCategory;
  /** Short category label, e.g. "网络/DNS 连接异常". */
  title: string;
  /** Plain-language explanation of what happened. */
  explanation: string;
  /** One actionable next step. */
  suggestion: string;
  /** Raw command / stderr / response body, shown only on demand. */
  technical: string;
}

interface Rule {
  category: Exclude<ChatErrorCategory, "unknown">;
  needles: readonly string[];
}

const RULES: readonly Rule[] = [
  {
    category: "model",
    needles: [
      "401",
      "403",
      "429",
      "unauthorized",
      "invalid api key",
      "invalid_api_key",
      "authentication",
      "鉴权",
      "api key",
      "quota",
      "rate limit",
      "限流",
      "额度",
      "余额",
      "overloaded",
      "529",
      "model not found",
    ],
  },
  {
    category: "process",
    needles: [
      "agent process exited",
      "process exited unexpectedly",
      "process crashed",
      "agent crashed",
      "process panic",
      "panicked",
      "panic",
      "fatal error",
      "segmentation fault",
      "stack overflow",
      "进程崩溃",
      "进程异常退出",
      "进程退出",
    ],
  },
  {
    category: "tool",
    needles: [
      "bash",
      "powershell",
      "cmd /c",
      "tool",
      "工具",
      "permission denied",
      "eacces",
      "access denied",
      "权限",
      "enoent",
      "no such file",
      "file not found",
      "path not found",
      "路径",
      "文件不存在",
      "command failed",
      "command timed out",
      "exit code",
      "stderr",
      "user denied",
    ],
  },
  {
    category: "network",
    needles: [
      "dns",
      "name resolution",
      "getaddrinfo",
      "enotfound",
      "eai_again",
      "connection refused",
      "connection reset",
      "econnrefused",
      "econnreset",
      "etimedout",
      "timed out",
      "timeout",
      "超时",
      "network",
      "网络",
      "proxy",
      "代理",
      "certificate",
      "tls",
      "连不上",
      "无法连接",
    ],
  },
];

const COPY: Record<
  Exclude<ChatErrorCategory, "unknown">,
  Pick<ClassifiedChatError, "title" | "explanation" | "suggestion">
> = {
  network: {
    title: "网络/DNS 连接异常",
    explanation: "暂时连不上模型服务，通常是网络、代理或 DNS 解析出了问题。",
    suggestion: "检查网络与代理设置后重试；若刚改过代理配置，关闭并重新打开 AI 窗口即可刷新连接。",
  },
  model: {
    title: "模型鉴权/配额/限流",
    explanation: "模型服务拒绝了这次请求，可能是密钥失效、额度用尽或请求过于频繁。",
    suggestion: "到 AI 设置里确认密钥与模型，稍等片刻再试，或切换到其它已保存的模型。",
  },
  process: {
    title: "Agent 进程异常",
    explanation: "负责执行本次任务的 Agent 进程意外退出或崩溃，当前回合没有正常完成。",
    suggestion: "直接点击重试重新启动本轮；若反复出现，请展开技术详情并反馈给维护者。",
  },
  tool: {
    title: "工具执行/权限/路径异常",
    explanation: "某个工具没能完成，可能是权限不足、路径不存在或命令本身失败；模型可以自行调整。",
    suggestion: "这类错误会回到模型继续修复；如持续失败可直接补充指示。",
  },
};

const UNKNOWN: Pick<ClassifiedChatError, "title" | "explanation" | "suggestion"> = {
  title: "请求未完成",
  explanation: "这次请求没有正常结束，但错误信息不属于常见类别。",
  suggestion: "稍后重试；如果持续失败，展开技术详情并把内容反馈给维护者。",
};

/** Case-insensitive keyword classification; first matching rule wins. */
export function classifyChatError(raw: string): ClassifiedChatError {
  const technical = (raw ?? "").trim();
  const haystack = technical.toLowerCase();
  for (const rule of RULES) {
    if (rule.needles.some((needle) => haystack.includes(needle))) {
      return { category: rule.category, ...COPY[rule.category], technical };
    }
  }
  return { category: "unknown", ...UNKNOWN, technical };
}

/**
 * Whether a category is a system-fatal failure that deserves the retry card.
 * Tool failures stay inside the timeline and are never fatal here.
 */
export function isFatalChatErrorCategory(category: ChatErrorCategory): boolean {
  return category === "network" || category === "model" || category === "process" || category === "unknown";
}

/** Whether a classified error may render ChatErrorCard / mark terminalReason error. */
export function isFatalChatError(
  error: Pick<ClassifiedChatError, "category"> | null | undefined,
): boolean {
  return Boolean(error && isFatalChatErrorCategory(error.category));
}

/** One-line label for compact badges / advisories. */
export function chatErrorLabel(error: ClassifiedChatError): string {
  return error.title;
}
