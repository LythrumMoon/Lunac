// @vitest-environment jsdom
/**
 * Dogfood Task 2: the full usage breakdown must survive the agent frame →
 * turn → both surfaces path, 上下文构成 must never sit at 0 while the context
 * occupancy is non-zero, and 消息数 must count messages rather than turns.
 */
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import {
  ChatInputCard,
  turnUsageTotal,
  type UsageDetails,
} from "../src/renderer/windows/chat/ChatInputCard";
import {
  cacheHitRatioOf,
  canonicalUsageEvent,
  contextComposition,
  mergeTurnUsage,
  providerLabelFor,
  sessionTelemetry,
  turnUsageFromHistory,
  usageBreakdownFromAgentEvent,
  EMPTY_TURN_USAGE,
} from "../src/renderer/windows/chat/usageTelemetry";
import { tokenUsageFromEvent } from "../src/renderer/windows/chat/tokenUsage";
import { ContextTab } from "../src/renderer/windows/preview/ContextTab";

afterEach(() => {
  cleanup();
});

/** The `result` frame a live deepseek-v4.1-flash turn ends with. */
const RESULT_FRAME = {
  type: "result",
  subtype: "success",
  duration_ms: 8_400,
  usage: {
    input_tokens: 12_000,
    output_tokens: 900,
    reasoning_tokens: 320,
    cache_read_input_tokens: 6_000,
    cache_creation_input_tokens: 1_500,
    estimated_cost: 0.0182,
  },
};

