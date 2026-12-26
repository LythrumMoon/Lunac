// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  attachmentsFromPaths,
  coreModeFromToolProfile,
  coreSwitchNotice,
} from "../src/renderer/windows/chat/ChatInputCard";
import {
  ChatStream,
  InStreamThinking,
  ModeSwitchNotice,
} from "../src/renderer/windows/chat/ChatStream";

afterEach(() => {
  cleanup();
  delete (window as { lunac?: unknown }).lunac;
});

describe("CleanCore / HeavyCore 内核档位映射", () => {
  it("maps the backend tool_profile onto the two visible cores", () => {
    expect(coreModeFromToolProfile("clean_core")).toBe("clean_core");
    expect(coreModeFromToolProfile("guided_core")).toBe("heavy_core");
    expect(coreModeFromToolProfile("desktop_full")).toBe("heavy_core");
    expect(coreModeFromToolProfile("")).toBeUndefined();
    expect(coreModeFromToolProfile(undefined)).toBeUndefined();
  });

  it("words the switch notice for both cores", () => {
    expect(coreSwitchNotice("heavy_core", 24)).toBe(
      "已切换至 HeavyCore · 启用完整工具与增强护栏（24 个工具）",
    );
    expect(coreSwitchNotice("clean_core", 8)).toBe(
      "已切换至 CleanCore · 极简原生核心模式（8 个工具）",
    );
  });
});

describe("对话流切换提醒", () => {
  it("renders one switch notice per switched turn", () => {
    render(
      <ChatStream
        sessionId="s1"
        turns={[
          {
            id: "t1",
            revision: 0,
            user: "你好",
            answer: "在",
            completed: true,
            toolProfile: "clean_core",
          },
          {
            id: "t2",
            revision: 0,
            user: "打开桌面",
            answer: "好",
            completed: true,
            toolProfile: "heavy_core",
            toolCount: 24,
            modeSwitchedFrom: "clean_core",
          },
        ]}
      />,
    );
    const notices = screen.getAllByTestId("turn-mode-switch");
    expect(notices).toHaveLength(1);
    expect(notices[0].textContent).toContain(
      "已切换至 HeavyCore · 启用完整工具与增强护栏（24 个工具）",
    );
  });

  it("no longer renders a core badge on the thinking collapse header", () => {
    // Slice F1：内核统一后，思考折叠栏头部的 `CleanCore` / `HeavyCore` 角标已移除。
    render(<InStreamThinking thinking="先看日志" completed toolProfile="clean_core" />);
    expect(screen.queryByTestId("turn-thinking-core")).toBeNull();
    expect(screen.getByTestId("turn-thinking")).toBeTruthy();
  });

  it("renders the clean-core notice variant", () => {
    render(<ModeSwitchNotice mode="clean_core" toolCount={8} />);
    expect(screen.getByTestId("turn-mode-switch").textContent).toContain(
      "已切换至 CleanCore · 极简原生核心模式（8 个工具）",
    );
  });
});

describe("预填附件", () => {
  it("turns prefilled paths into attachments and reads image thumbnails", async () => {
    (window as { lunac?: unknown }).lunac = {
      readFilePreview: vi.fn(async () => ({ kind: "image", content: "data:image/png;base64,AA" })),
    };
    const attachments = await attachmentsFromPaths(["D:\\pics\\a.png", "D:\\docs\\b.pdf", "  "]);
    expect(attachments).toHaveLength(2);
    expect(attachments[0].name).toBe("a.png");
    expect(attachments[0].src).toBe("data:image/png;base64,AA");
    expect(attachments[1].src).toBeUndefined();
  });
});
