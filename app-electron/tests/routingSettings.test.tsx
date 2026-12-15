// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { RoutingPane } from "../src/renderer/windows/settings/RoutingPane";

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
    getDaemon: vi.fn(async () => ({ port: 41234, token: "token", pid: 1 })),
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
          routing: {
            tiers: {},
            fallbackChain: [],
            budget: {},
          },
          routingConfigured: false,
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

describe("RoutingPane", () => {
  it("starts in single-model mode with the three role slots folded away", async () => {
    render(<RoutingPane models={MODELS} />);
    await waitFor(() => expect(screen.getByText("尚未保存") as HTMLElement).toBeTruthy());

    // 单模型模式：三槽配置不渲染，页面只剩预算与降级链。
    expect(screen.getByRole("button", { name: "单模型（全跟随当前）" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "角色分级路由" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /规划 \/ 深度（Architect）模型/ })).toBeNull();
  });

  it("switches to role-tiered routing and edits all three role slots", async () => {
    const onSaved = vi.fn();
    render(<RoutingPane models={MODELS} onSaved={onSaved} />);
    await waitFor(() => expect(screen.getByText("尚未保存") as HTMLElement).toBeTruthy());

    fireEvent.click(screen.getByRole("button", { name: "角色分级路由" }));

    // 三个角色槽按「规划 / 力工 / 杂活」展开。
    const planner = screen.getByRole("button", { name: "规划 / 深度（Architect）模型" });
    const worker = screen.getByRole("button", { name: "力工 / 执行（Worker）模型" });
    expect(planner).toBeTruthy();
    expect(worker).toBeTruthy();
    expect(screen.getByRole("button", { name: "后台杂活（Utility）模型" })).toBeTruthy();

    // 规划槽选 Lunac Pro，力工槽选 DeepSeek Chat。
    fireEvent.click(planner);
    fireEvent.click(screen.getByRole("option", { name: "Lunac Pro" }));
    fireEvent.click(worker);
    fireEvent.click(screen.getByRole("option", { name: "DeepSeek Chat" }));
    expect(
      (screen.getByRole("button", { name: "力工 / 执行（Worker）模型" }) as HTMLButtonElement)
        .textContent,
    ).toContain("DeepSeek Chat");

    // 力工免深度思考开关。
    const noThinking = screen.getByRole("checkbox", { name: "力工免深度思考" }) as HTMLInputElement;
    expect(noThinking.checked).toBe(false);
    fireEvent.click(noThinking);
    expect(noThinking.checked).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "保存路由与预算" }));
    expect(await screen.findByText("已保存，下一回合生效。")).toBeTruthy();

    await waitFor(() => expect(posted).not.toBeNull());
    expect(posted).toEqual({
      routing: {
        tiers: { deep: "m1", balanced: "m2" },
        fallbackChain: [],
        budget: {},
        workerNoThinking: true,
      },
    });
    expect(onSaved).toHaveBeenCalledTimes(1);
    expect(document.querySelector("select")).toBeNull();
  });

  it("reorders the capsule failover chain and saves budget through the fold panel", async () => {
    render(<RoutingPane models={MODELS} />);
    await waitFor(() => expect(screen.getByText("尚未保存") as HTMLElement).toBeTruthy());

    // 容灾与预算折叠区默认展开，且写明了触发条件。
    expect(screen.getAllByText(/429 \/ 5xx \/ 超时/).length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "添加降级模型" }));
    fireEvent.click(screen.getByRole("option", { name: "Lunac Pro" }));
    fireEvent.click(screen.getByRole("button", { name: "添加降级模型" }));
    fireEvent.click(screen.getByRole("option", { name: "DeepSeek Chat" }));

    const chainCapsules = () =>
      Array.from(document.querySelectorAll(".lunac-routing-chaincaps__label")).map(
        (node) => node.textContent,
      );
    expect(chainCapsules()).toEqual(["Lunac Pro", "DeepSeek Chat"]);

    fireEvent.click(screen.getByRole("button", { name: "上移 DeepSeek Chat" }));
    expect(chainCapsules()).toEqual(["DeepSeek Chat", "Lunac Pro"]);

    fireEvent.click(screen.getByRole("button", { name: "移除 Lunac Pro" }));
    expect(chainCapsules()).toEqual(["DeepSeek Chat"]);

    fireEvent.change(screen.getByLabelText("金额上限（¥）"), { target: { value: "5.5" } });
    fireEvent.change(screen.getByLabelText("词元上限（Tokens）"), {
      target: { value: "120000" },
    });

    // 有改动时保存按钮高亮。
    expect(
      (screen.getByRole("button", { name: "保存路由与预算" }) as HTMLButtonElement).dataset.dirty,
    ).toBe("true");

    fireEvent.click(screen.getByRole("button", { name: "保存路由与预算" }));
    expect(await screen.findByText("已保存，下一回合生效。")).toBeTruthy();

    await waitFor(() => expect(posted).not.toBeNull());
    expect(posted).toEqual({
      routing: {
        tiers: {},
        fallbackChain: ["m2"],
        budget: { maxCostCny: 5.5, maxTokens: 120000 },
      },
    });
    expect(screen.getByText("达到 80% 预警，100% 自动暂停。")).toBeTruthy();
  });

  it("rejects invalid budget values and surfaces save failures honestly", async () => {
    render(<RoutingPane models={MODELS} />);
    await waitFor(() => expect(screen.getByRole("button", { name: "保存路由与预算" })).toBeTruthy());

    fireEvent.change(screen.getByLabelText("金额上限（¥）"), { target: { value: "-3" } });
    fireEvent.click(screen.getByRole("button", { name: "保存路由与预算" }));
    expect(await screen.findByText(/金额上限必须大于 0/)).toBeTruthy();
    expect(posted).toBeNull();

    fireEvent.change(screen.getByLabelText("金额上限（¥）"), { target: { value: "2" } });
    failPost = true;
    fireEvent.click(screen.getByRole("button", { name: "保存路由与预算" }));
    expect(await screen.findByText(/保存失败/)).toBeTruthy();
    expect(screen.queryByText("已保存，下一回合生效。")).toBeNull();
  });

  it("keeps the editor usable and disables saving while the daemon is absent", async () => {
    delete window.lunac;
    render(<RoutingPane models={MODELS} />);
    expect(await screen.findByText("daemon 未连接；仍可编辑，连接后才能保存。")).toBeTruthy();
    const save = screen.getByRole("button", { name: "保存路由与预算" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);

    // 单模型模式下三槽折叠，先切到角色分级路由才看得到槽位选择器。
    fireEvent.click(screen.getByRole("button", { name: "角色分级路由" }));
    fireEvent.click(screen.getByRole("button", { name: "规划 / 深度（Architect）模型" }));
    const listbox = screen.getByRole("listbox", { name: "规划 / 深度（Architect）模型" });
    fireEvent.click(within(listbox).getByRole("option", { name: "跟随当前模型" }));
    expect(screen.queryByRole("listbox", { name: "规划 / 深度（Architect）模型" })).toBeNull();
    expect(document.querySelector("select")).toBeNull();
  });

  it("reports the routing config back so the model list can badge each row", async () => {
    const onConfigChange = vi.fn();
    render(<RoutingPane models={MODELS} onConfigChange={onConfigChange} />);
    await waitFor(() => expect(onConfigChange).toHaveBeenCalled());
    const first = onConfigChange.mock.calls[0]?.[0] as { tiers: Record<string, string> };
    expect(first.tiers).toEqual({});
  });
});