describe("usage breakdown passthrough", () => {
  it("reads every field of the agent result frame", () => {
    const breakdown = usageBreakdownFromAgentEvent(RESULT_FRAME);
    expect(breakdown).not.toBeNull();
    expect(breakdown?.inputTokens).toBe(12_000);
    expect(breakdown?.outputTokens).toBe(900);
    expect(breakdown?.reasoningTokens).toBe(320);
    expect(breakdown?.cacheReadTokens).toBe(6_000);
    expect(breakdown?.cacheCreationTokens).toBe(1_500);
    expect(breakdown?.estimatedCost).toBeCloseTo(0.0182);
    expect(breakdown?.durationMs).toBe(8_400);
  });

  it("returns null for a frame that carries no usage at all", () => {
    expect(usageBreakdownFromAgentEvent({ type: "assistant", text: "hi" })).toBeNull();
  });

  it("reads OpenAI-style details objects and never re-adds a delta", () => {
    const breakdown = usageBreakdownFromAgentEvent({
      usage: {
        prompt_tokens: 4_000,
        completion_tokens: 500,
        prompt_tokens_details: { cached_tokens: 1_000 },
        completion_tokens_details: { reasoning_tokens: 128 },
      },
    });
    expect(breakdown?.inputTokens).toBe(4_000);
    expect(breakdown?.outputTokens).toBe(500);
    expect(breakdown?.cacheReadTokens).toBe(1_000);
    expect(breakdown?.reasoningTokens).toBe(128);
  });

  it("parses the backend usage_delta short keys into a non-zero context side", () => {
    const frame = {
      type: "usage_delta",
      usage: { create: 0, in: 1_635, out: 80, read: 52_224 },
    };
    const breakdown = usageBreakdownFromAgentEvent(frame);
    expect(breakdown).not.toBeNull();
    expect(breakdown?.inputTokens).toBe(1_635);
    expect(breakdown?.outputTokens).toBe(80);
    expect(breakdown?.cacheReadTokens).toBe(52_224);
    expect(breakdown?.cacheCreationTokens).toBe(0);
    expect(breakdown?.delta).toBe(true);

    const usage = mergeTurnUsage(undefined, breakdown);
    const contextTokens =
      usage.inputTokens + usage.cacheReadTokens + usage.cacheCreationTokens;
    expect(contextTokens).toBe(53_859);
    expect(usage.cacheHitRatio).toBeCloseTo(52_224 / 53_859);
    // 上下文占用与缓存命中率都不再是 0 / 0%。
    const telemetry = sessionTelemetry({
      turns: [{ user: "问", answer: "答", usage }],
      contextUsedTokens: contextTokens,
    });
    expect(telemetry.contextUsedTokens).toBe(53_859);
    expect(telemetry.cacheHitRatio).toBeGreaterThan(0.9);

    // The composer/context bar reads canonical long keys; expansion is what
    // turns the same frame into a non-zero occupancy there.
    const counter = tokenUsageFromEvent(canonicalUsageEvent(frame), {
      used: 0,
      limit: 200_000,
    });
    expect(counter.used).toBeGreaterThan(0);
  });

  it("accumulates output across usage_delta frames and keeps the result frame authoritative", () => {
    const first = usageBreakdownFromAgentEvent({
      type: "usage_delta",
      usage: { in: 1_000, out: 50, read: 9_000, create: 0 },
    });
    const second = usageBreakdownFromAgentEvent({
      type: "usage_delta",
      usage: { in: 1_200, out: 60, read: 9_500, create: 0 },
    });
    const merged = mergeTurnUsage(mergeTurnUsage(undefined, first), second);
    // Prompt side keeps the latest/max observation; output is per-request and adds up.
    expect(merged.inputTokens).toBe(1_200);
    expect(merged.cacheReadTokens).toBe(9_500);
    expect(merged.outputTokens).toBe(110);

    const result = usageBreakdownFromAgentEvent({
      type: "result",
      usage: {
        input_tokens: 5_000,
        output_tokens: 110,
        cache_read_input_tokens: 20_000,
      },
    });
    const final = mergeTurnUsage(merged, result);
    expect(final.inputTokens).toBe(5_000);
    expect(final.cacheReadTokens).toBe(20_000);
    expect(final.outputTokens).toBe(110);
  });

  it("merges absolute counts by maximum and sums 本轮总消耗", () => {
    const first = mergeTurnUsage(undefined, usageBreakdownFromAgentEvent(RESULT_FRAME));
    expect(first.totalTokens).toBe(12_000 + 900 + 320);
    // A later frame reporting SMALLER numbers must not shrink the turn.
    const second = mergeTurnUsage(first, { outputTokens: 400, durationMs: 9_000 });
    expect(second.outputTokens).toBe(900);
    expect(second.totalTokens).toBe(first.totalTokens);
    expect(second.durationMs).toBe(9_000);
  });

  it("defines the cache hit ratio over the whole prompt side", () => {
    expect(
      cacheHitRatioOf({ inputTokens: 2_500, cacheReadTokens: 6_000, cacheCreationTokens: 1_500 }),
    ).toBeCloseTo(0.6);
    expect(cacheHitRatioOf({ inputTokens: 0, cacheReadTokens: 0, cacheCreationTokens: 0 })).toBe(0);
  });

  it("round-trips a persisted usage blob", () => {
    const usage = mergeTurnUsage(undefined, usageBreakdownFromAgentEvent(RESULT_FRAME));
    const restored = turnUsageFromHistory(JSON.parse(JSON.stringify(usage)));
    expect(restored?.inputTokens).toBe(12_000);
    expect(restored?.cacheCreationTokens).toBe(1_500);
    expect(restored?.totalTokens).toBe(usage.totalTokens);
    expect(turnUsageFromHistory(EMPTY_TURN_USAGE)).toBeUndefined();
    expect(turnUsageFromHistory(undefined)).toBeUndefined();
  });

  it("feeds the composer popover all seven rows", () => {
    const usage = mergeTurnUsage(undefined, usageBreakdownFromAgentEvent(RESULT_FRAME));
    const details: UsageDetails = {
      inputTokens: usage.inputTokens,
      outputTokens: usage.outputTokens,
      reasoningTokens: usage.reasoningTokens,
      cacheReadTokens: usage.cacheReadTokens,
      cacheCreationTokens: usage.cacheCreationTokens,
      cacheHitRatio: usage.cacheHitRatio,
      estimatedCost: usage.estimatedCost,
      durationMs: usage.durationMs,
    };
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        tokenUsage={{ used: 12_000, limit: 200_000 }}
        usageDetails={details}
      />,
    );
    fireEvent.click(screen.getByTestId("composer-usage-capsule-left"));
    const popover = screen.getByTestId("composer-usage-popover");
    // No row may degrade to the "—" placeholder.
    for (const label of [
      "本轮总消耗",
      "输入",
      "输出",
      "推理",
      "缓存读取",
      "缓存写入",
      "缓存命中",
      "预估费用",
      "耗时",
    ]) {
      expect(popover.textContent).toContain(label);
    }
    expect(popover.textContent).toContain("13.2k");
    expect(popover.textContent).toContain("320");
    expect(popover.textContent).toContain("1.5k");
    expect(popover.textContent).toContain("$0.0182");
    expect(popover.textContent).toContain("8.4s");
  });

  it("shows 本轮总消耗 in the left slot and 上下文窗口占用 in the right one", () => {
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        tokenUsage={{ used: 60_000, limit: 200_000 }}
        contextUsage={{ used: 60_000, limit: 200_000 }}
        usageDetails={{ inputTokens: 12_000, outputTokens: 900, reasoningTokens: 320 }}
      />,
    );
    const left = screen.getByTestId("composer-usage-left");
    expect(left.getAttribute("data-mode")).toBe("turn");
    // Batch 2: the left bar is the cache-hit ratio, which is 0 without
    // `cacheHitRatio` — the turn's token total stays in the count slot.
    expect(left.getAttribute("data-percent")).toBe("0");
    expect(screen.getByTestId("composer-usage-left-count").textContent).toBe("13.2k");
    const right = screen.getByTestId("composer-usage-right");
    expect(right.getAttribute("data-percent")).toBe("30");
    // `formatTokenCount` keeps one decimal below 100k.
    expect(right.textContent).toContain("60.0k");
    expect(right.textContent).toContain("200k");
  });

  it("keeps the left slot on context occupancy while no turn has finished", () => {
    render(
      <ChatInputCard value="" onChange={() => undefined} tokenUsage={{ used: 25_000, limit: 100_000 }} />,
    );
    const left = screen.getByTestId("composer-usage-left");
    expect(left.getAttribute("data-mode")).toBe("context");
    // The left bar tracks cache hits (0 without `cacheHitRatio`); the occupancy
    // of the fallback context window lives in the count slot instead.
    expect(left.getAttribute("data-percent")).toBe("0");
    expect(screen.getByTestId("composer-usage-left-count").textContent).toBe("25.0k");
    expect(turnUsageTotal(undefined)).toBe(0);
  });
});

