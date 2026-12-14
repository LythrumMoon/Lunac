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
  it("edits tiers, reorders the failover chain and budget through custom listboxes", async () => {
    const onSaved = vi.fn();
    render(<RoutingPane models={MODELS} onSaved={onSaved} />);
    await waitFor(() =>
      expect(screen.getByText("尚未保存") as HTMLElement).toBeTruthy(),
    );

    // 轻快档：从「跟随当前模型」改为已保存的 Lunac Pro。
    fireEvent.click(screen.getByRole("button", { name: "轻快档模型" }));
    fireEvent.click(screen.getByRole("option", { name: "Lunac Pro" }));
    expect(
      (screen.getByRole("button", { name: "轻快档模型" }) as HTMLButtonElement).textContent,
    ).toContain("Lunac Pro");

    // 降级链：先添加 Lunac Pro，再添加 DeepSeek Chat，然后把后者上移成第一优先级。
    fireEvent.click(screen.getByRole("button", { name: "添加降级模型" }));
    fireEvent.click(screen.getByRole("option", { name: "Lunac Pro" }));
    fireEvent.click(screen.getByRole("button", { name: "添加降级模型" }));
    fireEvent.click(screen.getByRole("option", { name: "DeepSeek Chat" }));
    expect(screen.getByRole("list", { name: "容灾降级链" }).textContent).toContain("DeepSeek Chat");

    fireEvent.click(screen.getByRole("button", { name: "上移 DeepSeek Chat" }));
    const chainRows = Array.from(
      document.querySelectorAll(".lunac-routing-chain__row .lunac-routing-chain__label"),
    ).map((node) => node.textContent);
    expect(chainRows).toEqual(["DeepSeek Chat", "Lunac Pro"]);

    // 移除后只剩一个，验证链的增删不会出现重复项。
    fireEvent.click(screen.getByRole("button", { name: "移除 Lunac Pro" }));
    const remaining = Array.from(
      document.querySelectorAll(".lunac-routing-chain__row .lunac-routing-chain__label"),
    ).map((node) => node.textContent);
    expect(remaining).toEqual(["DeepSeek Chat"]);

    // 再把 Lunac Pro 加回来，保存时仍按当前顺序提交。
    fireEvent.click(screen.getByRole("button", { name: "添加降级模型" }));
    fireEvent.click(screen.getByRole("option", { name: "Lunac Pro" }));
    const ordered = Array.from(
      document.querySelectorAll(".lunac-routing-chain__row .lunac-routing-chain__label"),
    ).map((node) => node.textContent);
    expect(ordered).toEqual(["DeepSeek Chat", "Lunac Pro"]);

    fireEvent.change(screen.getByLabelText("单会话金额上限（元 CNY）"), {
      target: { value: "5.5" },
    });
    fireEvent.change(screen.getByLabelText("单会话词元上限（Tokens）"), {
      target: { value: "120000" },
    });

    fireEvent.click(screen.getByRole("button", { name: "保存路由与预算" }));
    expect(await screen.findByText("已保存，下一回合生效。")).toBeTruthy();

    await waitFor(() => expect(posted).not.toBeNull());
    expect(posted).toEqual({
      routing: {
        tiers: { fast: "m1" },
        fallbackChain: ["m2", "m1"],
        budget: { maxCostCny: 5.5, maxTokens: 120000 },
      },
    });
    expect(onSaved).toHaveBeenCalledTimes(1);
    expect(document.querySelector("select")).toBeNull();
    expect(screen.getByText("达到 80% 预警，100% 自动暂停。")).toBeTruthy();
  });

  it("rejects invalid budget values and surfaces save failures honestly", async () => {
    render(<RoutingPane models={MODELS} />);
    await waitFor(() => expect(screen.getByRole("button", { name: "保存路由与预算" })).toBeTruthy());

    fireEvent.change(screen.getByLabelText("单会话金额上限（元 CNY）"), {
      target: { value: "-3" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存路由与预算" }));
    expect(await screen.findByText(/金额上限必须大于 0/)).toBeTruthy();
    expect(posted).toBeNull();

    fireEvent.change(screen.getByLabelText("单会话金额上限（元 CNY）"), {
      target: { value: "2" },
    });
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
    // Custom listbox still opens without a native select.
    fireEvent.click(screen.getByRole("button", { name: "深度档模型" }));
    expect(screen.getByRole("listbox", { name: "深度档模型" })).toBeTruthy();
    const listbox = screen.getByRole("listbox", { name: "深度档模型" });
    fireEvent.click(within(listbox).getByRole("option", { name: "跟随当前模型" }));
    expect(screen.queryByRole("listbox", { name: "深度档模型" })).toBeNull();
    expect(document.querySelector("select")).toBeNull();
  });
});
