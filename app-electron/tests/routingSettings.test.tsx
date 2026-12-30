// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ModelsPane } from "../src/renderer/windows/settings/ModelsPane";

const MODELS = [
  {
    id: "m1",
    name: "Lunac Pro",
    provider: "openai",
    model: "gpt-4o",
    url: "https://api.openai.com/v1",
    key: "sk-test",
  },
  {
    id: "m2",
    name: "DeepSeek Chat",
    provider: "deepseek",
    model: "deepseek-chat",
    url: "https://api.deepseek.com/v1",
    key: "sk-two",
  },
];

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

let posted: Record<string, unknown> | null;
let failPost: boolean;

beforeEach(() => {
  posted = null;
  failPost = false;
  vi.stubGlobal("WebSocket", undefined);
  window.lunac = {
    getDaemon: vi.fn(async () => ({ port: 41235, token: "token", pid: 1 })),
    onWindowVisibility: vi.fn(() => () => undefined),
    openWindow: vi.fn(async () => true),
    closeWindow: vi.fn(async () => true),
    toggleWindow: vi.fn(async () => true),
    expandChatWindow: vi.fn(async () => true),
    onBenchmarkStream: vi.fn(() => () => undefined),
    platform: "win32",
    windowKind: "chat",
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? "GET").toUpperCase();
      if (url.includes("/api/ai/models") && method === "POST") {
        const body = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
        posted = body;
        if (failPost) {
          return json({ ok: false, error: "路由配置不合法" }, 400);
        }
        return json({
          ok: true,
          routing: body.routing,
          routingConfigured: true,
          routingPath: "D:/Lunac/config/ai/routing.json",
          models: { savedModels: MODELS, activeModelId: "m1" },
        });
      }
      if (url.includes("/api/ai/models")) {
        return json({
          ok: true,
          routing: { tiers: {}, fallbackChain: [], budget: { maxCostCny: 12 } },
          routingConfigured: true,
          routingPath: "D:/Lunac/config/ai/routing.json",
          models: { savedModels: MODELS, activeModelId: "m1" },
        });
      }
      return json({ ok: true });
    }) as unknown as typeof fetch,
  );
});

afterEach(() => {
  cleanup();
  delete window.lunac;
  vi.unstubAllGlobals();
});

/** 等路由配置从 daemon 读回来（预算输入框被回填即视为就绪）。 */
async function waitForRouting(fold = false): Promise<void> {
  if (fold) {
    const details = document.querySelector(".lunac-model-budget") as HTMLDetailsElement;
    details.open = true;
  }
  await waitFor(() =>
    expect((screen.getByLabelText("金额上限（¥）") as HTMLInputElement).value).toBe("12"),
  );
}

