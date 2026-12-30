/**
 * 「提问 AI」自动发出的结构化通知诊断消息，在用户气泡里的**专属卡片**
 * （Track 2A-5）。
 *
 * 只负责呈现：解析由 `parseNotificationDiagnostic` 完成，样式全部走 tokens.css
 * 的 CSS 变量（0 硬编码 hex、0 Emoji）。
 */

import { advisoryColorToken, type AdvisorySeverity } from "../../../stores/advisoryStore";
import type { NotificationDiagnosticPayload } from "../notificationDiagnostic";

/** 卡片徽章文案：与提醒中心的级别一一对应，用词按产品规格固定。 */
const SEVERITY_BADGE_LABEL: Record<AdvisorySeverity, string> = {
  critical: "严重",
  warning: "警告",
  info: "建议提示",
};

function DiagnosticGlyph({ severity }: { severity: AdvisorySeverity }) {
  return (
    <svg
      width="12"
      height="12"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <circle cx="12" cy="12" r="9" />
      {severity === "info" ? (
        <>
          <path d="M12 10v6" />
          <path d="M12 7h.01" />
        </>
      ) : (
        <>
          <path d="M12 7v6" />
          <path d="M12 17h.01" />
        </>
      )}
    </svg>
  );
}

export interface NotificationDiagnosticCardProps {
  payload: NotificationDiagnosticPayload;
}

export function NotificationDiagnosticCard({ payload }: NotificationDiagnosticCardProps) {
  const color = advisoryColorToken(payload.severity);
  return (
    <div
      className="lunac-notification-diagnostic"
      data-testid="notification-diagnostic-card"
      data-severity={payload.severity}
      style={{ borderLeftColor: color }}
    >
      <div className="lunac-notification-diagnostic__head">
        <span
          className="lunac-notification-diagnostic__badge"
          data-testid="notification-diagnostic-badge"
          style={{ color, borderColor: color }}
        >
          <DiagnosticGlyph severity={payload.severity} />
          <span>{SEVERITY_BADGE_LABEL[payload.severity]}</span>
        </span>
        <span className="lunac-notification-diagnostic__kicker">通知诊断</span>
      </div>
      <div className="lunac-notification-diagnostic__title">{payload.title}</div>
      {payload.detail ? (
        <div className="lunac-notification-diagnostic__detail">{payload.detail}</div>
      ) : null}
      {payload.suggestion ? (
        <div className="lunac-notification-diagnostic__suggestion">{payload.suggestion}</div>
      ) : null}
      {payload.technical ? (
        <details className="lunac-notification-diagnostic__technical">
          <summary>技术详情</summary>
          <pre>{payload.technical}</pre>
        </details>
      ) : null}
    </div>
  );
}
