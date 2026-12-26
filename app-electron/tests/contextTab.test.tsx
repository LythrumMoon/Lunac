// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ContextTab, type ContextTabData } from "../src/renderer/windows/preview/ContextTab";

afterEach(() => {
  cleanup();
});

const baseData: ContextTabData = {
  sessionId: "sess-1",
  contextLimit: 200000,
  totalTokens: 12000,
  turns: [
    {
      id: "turn-1",
      role: "user",
      summary: "把音频配置保留下来",
      userText: "把音频配置保留下来，别动 sampleRate 和 bitrate 这两项。",
      assistantText: "已保留音频配置，未修改 sampleRate 与 bitrate。",
      tokens: 1200,
      durationMs: 3400,
    },
  ],
};

/** 五大类都非零 + 三视角都有数据的完整样例（Batch 7）。 */
const richData: ContextTabData = {
  sessionId: "sess-rich",
  contextLimit: 1_000_000,
  totalTokens: 767_000,
  usagePercent: 76.7,
  cacheHitRatio: 0.6123,
  systemPrefixTokens: 100_000,
  toolSchemaTokens: 50_000,
  historyTokens: 200_000,
  toolOutputTokens: 300_000,
  reasoningTokens: 60_000,
  turns: [
    { id: "t1", role: "tool", summary: "npm test", tokens: 5000, userText: "npm test 的完整输出" },
    { id: "t2", role: "user", summary: "src/app.tsx", tokens: 3000, userText: "请看 src/app.tsx" },
    { id: "t3", role: "assistant", summary: "整理配置差异", tokens: 2000 },
    { id: "t4", role: "user", summary: "帮我看下这段", tokens: 1000 },
  ],
};

describe("ContextTab", () => {
  it("expands the full turn text on demand and copies it", () => {
    render(<ContextTab data={baseData} />);

    // 摘要一行始终在。
    expect(screen.getByText("把音频配置保留下来")).toBeTruthy();
    // 折叠态不展示完整原文。
    expect(screen.queryByText(baseData.turns![0].userText!)).toBeNull();

    fireEvent.click(screen.getByTestId("context-turn-toggle-raw"));

    // 展开后完整用户输入 + 助手回复都在（不截断）。
    expect(screen.getByText(baseData.turns![0].userText!)).toBeTruthy();
    expect(screen.getByText(baseData.turns![0].assistantText!)).toBeTruthy();
    expect(screen.getByText("收起原文")).toBeTruthy();

    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    fireEvent.click(screen.getByTestId("context-turn-copy-raw"));
    expect(writeText).toHaveBeenCalledWith(
      `${baseData.turns![0].userText}\n\n${baseData.turns![0].assistantText}`,
    );

    fireEvent.click(screen.getByTestId("context-turn-toggle-raw"));
    expect(screen.queryByText(baseData.turns![0].userText!)).toBeNull();
  });

  it("calls onCompact, disables the button while pending, then reports success", async () => {
    let resolveCompact: () => void = () => undefined;
    const onCompact = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          resolveCompact = resolve;
        }),
    );
    render(<ContextTab data={baseData} onCompact={onCompact} />);

    const button = screen.getByTestId("context-compact-button") as HTMLButtonElement;
    fireEvent.click(button);
    expect(onCompact).toHaveBeenCalledTimes(1);
    // 局部禁用态：pending 期间不可再点。
    expect(button.disabled).toBe(true);

    // 连点不会重复触发。
    fireEvent.click(button);
    expect(onCompact).toHaveBeenCalledTimes(1);

    resolveCompact();
    await vi.waitFor(() => {
      expect(screen.getByText("已发送上下文压缩请求")).toBeTruthy();
    });
    expect(button.disabled).toBe(false);
  });

  it("reports a failed compaction instead of swallowing it", async () => {
    const onCompact = vi.fn(() => Promise.reject(new Error("daemon offline")));
    render(<ContextTab data={baseData} onCompact={onCompact} />);

    fireEvent.click(screen.getByTestId("context-compact-button"));
    await vi.waitFor(() => {
      expect(screen.getByText("压缩请求失败：daemon offline")).toBeTruthy();
    });
  });

  /**
   * F3：会话空闲 / agent 未启动时后端回结构化 `idle`，面板就地显示这条状态，
   * 不抛错（也就不会让宿主往对话流里插一条「上下文压缩失败」的假助手气泡）。
   */
  it("shows the idle compaction status inline instead of throwing", async () => {
    const onCompact = vi.fn(async () => ({
      status: "idle" as const,
      message: "当前会话没有运行中的 agent，发送一条消息后可压缩上下文。",
    }));
    render(<ContextTab data={baseData} onCompact={onCompact} />);

    fireEvent.click(screen.getByTestId("context-compact-button"));
    await vi.waitFor(() => {
      expect(
        screen.getByText("当前会话没有运行中的 agent，发送一条消息后可压缩上下文。"),
      ).toBeTruthy();
    });
    // 状态留在面板里（role=status 的就地提示），没有 error 抛出。
    expect(screen.queryByText(/压缩请求失败/)).toBeNull();
    expect(screen.getByTestId("context-compact-button").hasAttribute("disabled")).toBe(false);
  });

  it("switches to the raw JSON view and back without losing the structured view", () => {
    render(
      <ContextTab
        data={{ ...baseData, messages: [{ role: "user", content: "完整消息内容" }] }}
      />,
    );

    // 默认是结构化视图：原文 JSON 块不存在。
    expect(screen.queryByTestId("context-raw-json")).toBeNull();

    fireEvent.click(screen.getByText("原始"));
    expect(screen.getByTestId("context-raw-json").textContent).toContain("完整消息内容");

    fireEvent.click(screen.getByText("原始"));
    expect(screen.queryByTestId("context-raw-json")).toBeNull();
    expect(screen.getByTestId("context-turns")).toBeTruthy();
  });
});

