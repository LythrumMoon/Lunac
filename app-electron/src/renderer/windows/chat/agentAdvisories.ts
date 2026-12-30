/**
 * Maps raw core-agent stream events onto the unified advisory center.
 *
 * Only events a user should actually notice become advisories: retries,
 * failures, approvals and explicit push notifications. Ordinary deltas and
 * tool_use blocks stay in the transcript.
 */

import type { AdvisoryItem, AdvisorySeverity } from "../../stores/advisoryStore";
import { classifyChatError, isFatalChatError } from "./errorClassification";

export type AdvisoryInput = Omit<AdvisoryItem, "count" | "createdAt">;

interface AdvisoryCopy {
  categoryKey: string;
  severity: AdvisorySeverity;
  title: string;
  detail?: string;
  suggestion?: string;
  technicalDetails?: string;
  /** 逐条唯一的事件 id（缺省时回落到 `categoryKey`，即同类的历史「合并」行为）。 */
  eventId?: string;
  /** 独立去重键：决定「已读 / 不再提醒」只闭嘴这一条，而不是整个类别。 */
  dedupKey?: string;
}

function text(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? (value as Record<string, unknown>) : {};
}

function notice(copy: AdvisoryCopy): AdvisoryInput {
  return {
    id: copy.eventId ?? copy.categoryKey,
    categoryKey: copy.categoryKey,
    dedupKey: copy.dedupKey,
    severity: copy.severity,
    title: copy.title,
    detail: copy.detail,
    suggestion: copy.suggestion,
    technicalDetails: copy.technicalDetails,
  };
}

/**
 * 模型侧通知在**没有事件 id**（老后端 / 历史事件）时的兜底序号：
 * 保证连续两条通知也拿到不同的键，而不是撞到同一个固定键上。
 */
let pushNotificationFallbackSeq = 0;

function firstText(...values: unknown[]): string {
  for (const value of values) {
    const textValue = text(value);
    if (textValue) {
      return textValue;
    }
  }
  return "";
}

function firstNumber(...values: unknown[]): number | undefined {
  for (const value of values) {
    if (typeof value === "number" && Number.isFinite(value)) {
      return value;
    }
  }
  return undefined;
}

/** Human wording for a failover trigger; the raw code is kept in 技术详情. */
function failoverReasonLabel(raw: string): string {
  const reason = raw.trim();
  const lower = reason.toLowerCase();
  if (!reason) {
    return "服务异常";
  }
  if (lower === "timeout" || lower.includes("timed out") || lower.includes("timeout")) {
    return "请求超时";
  }
  if (lower === "network" || lower.includes("reset") || lower.includes("network")) {
    return "网络中断";
  }
  if (lower.includes("circuit")) {
    return "连续失败熔断";
  }
  if (reason === "429" || lower.includes("rate limit")) {
    return "请求受限（429）";
  }
  if (/^5\d{2}$/.test(reason)) {
    return `服务端错误（${reason}）`;
  }
  if (/^5xx$/i.test(reason)) {
    return "服务端错误（5xx）";
  }
  if (reason === "401" || reason === "403") {
    return `鉴权或权限失败（${reason}）`;
  }
  return `服务异常（${reason}）`;
}

/**
 * 故障切换必须如实交代：从哪个模型换到哪个模型、因为什么触发。
 * 缺 `toModel` 时返回 `null`——宁可不提示，也不编造一次并未发生的切换。
 */
function failoverNotice(event: Record<string, unknown>): AdvisoryInput | null {
  const nested = record(event.failover);
  const fromModel = firstText(
    nested.fromModel,
    nested.from_model,
    event.fromModel,
    event.from_model,
    event.from,
  );
  const toModel = firstText(
    nested.toModel,
    nested.to_model,
    event.toModel,
    event.to_model,
    event.to,
    event.model,
  );
  if (!toModel) {
    return null;
  }
  const status = firstNumber(nested.status, event.status, event.error_status);
  const reason =
    firstText(nested.reason, event.reason, event.error_status, event.status) ||
    (status === undefined ? "" : String(status));
  const reasonLabel = failoverReasonLabel(reason);
  const origin = fromModel || "当前模型";
  return notice({
    categoryKey: "agent:model-failover",
    severity: "warning",
    title: `已切换模型：${toModel}`,
    detail: `已切换至 ${toModel}（原 ${origin} 触发 ${reasonLabel}）。本次回复由 ${toModel} 生成，不是静默切换。`,
    suggestion: `若想继续使用原模型，请在「AI 设置 → 分级路由与容灾」检查它的额度、地址或稍后重试。`,
    technicalDetails: [
      fromModel ? `from=${fromModel}` : "",
      `to=${toModel}`,
      reason ? `reason=${reason}` : "",
    ]
      .filter(Boolean)
      .join(" · "),
  });
}