describe("Wave 5C model dialog routing fields", () => {
  it("saves role tags and the failover target together with the model", async () => {
    const onUpdate = vi.fn();
    const onSetVisionModel = vi.fn();
    render(
      <ModelsPane
        models={MODELS}
        activeModelId="m1"
        visionModelId=""
        onUpdate={onUpdate}
        onSetVisionModel={onSetVisionModel}
      />,
    );
    await waitForRouting(true);

    fireEvent.click(screen.getAllByRole("button", { name: "编辑" })[0]);
    const dialog = await screen.findByRole("dialog", { name: "编辑模型" });

    // 弹窗里的用途分类胶囊：主对话 + 容灾降级目标。
    fireEvent.click(screen.getByRole("button", { name: "主对话" }));
    fireEvent.click(screen.getByRole("button", { name: "容灾降级目标" }));
    fireEvent.click(screen.getByRole("option", { name: "DeepSeek Chat" }));
    expect(dialog.textContent).toContain("DeepSeek Chat");

    fireEvent.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() => expect(posted).not.toBeNull());
    // 一次保存同时落盘模型与路由 / 容灾字段，不必再单独点「保存路由」。
    expect(posted).toEqual({
      routing: {
        tiers: { deep: "m1" },
        fallbackChain: ["m2"],
        budget: { maxCostCny: 12 },
      },
    });
    expect(onUpdate).toHaveBeenCalledTimes(1);
    // 没勾「视觉看屏」时不动视觉槽位。
    expect(onSetVisionModel).not.toHaveBeenCalled();
    expect(document.querySelector("select")).toBeNull();
  });

  it("writes the vision slot when the 视觉看屏 tag is selected", async () => {
    const onSetVisionModel = vi.fn();
    render(
      <ModelsPane
        models={MODELS}
        activeModelId="m1"
        visionModelId=""
        onSetVisionModel={onSetVisionModel}
      />,
    );
    await waitForRouting(true);

    fireEvent.click(screen.getAllByRole("button", { name: "编辑" })[1]);
    await screen.findByRole("dialog", { name: "编辑模型" });
    fireEvent.click(screen.getByRole("button", { name: "视觉看屏" }));
    fireEvent.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() => expect(onSetVisionModel).toHaveBeenCalledWith("m2"));
  });

  it("badges each row with its role tags and failover chain", async () => {
    render(<ModelsPane models={MODELS} activeModelId="m1" visionModelId="m2" />);
    await waitForRouting(true);

    fireEvent.click(screen.getAllByRole("button", { name: "编辑" })[0]);
    await screen.findByRole("dialog", { name: "编辑模型" });
    fireEvent.click(screen.getByRole("button", { name: "主对话" }));
    fireEvent.click(screen.getByRole("button", { name: "容灾降级目标" }));
    fireEvent.click(screen.getByRole("option", { name: "DeepSeek Chat" }));
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(posted).not.toBeNull());

    const rows = Array.from(document.querySelectorAll(".lunac-model-row"));
    const badgesOf = (index: number) =>
      Array.from(rows[index].querySelectorAll(".lunac-model-row__roles .lunac-model-badge")).map(
        (node) => node.textContent,
      );
    await waitFor(() => expect(badgesOf(0)).toEqual(["主对话", "→ 容灾: DeepSeek Chat"]));
    expect(badgesOf(1)).toEqual(["视觉看屏", "仅容灾备选"]);
  });
});

describe("Wave 5C budget fold", () => {
  it("auto-saves the session budget cap without a save button", async () => {
    render(<ModelsPane models={MODELS} activeModelId="m1" />);
    await waitForRouting(true);

    expect(screen.getByText("会话预算上限（金额 / Token）")).toBeTruthy();

    const cost = screen.getByLabelText("金额上限（¥）") as HTMLInputElement;
    const tokens = screen.getByLabelText("词元上限（Tokens）") as HTMLInputElement;
    fireEvent.change(cost, { target: { value: "5.5" } });
    fireEvent.change(tokens, { target: { value: "120000" } });
    fireEvent.blur(tokens);

    await waitFor(() => expect(posted).not.toBeNull());
    expect(posted).toEqual({
      routing: { tiers: {}, fallbackChain: [], budget: { maxCostCny: 5.5, maxTokens: 120000 } },
    });
  });

  it("rejects invalid budget values and surfaces save failures honestly", async () => {
    render(<ModelsPane models={MODELS} activeModelId="m1" />);
    await waitForRouting(true);

    const cost = screen.getByLabelText("金额上限（¥）") as HTMLInputElement;
    fireEvent.change(cost, { target: { value: "-3" } });
    fireEvent.blur(cost);
    expect(await screen.findByText(/预算上限必须是大于 0 的数字/)).toBeTruthy();
    expect(posted).toBeNull();

    fireEvent.change(cost, { target: { value: "2" } });
    failPost = true;
    fireEvent.blur(cost);
    expect(await screen.findByText(/保存路由配置失败/)).toBeTruthy();
  });

  it("stays usable and reports the disconnection when the daemon is absent", async () => {
    delete window.lunac;
    render(<ModelsPane models={MODELS} activeModelId="m1" />);
    expect(await screen.findByText("daemon 未连接；路由与容灾需连接后才能保存。")).toBeTruthy();
    expect(screen.getByRole("button", { name: "+ 新增模型" })).toBeTruthy();
  });
});
