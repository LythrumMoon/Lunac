import { describe, expect, it } from "vitest";

import { advisoryFromAgentEvent } from "../src/renderer/windows/chat/agentAdvisories";

describe("advisoryFromAgentEvent", () => {
  it("turns retries into one merged network advisory", () => {
    const first = advisoryFromAgentEvent({
      type: "system",
      subtype: "api_retry",
      attempt: 2,
      delay_ms: 1000,
      error_status: 503,
    });
    expect(first?.severity).toBe("warning");
    expect(first?.categoryKey).toBe("agent:api-retry");
    expect(first?.detail).toContain("第 2 次重试");
    expect(first?.detail).toContain("状态码 503");
  });

  it("surfaces approvals and tool failures with technical details", () => {
    const approval = advisoryFromAgentEvent({
      type: "control_request",
      request_id: "req-1",
      request: { subtype: "can_use_tool", tool_name: "Cmd" },
    });
    expect(approval?.categoryKey).toBe("approval:req-1");
    expect(approval?.title).toBe("等待你的审批");

    const tool = advisoryFromAgentEvent({
      type: "tool_output",
      tool_name: "Bash",
      tool_use_id: "tool-1",
      is_error: true,
      content: "permission denied (EACCES)",
    });
    expect(tool?.categoryKey).toBe("tool:tool-1");
    expect(tool?.severity).toBe("warning");
    expect(tool?.technicalDetails).toContain("EACCES");
  });

  it("reports failed results but ignores successful or paused ones", () => {
    const failed = advisoryFromAgentEvent({
      type: "result",
      subtype: "error_during_execution",
      result: "connection reset by peer",
    });
    expect(failed?.severity).toBe("critical");
    expect(failed?.title).toBe("网络/DNS 连接异常");

    expect(advisoryFromAgentEvent({ type: "result", subtype: "success" })).toBeNull();
    expect(advisoryFromAgentEvent({ type: "result", subtype: "paused" })).toBeNull();
    expect(advisoryFromAgentEvent({ type: "assistant" })).toBeNull();
  });

  it("maps explicit push notifications and network refreshes", () => {
    const push = advisoryFromAgentEvent({
      type: "system",
      subtype: "push_notification",
      notification: {
        category: "deploy",
        severity: "warning",
        title: "构建失败",
        detail: "测试环境返回 500",
      },
    });
    expect(push?.categoryKey).toBe("push:deploy");
    expect(push?.severity).toBe("warning");
    expect(push?.title).toBe("构建失败");

    const refreshed = advisoryFromAgentEvent({ type: "system", subtype: "network_refreshed" });
    expect(refreshed?.categoryKey).toBe("agent:network-refreshed");
  });
});