describe("ContextTab 顶部总览栏", () => {
  it("shows occupancy percent, used/limit and the cache hit rate", () => {
    render(<ContextTab data={richData} />);

    expect(screen.getByTestId("context-occupancy-percent").textContent).toBe("77%");
    const usage = screen.getByTestId("context-occupancy-usage").textContent ?? "";
    expect(usage).toContain("767k");
    expect(usage).toContain("1M");
    expect(screen.getByTestId("context-cache-hit").textContent).toBe("缓存命中 61.23%");
    // 占用率超过 75% 时环形图进入告警档。
    expect(screen.getByTestId("context-occupancy-ring").getAttribute("data-level")).toBe("warn");
  });

  it("hides the cache hit chip when the host has no ratio", () => {
    render(<ContextTab data={{ ...baseData }} />);
    expect(screen.queryByTestId("context-cache-hit")).toBeNull();
  });

  it("derives the occupancy from totalTokens / contextLimit when usagePercent is absent", () => {
    render(<ContextTab data={{ totalTokens: 48_000, contextLimit: 200_000 }} />);
    expect(screen.getByTestId("context-occupancy-percent").textContent).toBe("24%");
  });

  it("fires the export callback from the overview action bar", () => {
    const onExport = vi.fn();
    render(<ContextTab data={richData} onExport={onExport} />);

    fireEvent.click(screen.getByTestId("context-export-button"));
    expect(onExport).toHaveBeenCalledTimes(1);
  });

  it("keeps the ratio bar segments in sync with the category split", () => {
    render(<ContextTab data={richData} />);
    const overview = screen.getByTestId("context-overview");
    const segments = overview.querySelectorAll(".lunac-context-tab__ratio-seg");
    // 五大类都非零 -> 五段。
    expect(segments).toHaveLength(5);
  });
});

describe("ContextTab 比例色块卡片", () => {
  it("renders one card per non-zero category with its share", () => {
    render(<ContextTab data={richData} />);

    // system = 150k / 650k, history 200k (thinking 60k + messages 140k), outputs 300k
    expect(screen.getByTestId("context-category-terminal")).toBeTruthy();
    expect(screen.getByTestId("context-category-files")).toBeTruthy();
    expect(screen.getByTestId("context-category-thinking")).toBeTruthy();
    expect(screen.getByTestId("context-category-messages")).toBeTruthy();
    expect(screen.getByTestId("context-category-system")).toBeTruthy();

    const cards = screen.getByTestId("context-category-cards");
    expect(cards.children).toHaveLength(5);
    expect(screen.getByTestId("context-category-terminal").textContent).toContain("终端");
    expect(screen.getByTestId("context-category-system").textContent).toContain("系统与工具");
    // 色块按占比伸缩：占比大的卡片 flex-grow 更大。
    const terminalGrow = Number(
      (screen.getByTestId("context-category-terminal") as HTMLElement).style.flexGrow,
    );
    const systemGrow = Number(
      (screen.getByTestId("context-category-system") as HTMLElement).style.flexGrow,
    );
    expect(terminalGrow).toBeGreaterThan(systemGrow);
  });

  it("collapses the categories whose share is zero", () => {
    render(
      <ContextTab
        data={{ systemPrefixTokens: 40_000, toolSchemaTokens: 10_000 }}
      />,
    );

    // 没有任何历史 / 工具输出 -> 只有「系统与工具」这一张卡片。
    expect(screen.queryByTestId("context-category-terminal")).toBeNull();
    expect(screen.queryByTestId("context-category-messages")).toBeNull();
    expect(screen.getByTestId("context-category-system")).toBeTruthy();
    expect(screen.getByTestId("context-category-cards").children).toHaveLength(1);
  });
});

