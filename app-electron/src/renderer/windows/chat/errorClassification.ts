/**
 * Turns raw agent / transport failures into short, user-facing cards.
 *
 * The raw text (stderr, HTTP bodies, command lines) is never thrown away: it is
 * kept in `technical` and only shown inside the expandable "技术详情" fold.
 */

export type ChatErrorCategory = "network" | "model" | "tool" | "unknown";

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
    category: "tool",
    needles: [
      "tool",
      "工具",
      "permission denied",
      "eacces",
      "access denied",
      "权限",
      "enoent",
      "no such file",
      "not found",
      "路径",
      "文件不存在",
      "command failed",
      "exit code",
      "stderr",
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
  tool: {
    title: "工具执行/权限/路径异常",
    explanation: "某个工具没能完成，可能是权限不足、路径不存在或命令本身失败。",
    suggestion: "展开技术详情查看具体命令与输出，确认路径和权限后重试。",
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

/** One-line label for compact badges / advisories. */
export function chatErrorLabel(error: ClassifiedChatError): string {
  return error.title;
}
