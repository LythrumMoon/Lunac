// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ChatInputCard,
  THINKING_EFFORTS,
  isImagePath,
  matchSlashCommands,
} from "../src/renderer/windows/chat/ChatInputCard";

afterEach(cleanup);

const personas = [
  { id: "default", name: "默认" },
  { id: "strict", name: "严肃" },
];
const models = [
  { id: "m1", name: "Lunac Pro" },
  { id: "m2", name: "Lunac Fast" },
];

describe("ChatInputCard", () => {
  it("renders a raised six-line card with persona, model, effort and run mode", () => {
    const onPersona = vi.fn();
    const onModel = vi.fn();
    const onEffort = vi.fn();
    const onRunMode = vi.fn();
    render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        personas={personas}
        activePersonaId="default"
        onSelectPersona={onPersona}
        models={models}
        activeModelId="m1"
        onSelectModel={onModel}
        thinkingEffort="medium"
        onThinkingEffortChange={onEffort}
        runMode="allowlist"
        onRunModeChange={onRunMode}
      />,
    );
    const textarea = screen.getByRole("textbox", { name: "消息" });
    expect(textarea.getAttribute("rows")).toBe("6");
    expect(THINKING_EFFORTS).toHaveLength(4);

    fireEvent.click(screen.getByRole("button", { name: "人格" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "严肃" }));
    expect(onPersona).toHaveBeenCalledWith("strict");

    fireEvent.click(screen.getByRole("button", { name: "模型" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Lunac Fast" }));
    expect(onModel).toHaveBeenCalledWith("m2");

    fireEvent.click(screen.getByRole("button", { name: "思考强度 高" }));
    expect(onEffort).toHaveBeenCalledWith("high");

    fireEvent.click(screen.getByRole("button", { name: "运行方式 白名单" }));
    expect(screen.getByRole("menu", { name: "审批方式" })).toBeTruthy();
    fireEvent.click(screen.getByRole("menuitem", { name: "完全自动" }));
    expect(onRunMode).toHaveBeenCalledWith("auto");
  });

  it("recognises BMP thumbnails and non-image attachments", () => {
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        attachments={[
          { id: "img", path: "C:\\pics\\a.bmp" },
          { id: "doc", path: "C:\\docs\\b.txt" },
        ]}
      />,
    );
    expect(isImagePath("C:\\pics\\A.BMP")).toBe(true);
    expect(isImagePath("C:\\docs\\b.txt")).toBe(false);
    expect(screen.getByTestId("attachment-thumb").getAttribute("alt")).toBe("a.bmp");
    expect(screen.getByText("b.txt")).toBeTruthy();
  });

  it("sends on Enter and keeps Shift+Enter for a newline", () => {
    const onSend = vi.fn();
    render(<ChatInputCard value="line" onChange={() => undefined} onSend={onSend} />);
    const textarea = screen.getByRole("textbox", { name: "消息" });
    fireEvent.keyDown(textarea, { key: "Enter", shiftKey: true });
    expect(onSend).not.toHaveBeenCalled();
    fireEvent.keyDown(textarea, { key: "Enter" });
    expect(onSend).toHaveBeenCalledWith("line");
  });

  it("switches Send to Stop while a turn is running", () => {
    const onSend = vi.fn();
    const onStop = vi.fn();
    const { rerender } = render(
      <ChatInputCard value="hello" onChange={() => undefined} onSend={onSend} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "发送" }));
    expect(onSend).toHaveBeenCalledWith("hello");

    rerender(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        running
        onSend={onSend}
        onStop={onStop}
      />,
    );
    expect(screen.queryByRole("button", { name: "发送" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "停止" }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("offers filtered slash commands", () => {
    const onChange = vi.fn();
    const { rerender } = render(<ChatInputCard value="/" onChange={onChange} />);
    expect(screen.getAllByRole("option").length).toBeGreaterThan(1);

    rerender(<ChatInputCard value="/ne" onChange={onChange} />);
    const option = screen.getByRole("option", { name: /\/new/ });
    fireEvent.click(option);
    expect(onChange).toHaveBeenCalledWith("/new ");
    expect(matchSlashCommands("/ne").map((command) => command.name)).toEqual(["/new"]);
    expect(matchSlashCommands("/ne extra")).toEqual([]);
  });

  it("does not send an empty message", () => {
    const onSend = vi.fn();
    render(<ChatInputCard value="   " onChange={() => undefined} onSend={onSend} />);
    expect((screen.getByRole("button", { name: "发送" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
  });
});
