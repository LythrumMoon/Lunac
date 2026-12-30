/**
 * 结构化「通知诊断消息」（Track 2A-5）。
 *
 * 通知卡片的「提问 AI」不再把一段随意纯文本塞进输入框：它构造一条**带稳定标记**
 * 的消息直接发给模型，模型看到的是完整的级别 / 标题 / 正文 / 建议 / 技术详情；
 * 对话流的用户气泡再把这些标记解析回一张专属诊断卡片。
 *
 * 标记格式（`v1`，改动格式必须同时改这里与 `NotificationDiagnosticCard`）：
 *
 * ```text
 * <一句人类可读的引导语>
 * [LUNAC-NOTIFICATION-DIAGNOSTIC v1]
 * { ...JSON 载荷... }
 * [/LUNAC-NOTIFICATION-DIAGNOSTIC v1]
 * ```
 *
 * 用 JSON 载荷而不是自造 `key: value` 行，是为了让多行技术详情 / 含冒号的正文
 * 也能**无损**往返；解析失败时气泡退回普通文本，绝不吞掉用户的消息。
 */

import type { AdvisoryItem, AdvisorySeverity } from "../../stores/advisoryStore";

export const NOTIFICATION_DIAGNOSTIC_OPEN = "[LUNAC-NOTIFICATION-DIAGNOSTIC v1]";
export const NOTIFICATION_DIAGNOSTIC_CLOSE = "[/LUNAC-NOTIFICATION-DIAGNOSTIC v1]";

/** 卡片上方的引导语（会话标题也取自这一行）。 */
export const NOTIFICATION_DIAGNOSTIC_INTRO =
  "请帮我诊断这条提醒：说明成因、影响范围，并给出可执行的修复步骤。";

export interface NotificationDiagnosticPayload {
  severity: AdvisorySeverity;
  title: string;
  detail?: string;
  suggestion?: string;
  technical?: string;
}

/** 归一化级别：只认三个合法值，其余一律 `info`。 */
export function normalizeDiagnosticSeverity(value: unknown): AdvisorySeverity {
  return value === "critical" || value === "warning" ? value : "info";
}

function trimmed(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

/** 把一条提醒编成结构化诊断消息（直接作为用户轮次发送）。 */
export function notificationDiagnosticMessage(
  item: Pick<AdvisoryItem, "severity" | "title" | "detail" | "suggestion" | "technicalDetails">,
): string {
  const payload: NotificationDiagnosticPayload = {
    severity: normalizeDiagnosticSeverity(item.severity),
    title: trimmed(item.title) || "AI 助手通知",
  };
  const detail = trimmed(item.detail);
  const suggestion = trimmed(item.suggestion);
  const technical = trimmed(item.technicalDetails);
  if (detail) {
    payload.detail = detail;
  }
  if (suggestion) {
    payload.suggestion = suggestion;
  }
  if (technical) {
    payload.technical = technical;
  }
  return [
    NOTIFICATION_DIAGNOSTIC_INTRO,
    NOTIFICATION_DIAGNOSTIC_OPEN,
    JSON.stringify(payload, null, 2),
    NOTIFICATION_DIAGNOSTIC_CLOSE,
  ].join("\n");
}

/** 从一段用户消息里解析结构化诊断载荷；不是这类消息时返回 `null`。 */
export function parseNotificationDiagnostic(
  text: string,
): NotificationDiagnosticPayload | null {
  if (!text) {
    return null;
  }
  const open = text.indexOf(NOTIFICATION_DIAGNOSTIC_OPEN);
  if (open < 0) {
    return null;
  }
  const bodyStart = open + NOTIFICATION_DIAGNOSTIC_OPEN.length;
  const close = text.indexOf(NOTIFICATION_DIAGNOSTIC_CLOSE, bodyStart);
  if (close < 0) {
    return null;
  }
  let raw: unknown;
  try {
    raw = JSON.parse(text.slice(bodyStart, close));
  } catch {
    return null;
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }
  const record = raw as Record<string, unknown>;
  const title = trimmed(record.title);
  if (!title) {
    return null;
  }
  const payload: NotificationDiagnosticPayload = {
    severity: normalizeDiagnosticSeverity(record.severity),
    title,
  };
  const detail = trimmed(record.detail);
  const suggestion = trimmed(record.suggestion);
  const technical = trimmed(record.technical);
  if (detail) {
    payload.detail = detail;
  }
  if (suggestion) {
    payload.suggestion = suggestion;
  }
  if (technical) {
    payload.technical = technical;
  }
  return payload;
}
