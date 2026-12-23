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

  it("still renders the raw JSON view from messages", () => {
    render(
      <ContextTab
        data={{ ...baseData, messages: [{ role: "user", content: "完整消息内容" }] }}
      />,
    );
    fireEvent.click(screen.getByText("Raw JSON"));
    expect(screen.getByTestId("context-raw-json").textContent).toContain("完整消息内容");
  });
});