describe("上下文构成 composition", () => {
  it("splits the real context occupancy instead of sitting at 0", () => {
    const composition = contextComposition({
      contextTokens: 60_000,
      systemPromptChars: 8_000,
      toolSchemaChars: 4_000,
      historyChars: 40_000,
      toolOutputChars: 12_000,
    });
    expect(composition.systemPrefixTokens).toBeGreaterThan(0);
    expect(composition.toolSchemaTokens).toBeGreaterThan(0);
    expect(composition.historyTokens).toBeGreaterThan(0);
    expect(composition.toolOutputTokens).toBeGreaterThan(0);
    // The four buckets must add up to the number shown above the bar.
    expect(
      composition.systemPrefixTokens +
        composition.toolSchemaTokens +
        composition.historyTokens +
        composition.toolOutputTokens,
    ).toBe(60000);
    expect(composition.totalTokens).toBe(60_000);
  });

  it("falls back to a split of the same total when no bytes were measured", () => {
    const composition = contextComposition({ contextTokens: 60_000 });
    const sum =
      composition.systemPrefixTokens +
      composition.toolSchemaTokens +
      composition.historyTokens +
      composition.toolOutputTokens;
    expect(sum).toBe(60_000);
    expect(composition.historyTokens).toBeGreaterThan(composition.systemPrefixTokens);
  });

  it("stays all-zero when the context is genuinely empty", () => {
    const composition = contextComposition({ contextTokens: 0, historyChars: 4_000 });
    expect(composition.totalTokens).toBe(0);
    expect(composition.historyTokens).toBe(0);
  });

  it("renders a non-zero 上下文构成 in ContextTab when the host reports a total", () => {
    render(<ContextTab data={{ totalTokens: 48_000, contextLimit: 200_000 }} />);
    const composition = screen.getByTestId("context-composition");
    const segments = composition.querySelectorAll(".lunac-context-tab__stack-seg");
    expect(segments).toHaveLength(4);
    // Every legend value is a real number, none of them `0`.
    for (const value of composition.querySelectorAll(".lunac-context-tab__legend-value")) {
      expect(value.textContent).not.toBe("0");
    }
    expect(composition.textContent).toContain("48,000 词元");
  });
});