/** Budget advisory: 80% warning and 100% graceful pause share one shape. */
function budgetNotice(event: Record<string, unknown>, paused: boolean): AdvisoryInput {
  const ratio = firstNumber(
    event.ratio,
    event.projectedRatio,
    event.projected_ratio,
    event.usedRatio,
    event.used_ratio,
  );
  const percent = ratio === undefined ? null : Math.round(ratio <= 1 ? ratio * 100 : ratio);
  const spent = firstNumber(event.spentCny, event.spent_cny, event.spent);
  const maxCost = firstNumber(event.maxCostCny, event.max_cost_cny, event.maxCost);
  const usedTokens = firstNumber(event.usedTokens, event.used_tokens);
  const maxTokens = firstNumber(event.maxTokens, event.max_tokens);
  const technical = [
    percent !== null ? `ratio=${percent}%` : "",
    spent !== undefined ? `spentCny=${spent}` : "",
    maxCost !== undefined ? `maxCostCny=${maxCost}` : "",
    usedTokens !== undefined ? `usedTokens=${usedTokens}` : "",
    maxTokens !== undefined ? `maxTokens=${maxTokens}` : "",
  ]
    .filter(Boolean)
    .join(" · ");

  if (paused) {
    return notice({
      categoryKey: "agent:budget-paused",
      severity: "critical",
      title: "会话预算已暂停",
      detail: "本会话已达到 100% 预算上限，本次请求没有发送给模型，也不会静默超支。",
      suggestion: "在「AI 设置 → 分级路由与容灾」调高金额或词元上限，或新建一个会话后继续。",
      technicalDetails: technical || undefined,
    });
  }
  return notice({
    categoryKey: "agent:budget-warning",
    severity: "warning",
    title: percent !== null ? `会话预算已用 ${percent}%` : "会话预算即将用完",
    detail:
      percent !== null
        ? `本会话已达到预算的 ${percent}%，再消耗到 100% 会自动暂停本轮请求。`
        : "本会话已接近预算上限，达到 100% 会自动暂停本轮请求。",
    suggestion: "可在「AI 设置 → 分级路由与容灾」调高单会话金额或词元上限。",
    technicalDetails: technical || undefined,
  });
}

