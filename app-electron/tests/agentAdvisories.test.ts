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

  it("announces model failover with the served model and the trigger", () => {
    const topLevel = advisoryFromAgentEvent({
      type: "model_failover",
      fromModel: "Lunac Pro",
      toModel: "DeepSeek Chat",
      reason: "429",
    });
    expect(topLevel?.severity).toBe("warning");
    expect(topLevel?.categoryKey).toBe("agent:model-failover");
    expect(topLevel?.title).toContain("DeepSeek Chat");
    expect(topLevel?.detail).toContain("已切换至 DeepSeek Chat");
    expect(topLevel?.detail).toContain("原 Lunac Pro");
    expect(topLevel?.detail).toContain("请求受限（429）");
    expect(topLevel?.detail).toContain("不是静默切换");
    expect(topLevel?.technicalDetails).toContain("from=Lunac Pro");
    expect(topLevel?.technicalDetails).toContain("reason=429");

    const nested = advisoryFromAgentEvent({
      type: "system",
      subtype: "provider_failover",
      failover: { from_model: "A", to_model: "B", reason: "timeout" },
    });
    expect(nested?.detail).toContain("已切换至 B（原 A 触发 请求超时）");
    expect(nested?.severity).toBe("warning");

    const server = advisoryFromAgentEvent({
      type: "model_failover",
      fromModel: "A",
      toModel: "B",
      reason: "5xx",
    });
    expect(server?.detail).toContain("服务端错误（5xx）");

    const numeric = advisoryFromAgentEvent({
      type: "model_failover",
      fromModel: "A",
      toModel: "B",
      status: 503,
    });
    expect(numeric?.detail).toContain("服务端错误（503）");

    // No target model means no switch: never invent one.
    expect(advisoryFromAgentEvent({ type: "model_failover", reason: "429" })).toBeNull();
  });

  it("warns at 80% budget and reports the 100% pause without silence", () => {
    const warning = advisoryFromAgentEvent({
      type: "budget_warning",
      ratio: 0.84,
      spentCny: 4.2,
      maxCostCny: 5,
    });
    expect(warning?.severity).toBe("warning");
    expect(warning?.categoryKey).toBe("agent:budget-warning");
    expect(warning?.title).toBe("会话预算已用 84%");
    expect(warning?.detail).toContain("84%");
    expect(warning?.suggestion).toContain("调高");

    const paused = advisoryFromAgentEvent({
      type: "system",
      subtype: "budget_paused",
      ratio: 1,
      usedTokens: 120000,
      maxTokens: 120000,
    });
    expect(paused?.severity).toBe("critical");
    expect(paused?.categoryKey).toBe("agent:budget-paused");
    expect(paused?.title).toBe("会话预算已暂停");
    expect(paused?.detail).toContain("100%");
    expect(paused?.detail).toContain("没有发送给模型");
    expect(paused?.technicalDetails).toContain("maxTokens=120000");
  });
});