describe("提供商 provider label", () => {
  it("prefers the profile's provider name", () => {
    expect(providerLabelFor({ provider: "DeepSeek", url: "https://opencode.ai/v1" })).toBe(
      "DeepSeek",
    );
  });

  it("falls back to the endpoint host, which is what a custom profile has", () => {
    expect(providerLabelFor({ provider: "", url: "https://opencode.ai/v1/chat" })).toBe(
      "opencode.ai",
    );
    expect(providerLabelFor({ url: "https://api.deepseek.com" })).toBe("api.deepseek.com");
  });

  it("falls back to the profile name, then to undefined (rendered as —)", () => {
    expect(providerLabelFor({ name: "本地模型" })).toBe("本地模型");
    expect(providerLabelFor({})).toBeUndefined();
    expect(providerLabelFor(undefined)).toBeUndefined();
  });

  it("shows the endpoint host in ContextTab", () => {
    render(<ContextTab data={{ provider: providerLabelFor({ url: "https://opencode.ai/v1" }) }} />);
    const grid = screen.getByTestId("context-metric-grid");
    expect(within(grid).getByText("opencode.ai")).toBeTruthy();
  });
});

describe("消息数 counts messages, not turns", () => {
  const turns = [
    { user: "第一问", answer: "第一答" },
    { user: "第二问", answer: "第二答" },
    // A third turn whose answer never arrived: 1 user message, 0 assistant ones.
    { user: "第三问", answer: "   " },
  ];

  it("sums user + assistant messages on the session aggregate", () => {
    const telemetry = sessionTelemetry({ turns, contextUsedTokens: 30_000 });
    expect(telemetry.userMessages).toBe(3);
    expect(telemetry.assistantMessages).toBe(2);
    expect(telemetry.messageCount).toBe(5);
    // The structured turn count stays separate and is NOT the message count.
    expect(telemetry.messageCount).not.toBe(turns.length);
  });

  it("shows 消息数 = user + assistant and 结构化轮次 = turns in ContextTab", () => {
    const telemetry = sessionTelemetry({ turns, contextUsedTokens: 30_000 });
    render(
      <ContextTab
        data={{
          messageCount: telemetry.messageCount,
          userMessages: telemetry.userMessages,
          assistantMessages: telemetry.assistantMessages,
          turns: turns.map((turn, index) => ({ id: `t${index}`, summary: turn.user })),
        }}
      />,
    );
    const grid = screen.getByTestId("context-metric-grid");
    const messageValue = within(grid)
      .getByText("消息数")
      .parentElement?.querySelector(".lunac-context-tab__metric-value");
    expect(messageValue?.textContent).toBe("5");
    const turnsSection = screen.getByTestId("context-turns");
    expect(turnsSection.textContent).toContain("3 轮");
    expect(turnsSection.textContent).not.toContain("5 轮");
  });

  it("derives the message count from the two halves when the host omits it", () => {
    render(<ContextTab data={{ userMessages: 4, assistantMessages: 3 }} />);
    const grid = screen.getByTestId("context-metric-grid");
    const messageValue = within(grid)
      .getByText("消息数")
      .parentElement?.querySelector(".lunac-context-tab__metric-value");
    expect(messageValue?.textContent).toBe("7");
  });
});