/** `null` when the event is ordinary stream traffic. */
export function advisoryFromAgentEvent(event: Record<string, unknown>): AdvisoryInput | null {
  const type = text(event.type);

  // M10：故障切换 / 预算预警既可能是顶层事件，也可能包在 `system` 里。
  if (type === "provider_failover" || type === "model_failover") {
    return failoverNotice(event);
  }
  if (type === "budget_warning") {
    return budgetNotice(event, false);
  }
  if (type === "budget_paused" || type === "budget_pause") {
    return budgetNotice(event, true);
  }

  if (type === "system") {
    const subtype = text(event.subtype);
    if (subtype === "provider_failover" || subtype === "model_failover") {
      return failoverNotice(event);
    }
    if (subtype === "budget_warning") {
      return budgetNotice(event, false);
    }
    if (subtype === "budget_paused" || subtype === "budget_pause") {
      return budgetNotice(event, true);
    }
    if (subtype === "api_retry") {
      const attempt = typeof event.attempt === "number" ? event.attempt : undefined;
      const delay = typeof event.delay_ms === "number" ? event.delay_ms : undefined;
      return notice({
        categoryKey: "agent:api-retry",
        severity: "warning",
        title: "网络波动，正在重试",
        detail: [
          attempt !== undefined ? `第 ${attempt} 次重试` : "正在重试",
          delay !== undefined ? `约 ${Math.round(delay / 100) / 10}s 后继续` : "",
          typeof event.error_status === "number" ? `状态码 ${event.error_status}` : "",
        ]
          .filter(Boolean)
          .join("，"),
        suggestion: "保持网络与代理可用；连续失败时检查代理或稍后再试。",
      });
    }
    if (subtype === "mcp_config_changed") {
      return notice({
        categoryKey: "agent:mcp-config",
        severity: "info",
        title: "MCP 配置已更新",
        detail: "新的服务器配置会在下一次对话重启后生效。",
      });
    }
    if (subtype === "hook_note") {
      const note = text(event.note) || text(event.message);
      return notice({
        categoryKey: "agent:hook-note",
        severity: "info",
        title: "钩子提示",
        detail: note || "一个钩子给出了提示。",
        technicalDetails: note || undefined,
      });
    }
    if (subtype === "push_notification") {
      const payload = record(event.notification);
      const category = text(payload.category) || "agent:push";
      /**
       * 事件自带的唯一 id（后端 `push-<ms>-<seq>`）是**首选**去重键：模型每调用
       * 一次 `PushNotification`，前端就必须真的弹一次。固定的 `push:agent:push`
       * 会把连续触发的新通知静默吞掉（同一个键一旦被「已读 / 不再提醒」记住，
       * 后面所有通知都会消失）—— 因此这里逐条唯一，并且把 `dedupKey` 也设成
       * 同一个唯一键，让「已读」只闭嘴这一条。历史事件没有 `id` 时退回
       * `Date.now()` + 进程内自增序号，仍然保证逐条唯一。
       */
      const eventId =
        text(payload.id) || `${Date.now()}-${++pushNotificationFallbackSeq}`;
      const uniqueKey = `push:${eventId}`;
      return notice({
        categoryKey: `push:${category}`,
        eventId: uniqueKey,
        dedupKey: uniqueKey,
        severity:
          payload.severity === "critical" || payload.severity === "warning"
            ? payload.severity
            : "info",
        title: text(payload.title) || "AI 助手通知",
        detail: text(payload.detail) || text(payload.body) || undefined,
        technicalDetails: text(payload.technical) || undefined,
      });
    }
    if (subtype === "network_refreshed") {
      return notice({
        categoryKey: "agent:network-refreshed",
        severity: "info",
        title: "网络连接已刷新",
        detail: "HTTP 客户端与 DNS 缓存已重建，可以继续对话。",
      });
    }
    return null;
  }

  if (type === "control_request") {
    const request = record(event.request);
    const tool = text(request.tool_name) || text(request.subtype) || "工具";
    const id = text(event.request_id) || tool;
    return notice({
      categoryKey: `approval:${id}`,
      severity: "warning",
      title: "等待你的审批",
      detail: `${tool} 需要确认后才能继续。`,
      suggestion: "在对话底部选择允许或拒绝。",
    });
  }

  if (type === "tool_output") {
    const isError =
      event.is_error === true || text(event.status).toLowerCase() === "error";
    if (!isError) {
      return null;
    }
    const tool = text(event.tool_name) || text(event.name) || "工具";
    const raw = text(event.content) || text(event.output) || text(event.result);
    const classified = classifyChatError(`${tool} ${raw}`);
    return notice({
      categoryKey: `tool:${text(event.tool_use_id) || tool}`,
      severity: "warning",
      title: classified.title,
      detail: classified.explanation,
      suggestion: classified.suggestion,
      technicalDetails: classified.technical,
    });
  }

  if (type === "result") {
    const subtype = text(event.subtype);
    if (subtype === "success" || subtype === "paused") {
      return null;
    }
    const raw = text(event.result) || text(event.error) || `结果类型 ${subtype || "未知"}`;
    const classified = classifyChatError(raw);
    if (!isFatalChatError(classified)) {
      return null;
    }
    return notice({
      categoryKey: "agent:turn-error",
      severity: "critical",
      title: classified.title,
      detail: classified.explanation,
      suggestion: classified.suggestion,
      technicalDetails: classified.technical,
    });
  }

  if (type === "error") {
    const raw = text(event.message) || text(event.error) || "未知错误";
    const classified = classifyChatError(raw);
    if (!isFatalChatError(classified)) {
      return null;
    }
    return notice({
      categoryKey: "agent:error",
      severity: "critical",
      title: classified.title,
      detail: classified.explanation,
      suggestion: classified.suggestion,
      technicalDetails: classified.technical,
    });
  }

  return null;
}
