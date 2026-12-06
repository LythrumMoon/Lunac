/**
 * Maps raw core-agent stream events onto the unified advisory center.
 *
 * Only events a user should actually notice become advisories: retries,
 * failures, approvals and explicit push notifications. Ordinary deltas and
 * tool_use blocks stay in the transcript.
 */

import type { AdvisoryItem, AdvisorySeverity } from "../../stores/advisoryStore";
import { classifyChatError } from "./errorClassification";

export type AdvisoryInput = Omit<AdvisoryItem, "count" | "createdAt">;

interface AdvisoryCopy {
  categoryKey: string;
  severity: AdvisorySeverity;
  title: string;
  detail?: string;
  suggestion?: string;
  technicalDetails?: string;
}

function text(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? (value as Record<string, unknown>) : {};
}

function notice(copy: AdvisoryCopy): AdvisoryInput {
  return {
    id: copy.categoryKey,
    categoryKey: copy.categoryKey,
    severity: copy.severity,
    title: copy.title,
    detail: copy.detail,
    suggestion: copy.suggestion,
    technicalDetails: copy.technicalDetails,
  };
}

/** `null` when the event is ordinary stream traffic. */
export function advisoryFromAgentEvent(event: Record<string, unknown>): AdvisoryInput | null {
  const type = text(event.type);

  if (type === "system") {
    const subtype = text(event.subtype);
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
      return notice({
        categoryKey: `push:${category}`,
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