describe("token semantics alignment", () => {
  it("keeps 本轮总消耗 and 上下文窗口占用 as two different numbers", () => {
    const usage = mergeTurnUsage(undefined, usageBreakdownFromAgentEvent(RESULT_FRAME));
    const telemetry = sessionTelemetry({
      turns: [{ user: "问", answer: "答", usage }],
      contextUsedTokens: 60_000,
    });
    // 本轮: input + output + reasoning = 13,220.
    expect(telemetry.turnTotalTokens).toBe(13_220);
    // 上下文: the largest observed prompt, untouched by the turn's own sum.
    expect(telemetry.contextUsedTokens).toBe(60_000);
    expect(telemetry.turnTotalTokens).not.toBe(telemetry.contextUsedTokens);
  });

  it("sums the turn's own consumption across a session without touching occupancy", () => {
    const usage = mergeTurnUsage(undefined, usageBreakdownFromAgentEvent(RESULT_FRAME));
    const telemetry = sessionTelemetry({
      turns: [
        { user: "a", answer: "b", usage },
        { user: "c", answer: "d", usage },
      ],
      contextUsedTokens: 90_000,
    });
    expect(telemetry.inputTokens).toBe(24_000);
    expect(telemetry.outputTokens).toBe(1_800);
    expect(telemetry.reasoningTokens).toBe(640);
    expect(telemetry.contextUsedTokens).toBe(90_000);
  });

  it("renders 词元总数 = context occupancy and 本轮总消耗 separately in ContextTab", () => {
    const usage = mergeTurnUsage(undefined, usageBreakdownFromAgentEvent(RESULT_FRAME));
    const telemetry = sessionTelemetry({
      turns: [{ user: "问", answer: "答", usage }],
      contextUsedTokens: 60_000,
    });
    render(
      <ContextTab
        data={{
          totalTokens: telemetry.contextUsedTokens,
          contextLimit: 200_000,
          usagePercent: 30,
          turnTotalTokens: telemetry.turnTotalTokens,
          inputTokens: telemetry.inputTokens,
          outputTokens: telemetry.outputTokens,
          reasoningTokens: telemetry.reasoningTokens,
          cacheReadTokens: telemetry.cacheReadTokens,
          cacheCreationTokens: telemetry.cacheCreationTokens,
          cacheHitRatio: telemetry.cacheHitRatio,
          estimatedCost: telemetry.estimatedCost,
        }}
      />,
    );
    const grid = screen.getByTestId("context-metric-grid");
    const valueOf = (label: string) =>
      within(grid).getByText(label).parentElement?.querySelector(
        ".lunac-context-tab__metric-value",
      )?.textContent;
    expect(valueOf("词元总数")).toBe("60,000");
    expect(valueOf("本轮总消耗")).toBe("13,220");
    expect(valueOf("使用率")).toBe("30%");
    expect(valueOf("缓存写入")).toBe("1,500");
    expect(valueOf("预估费用")).toBe("$0.0182");
  });
});

describe("路由档位 tool profile", () => {
  const valueOf = (label: string) => {
    const grid = screen.getByTestId("context-metric-grid");
    return within(grid)
      .getByText(label)
      .parentElement?.querySelector(".lunac-context-tab__metric-value")?.textContent;
  };

  it("renders CleanCore with the top-level tool count", () => {
    render(<ContextTab data={{ toolProfile: "clean_core", toolCount: 8 }} />);
    expect(valueOf("路由档位")).toBe("CleanCore · 8 工具");
  });

  it("renders GuidedCore and DesktopFull without inventing a count", () => {
    const { unmount } = render(<ContextTab data={{ toolProfile: "guided_core" }} />);
    expect(valueOf("路由档位")).toBe("GuidedCore");
    unmount();
    render(<ContextTab data={{ toolProfile: "desktop_full" }} />);
    expect(valueOf("路由档位")).toBe("DesktopFull");
  });

  it("shows — when the agent never reported a profile", () => {
    render(<ContextTab data={{}} />);
    expect(valueOf("路由档位")).toBe("—");
  });
});