describe("ContextTab 随时间新增柱状图", () => {
  it("draws one bar per turn and switches between 新增 / 总计 / 缓存", () => {
    render(<ContextTab data={richData} />);

    const bars = screen.getAllByTestId("context-chart-bar");
    expect(bars).toHaveLength(4);
    expect(screen.getByTestId("context-chart-peak").textContent).toContain("峰值 +5k");
    expect(screen.getByTestId("context-chart-total").textContent).toBe("#4 · 累计 11k");

    const firstBarHeight = () => {
      const fill = screen
        .getAllByTestId("context-chart-bar")[0]
        .querySelector(".lunac-context-tab__bar-fill") as HTMLElement;
      return { height: fill.style.height, kind: fill.getAttribute("data-kind") };
    };

    // 默认「新增」视角：首轮 5000 / 峰值 5000 -> 满格。
    expect(screen.getByTestId("context-chart-view-new").getAttribute("data-active")).toBe("true");
    const newView = firstBarHeight();
    expect(newView.kind).toBe("new");

    // 「总计」视角：累计 11k 为峰值，首轮被压到约 45%。
    fireEvent.click(screen.getByTestId("context-chart-view-total"));
    const totalView = firstBarHeight();
    expect(totalView.kind).toBe("total");
    expect(Number.parseFloat(totalView.height)).toBeLessThan(Number.parseFloat(newView.height));

    // 「缓存」视角：按缓存命中比折算（5000 * 61.23% ≈ 3,062），低于新增视角的 5,000。
    fireEvent.click(screen.getByTestId("context-chart-view-cache"));
    const cacheView = firstBarHeight();
    expect(cacheView.kind).toBe("cache");
    const firstBarTitle = () =>
      screen.getAllByTestId("context-chart-bar")[0].getAttribute("title") ?? "";
    expect(firstBarTitle()).toBe("#1 · 3,062");
    expect(screen.getByTestId("context-chart-peak").textContent).toContain("峰值 3k");
  });
});

describe("ContextTab 会话大户明细", () => {
  it("expands a group to list its heaviest items and triggers onTrimToolOutputs", () => {
    const onTrimToolOutputs = vi.fn();
    render(<ContextTab data={richData} onTrimToolOutputs={onTrimToolOutputs} />);

    // 折叠态不渲染明细。
    expect(screen.queryByTestId("context-group-items-terminal")).toBeNull();

    fireEvent.click(screen.getByTestId("context-group-toggle-terminal"));
    const terminalItems = screen.getByTestId("context-group-items-terminal");
    expect(terminalItems.textContent).toContain("npm test");
    expect(terminalItems.textContent).toContain("5,000");

    // 单条可展开原文。
    fireEvent.click(screen.getByTestId("context-item-toggle-raw"));
    expect(screen.getByText("npm test 的完整输出")).toBeTruthy();

    // 终端组提供「清理冗余输出」入口（分组区头部，折叠态也可用）。
    fireEvent.click(screen.getByTestId("context-trim-outputs-button"));
    expect(onTrimToolOutputs).toHaveBeenCalledTimes(1);
  });

  it("classifies turns into 终端 / 文件 / 思考 / 消息 groups", () => {
    render(<ContextTab data={richData} />);

    fireEvent.click(screen.getByTestId("context-group-toggle-files"));
    expect(screen.getByTestId("context-group-items-files").textContent).toContain("src/app.tsx");

    fireEvent.click(screen.getByTestId("context-group-toggle-thinking"));
    expect(screen.getByTestId("context-group-items-thinking").textContent).toContain(
      "整理配置差异",
    );

    fireEvent.click(screen.getByTestId("context-group-toggle-messages"));
    expect(screen.getByTestId("context-group-items-messages").textContent).toContain(
      "帮我看下这段",
    );
  });

  it("lists the frozen prefix (配置与规则) separately from the dynamic session context", () => {
    render(<ContextTab data={richData} />);

    const frozen = screen.getByTestId("context-frozen-prefix");
    expect(frozen.textContent).toContain("配置与规则");
    expect(frozen.textContent).toContain("冻结前缀");
    // systemPrefix 100k + toolSchema 50k = 150,000 冻结前缀。
    expect(screen.getByTestId("context-frozen-system").textContent).toContain("100,000");
    expect(screen.getByTestId("context-frozen-tools").textContent).toContain("50,000");
    // 动态会话上下文 = 650,000 - 150,000。
    expect(frozen.textContent).toContain("动态会话上下文 500,000 词元");
  });
});
