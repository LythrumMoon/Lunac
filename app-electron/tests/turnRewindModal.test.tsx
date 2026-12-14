// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { RewindMode, RewindPreview } from "../src/renderer/api/daemonClient";
import {
  TurnRewindModal,
  type TurnRewindClient,
} from "../src/renderer/windows/chat/TurnRewindModal";

afterEach(() => {
  cleanup();
});

const preview: RewindPreview = {
  turn: 2,
  mode: "both",
  dryRun: true,
  files: [
    {
      path: "C:\\work\\src\\main.ts",
      changed: true,
      existedTarget: true,
      targetSha256: "aaa",
      currentSha256: "bbb",
    },
    {
      path: "C:\\work\\src\\new.ts",
      changed: true,
      existedTarget: false,
      targetSha256: null,
      currentSha256: "ccc",
    },
    {
      path: "D:\\code\\stable.css",
      changed: false,
      existedTarget: true,
      targetSha256: "ddd",
      currentSha256: "ddd",
    },
  ],
  changedFiles: 2,
  chat: {
    currentTurns: 4,
    targetTurns: 2,
    currentMessages: 9,
    targetMessages: 6,
    messagesRemoved: 3,
  },
  checkpointFilesSaved: 3,
};

function makeClient(custom?: Partial<RewindPreview>) {
  const calls: Array<{
    sessionId: string;
    request: { turn: number; mode?: RewindMode; dryRun?: boolean };
  }> = [];
  const rewindSession = vi.fn(
    async (
      sessionId: string,
      request: { turn: number; mode?: RewindMode; dryRun?: boolean },
    ) => {
      calls.push({ sessionId, request });
      const body: RewindPreview = {
        ...preview,
        ...custom,
        turn: request.turn,
        mode: request.mode ?? "both",
        dryRun: Boolean(request.dryRun),
      };
      if (request.dryRun) {
        return body;
      }
      return {
        ...body,
        ok: true as const,
        filesRestored: body.changedFiles,
        preRewindBackup: "C:\\cache\\checkpoints\\pre-rewind.json",
        rewind_restore_ms: 12,
        preview: body,
      };
    },
  );
  return {
    calls,
    rewindSession,
    client: { rewindSession } as unknown as TurnRewindClient,
  };
}

describe("TurnRewindModal", () => {
  it("loads a dry-run preview and refetches it when the mode changes", async () => {
    const { calls, client } = makeClient();
    render(
      <TurnRewindModal open sessionId="s1" turn={2} client={client} onClose={() => {}} />,
    );

    expect(screen.getByTestId("turn-rewind-loading")).toBeTruthy();
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0]).toEqual({
      sessionId: "s1",
      request: { turn: 2, mode: "both", dryRun: true },
    });

    expect(await screen.findByTestId("turn-rewind-chat-summary")).toBeTruthy();
    expect(screen.getByText(/将移除 3 条对话消息/).textContent).toContain("保留前 2 轮");

    const fileList = screen.getByTestId("turn-rewind-files");
    expect(fileList.querySelectorAll("li")).toHaveLength(2);
    expect(fileList.textContent).toContain("main.ts");
    expect(fileList.textContent).toContain("C:\\work\\src\\main.ts");
    // The unchanged snapshot file is not advertised as affected.
    expect(fileList.textContent).not.toContain("stable.css");

    fireEvent.click(screen.getByTestId("rewind-mode-files_only"));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(calls[1].request).toEqual({ turn: 2, mode: "files_only", dryRun: true });
    expect(screen.getByText("仅恢复文件，对话记录保持不变。")).toBeTruthy();
  });

  it("shows 无文件变更 when the snapshot carries no file diff", async () => {
    const { client } = makeClient({
      files: [],
      changedFiles: 0,
      chat: {
        currentTurns: 2,
        targetTurns: 2,
        currentMessages: 4,
        targetMessages: 4,
        messagesRemoved: 0,
      },
    });
    render(
      <TurnRewindModal open sessionId="s1" turn={2} client={client} onClose={() => {}} />,
    );
    expect((await screen.findByTestId("turn-rewind-no-files")).textContent).toBe(
      "无文件变更",
    );
  });

  it("confirms with dryRun:false and reports the protected snapshot", async () => {
    const { calls, client } = makeClient();
    const onClose = vi.fn();
    const onConfirmed = vi.fn();
    render(
      <TurnRewindModal
        open
        sessionId="s1"
        turn={2}
        client={client}
        onClose={onClose}
        onConfirmed={onConfirmed}
      />,
    );

    await screen.findByTestId("turn-rewind-chat-summary");
    fireEvent.click(screen.getByTestId("turn-rewind-confirm"));

    await waitFor(() => expect(onConfirmed).toHaveBeenCalledTimes(1));
    expect(calls[calls.length - 1].request).toEqual({
      turn: 2,
      mode: "both",
      dryRun: false,
    });
    expect(onConfirmed.mock.calls[0][0]).toMatchObject({
      ok: true,
      turn: 2,
      mode: "both",
      filesRestored: 2,
      preRewindBackup: "C:\\cache\\checkpoints\\pre-rewind.json",
    });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("surfaces a friendly snapshot error and keeps confirm disabled", async () => {
    const rewindSession = vi.fn(async () => {
      throw Object.assign(new Error("not found"), { status: 404 });
    });
    render(
      <TurnRewindModal
        open
        sessionId="s1"
        turn={7}
        client={{ rewindSession } as unknown as TurnRewindClient}
        onClose={() => {}}
      />,
    );

    expect((await screen.findByTestId("turn-rewind-error")).textContent).toContain(
      "这一轮没有可用的快照",
    );
    const confirm = screen.getByTestId("turn-rewind-confirm") as HTMLButtonElement;
    expect(confirm.disabled).toBe(true);
    expect(document.querySelector("select")).toBeNull();
  });

  it("closes on Escape and on the backdrop", async () => {
    const { client } = makeClient();
    const onClose = vi.fn();
    render(
      <TurnRewindModal open sessionId="s1" turn={2} client={client} onClose={onClose} />,
    );
    await screen.findByTestId("turn-rewind-chat-summary");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("turn-rewind-modal"));
    expect(onClose).toHaveBeenCalledTimes(2);
  });
});
