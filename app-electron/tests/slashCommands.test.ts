// @vitest-environment jsdom
import { describe, expect, it } from "vitest";

import {
  HELP_COMMAND_LINES,
  buildHelpTurn,
  helpTurnText,
  parseSlashCommand,
  resolveLocalSlashCommand,
  slashOutcomeNote,
} from "../src/renderer/windows/chat/slashCommands";

describe("local slash commands", () => {
  it("parses a command plus its argument", () => {
    expect(parseSlashCommand("  /mode auto  ")).toEqual({ name: "/mode", arg: "auto" });
    expect(parseSlashCommand("/help")).toEqual({ name: "/help", arg: "" });
    expect(parseSlashCommand("hello /new")).toBeNull();
    expect(parseSlashCommand("/")).toBeNull();
  });

  it("resolves every local command without hitting the model", () => {
    expect(resolveLocalSlashCommand("/new", { composerBefore: "" })).toMatchObject({
      handled: true,
      action: { kind: "new" },
      composer: "",
    });
    expect(resolveLocalSlashCommand("/clear")).toMatchObject({
      handled: true,
      action: { kind: "clear" },
      composer: "",
    });
    expect(resolveLocalSlashCommand("/sessions", { composerBefore: "hi " })).toMatchObject({
      handled: true,
      action: { kind: "sessions" },
      composer: "hi ",
    });
    expect(resolveLocalSlashCommand("/compact")).toMatchObject({
      handled: true,
      action: { kind: "compact" },
    });
  });

  it("keeps the /compact focus argument and trims it", () => {
    expect(resolveLocalSlashCommand("/compact 保留音频配置")).toMatchObject({
      handled: true,
      action: { kind: "compact", focus: "保留音频配置" },
    });
    expect(resolveLocalSlashCommand("/compact   保留音频配置  ")).toMatchObject({
      handled: true,
      action: { kind: "compact", focus: "保留音频配置" },
    });
    const bare = resolveLocalSlashCommand("/compact");
    expect(bare.handled).toBe(true);
    if (!bare.handled) {
      throw new Error("unreachable");
    }
    expect(bare.action).toEqual({ kind: "compact" });
    expect(slashOutcomeNote({ kind: "compact" })).toBe("已发送上下文压缩请求。");
    expect(slashOutcomeNote({ kind: "compact", focus: "保留音频配置" })).toContain(
      "保留音频配置",
    );
  });

  it("builds a local help turn that never leaves the renderer", () => {
    const result = resolveLocalSlashCommand("/help", { turnId: "help-1" });
    expect(result.handled).toBe(true);
    if (!result.handled) {
      throw new Error("unreachable");
    }
    expect(result.action.kind).toBe("help");
    const turn = buildHelpTurn("help-1");
    expect(turn).toMatchObject({ id: "help-1", user: "/help", completed: true });
    for (const item of HELP_COMMAND_LINES) {
      expect(turn.answer).toContain(item.command);
    }
    expect(helpTurnText()).toContain("/mode");
    expect(helpTurnText()).toContain("/think");
  });

  it("switches approval mode and thinking effort with validation", () => {
    expect(resolveLocalSlashCommand("/mode auto")).toMatchObject({
      handled: true,
      action: { kind: "mode", mode: "auto" },
    });
    expect(resolveLocalSlashCommand("/mode 手动")).toMatchObject({
      action: { kind: "mode", mode: "manual" },
    });
    expect(resolveLocalSlashCommand("/mode nonsense")).toEqual({ handled: false });

    expect(resolveLocalSlashCommand("/think high")).toMatchObject({
      handled: true,
      action: { kind: "think", effort: "high" },
    });
    expect(resolveLocalSlashCommand("/think 关")).toMatchObject({
      action: { kind: "think", effort: "off" },
    });
    expect(resolveLocalSlashCommand("/think louder")).toEqual({ handled: false });
  });

  it("leaves ordinary prose and unknown commands to the model", () => {
    expect(resolveLocalSlashCommand("帮我看看 WindowRouter")).toEqual({ handled: false });
    expect(resolveLocalSlashCommand("hello /new")).toEqual({ handled: false });
    expect(resolveLocalSlashCommand("/unknown")).toEqual({ handled: false });
  });

  it("describes the outcome of a local command in Chinese", () => {
    expect(slashOutcomeNote({ kind: "mode", mode: "auto" })).toBe(
      "审批方式已切换为完全自动。",
    );
    expect(slashOutcomeNote({ kind: "think", effort: "high" })).toBe("思考力度已切换为 high。");
  });
});
