// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  CORE_MODES,
  ChatInputCard,
  attachmentsFromPaths,
  coreModeFromToolProfile,
  coreModeTitle,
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

  it("titles the pill with the tool count and the core flavour", () => {
    expect(coreModeTitle("clean_core", 8)).toBe("CleanCore · 8 个核心工具");
    expect(coreModeTitle("heavy_core", 24)).toBe("HeavyCore · 24 个全量工具");
    expect(coreModeTitle("clean_core")).toBe("CleanCore · 8 个核心工具");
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

describe("独立内核胶囊", () => {
  it("shows the effective core right next to the model pill", () => {
    render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        models={[{ id: "m1", name: "Lunac Pro" }]}
        activeModelId="m1"
        effectiveCoreMode="heavy_core"
        coreToolCount={24}
      />,
    );
    const pill = screen.getByRole("button", { name: "内核 HeavyCore" });
    expect(pill.className).toContain("lunac-core-mode-pill");
    expect(pill.getAttribute("title")).toBe("HeavyCore · 24 个全量工具");
    expect(pill.getAttribute("data-core")).toBe("heavy");
    expect(pill.textContent).toContain("HeavyCore");
  });

  it("offers the three tiers with the difference spelled out", () => {
    const onCoreModeChange = vi.fn();
    render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        coreMode="auto"
        onCoreModeChange={onCoreModeChange}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "内核 CleanCore" }));
    expect(screen.getByTestId("composer-core-mode-modal")).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: "自动选路" })).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: "CleanCore" })).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: "HeavyCore" })).toBeTruthy();
    expect(CORE_MODES).toHaveLength(3);
    expect(screen.getByText(/Prompt Cache 命中率最高/)).toBeTruthy();
    expect(screen.getByText(/桌面操控 \/ OCR \/ MCP/)).toBeTruthy();
    fireEvent.click(screen.getByRole("menuitem", { name: "HeavyCore" }));
    expect(onCoreModeChange).toHaveBeenCalledWith("heavy_core");
  });

  it("pulses the pill once the core switched", () => {
    render(<ChatInputCard value="" onChange={() => undefined} coreSwitched />);
    expect(
      screen.getByRole("button", { name: "内核 CleanCore" }).getAttribute("data-switched"),
    ).toBe("true");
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

  it("shows the core badge on the thinking collapse header", () => {
    render(<InStreamThinking thinking="先看日志" completed toolProfile="clean_core" />);
    const badge = screen.getByTestId("turn-thinking-core");
    expect(badge.textContent).toBe("CleanCore");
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
