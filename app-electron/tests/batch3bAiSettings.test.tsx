// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { WindowRouter } from "../src/renderer/windows/WindowRouter";

function json(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

let savedModels: Array<Record<string, unknown>>;
let activeModelId: string;
let pendingProposals: number;
let distillCalls: number;
let chatSelfEvolve: boolean;
let policies: Array<Record<string, unknown>>;
let reflectCalls: number;

beforeEach(() => {
  savedModels = [
    {
      id: "m1",
      name: "Lunac Pro",
      provider: "openai",
      model: "gpt-4o",
      url: "https://api.openai.com/v1",
      key: "sk-test",
    },
  ];
  activeModelId = "m1";
  // 默认已有 1 条待审提案：只有显式测试「开关自动提炼」的用例才从 0 起算。
  pendingProposals = 1;
  distillCalls = 0;
  chatSelfEvolve = false;
  policies = [];
  reflectCalls = 0;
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
      if (url.includes("/api/ai/models/test")) {
        return json({ ok: true, result: { ok: true, latencyMs: 142, category: "ok", message: "成功" } });
      }
      if (url.includes("/api/ai/models")) {
        if (method === "POST") {
          const body = JSON.parse(String(init?.body ?? "{}")) as {
            savedModels?: Array<Record<string, unknown>>;
            activeModelId?: string;
          };
          if (Array.isArray(body.savedModels)) {
            savedModels = body.savedModels;
            activeModelId = body.activeModelId ?? savedModels[0]?.id as string;
          } else if (body.activeModelId) {
            activeModelId = body.activeModelId;
          }
        }
        return json({ ok: true, models: { savedModels, activeModelId } });
      }
      if (url.includes("/api/ai/settings")) {
        return json({
          ok: true,
          models: { savedModels, activeModelId },
          personas: {
            personas: [{ id: "p1", name: "默认", scope: "ai", prompt: "" }],
            activeAiId: "p1",
          },
          chat: { runMode: "manual", selfEvolve: chatSelfEvolve, autoPopup: true },
        });
      }
      if (url.includes("/api/ai/tools")) {
        return json({
          ok: true,
          tools: [
            { id: "Read", name: "Read", enabled: true },
            { id: "Write", name: "Write", enabled: true },
          ],
        });
      }
      if (url.includes("/api/ai/skills/read")) {
        return json({ ok: true, skill: { ok: true, content: "---\nname: code-review\n---" } });
      }
      if (url.includes("/api/ai/skills")) {
        return json({
          ok: true,
          skills: {
            entries: [{ key: "code-review", name: "code-review", builtin: true, description: "审查" }],
            hiddenBuiltinCount: 0,
          },
          dir: "D:/Lunac/extensions",
        });
      }
      if (url.includes("/api/ai/packs")) {
        return json({ ok: true, packs: { ok: true, packs: [] } });
      }
      if (url.includes("/api/ai/abilities")) {
        return json({ ok: true, abilities: { ok: true, abilities: [] } });
      }
      if (url.includes("/api/ai/mcp-servers")) {
        return json({ ok: true, servers: { ok: true, servers: [] } });
      }
      if (url.includes("/api/ai/external-skills")) {
        return json({ ok: true, skills: { ok: true, skills: [] } });
      }
      if (url.includes("/api/ai/pricing")) {
        return json({ ok: true, state: { path: "D:/Lunac/config/pricing.json", text: "{}" } });
      }
      if (url.includes("/api/ai/usage")) {
        return json({ ok: true, days: [] });
      }
      if (url.includes("/api/mind/embed-stats")) {
        return json({
          ok: true,
          stats: { total_nodes: 24, embedded_nodes: 24, model: "builtin-hash", backend: "builtin-hash", dim: 256 },
        });
      }
      if (url.includes("/api/mind/stats")) {
        return json({ ok: true, stats: { nodes: 24, edges: 11, pendingProposals } });
      }
      if (url.includes("/api/mind/distill")) {
        distillCalls += 1;
        const created = pendingProposals === 0 ? 2 : 0;
        pendingProposals += created;
        return json({
          ok: true,
          sessionsScanned: 3,
          proposalsCreated: created,
          pendingTotal: pendingProposals,
        });
      }
      if (url.includes("/api/mind/policies/reflect")) {
        reflectCalls += 1;
        policies = [
          {
            id: "abc123456789-late_first_edit",
            scope: "workspace",
            workspace: "abc123456789",
            trigger: "late_first_edit",
            rule: "调研达 20 轮先列修改清单并落盘首块代码",
            state: "shadow",
            evidenceCount: 3,
          },
          ...policies,
        ];
        return json({ ok: true, recordsScanned: 4, policies });
      }
      if (url.includes("/api/mind/policies/review")) {
        const patch = JSON.parse(String(init?.body ?? "{}")) as {
          id?: string;
          action?: string;
        };
        policies = policies.map((policy) =>
          policy.id === patch.id
            ? { ...policy, state: patch.action === "approve" ? "active" : "rolled_back" }
            : policy,
        );
        return json({ ok: true, action: patch.action ?? "", policies });
      }
      if (url.includes("/api/mind/policies")) {
        return json({ ok: true, policies });
      }
      if (url.includes("/api/mind/proposals")) {        return json({
          ok: true,
          proposals: {
            ok: true,
            proposals:
              pendingProposals > 0
                ? [{ id: "prop:ep:distilled", title: "提炼出的建议", status: "pending" }]
                : [],
          },
        });
      }
      if (url.includes("/api/ai/chat-settings")) {
        const patch = JSON.parse(String(init?.body ?? "{}")) as { selfEvolve?: boolean };
        if (typeof patch.selfEvolve === "boolean") {
          chatSelfEvolve = patch.selfEvolve;
        }
        return json({ ok: true });
      }
      if (url.includes("/api/chat/history")) {
        return json({ ok: true, sessions: [] });
      }
      if (url.includes("/api/core/workspace")) {
        return json({ ok: true, path: "D:/ws" });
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

describe("Batch 3B embedded AI settings", () => {
  it("opens inside the chat window, saves a model into the list and composer, then returns", async () => {
    render(<WindowRouter kind="chat" />);
    const settingsButton = await screen.findByRole("button", { name: "AI 设置" });
    fireEvent.click(settingsButton);

    const dialog = await screen.findByRole("dialog", { name: "AI 设置" });
    expect(dialog).toBeTruthy();
    expect(screen.getByRole("button", { name: "返回" })).toBeTruthy();
    expect(await within(dialog).findByText("Lunac Pro")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "+ 新增模型" }));
    const modal = await screen.findByRole("dialog", { name: "新增模型" });
    const providerOptions = Array.from(
      modal.querySelectorAll("#lunac-model-provider-options option"),
    ).map((option) => (option as HTMLOptionElement).value);
    expect(providerOptions).toContain("openai");
    expect(providerOptions).toContain("deepseek");
    expect(providerOptions).toContain("ollama");

    fireEvent.click(screen.getByRole("button", { name: /命令导入/ }));
    fireEvent.change(screen.getByLabelText("命令导入内容"), {
      target: {
        value:
          'curl https://api.deepseek.com/v1/chat/completions -H "Authorization: Bearer sk-new" -d \'{"model":"deepseek-chat"}\'',
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "解析导入" }));
    expect((screen.getByLabelText("提供商") as HTMLInputElement).value).toBe("deepseek");
    expect((screen.getByLabelText("接口地址") as HTMLInputElement).value).toBe(
      "https://api.deepseek.com/v1",
    );

    fireEvent.click(screen.getByRole("button", { name: "连通测试" }));
    expect(await screen.findByText("成功 · 142 ms")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("模型名称"), { target: { value: "DeepSeek Chat" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "保存" }));
      await Promise.resolve();
      await Promise.resolve();
    });

    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "新增模型" })).toBeNull(),
    );
    expect(within(dialog).getByText("DeepSeek Chat")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "返回" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "AI 设置" })).toBeNull(),
    );
    // Pass 1: one pill carries `model · effort`, so the label spells out both.
    const modelPill = screen.getByRole("button", { name: "模型 DeepSeek Chat · 思考 中" });
    expect(modelPill.textContent).toBe("DeepSeek Chat·思考 中");
  });

  it("returns with Escape without losing the conversation draft", async () => {
    render(<WindowRouter kind="chat" />);
    const message = await screen.findByLabelText("消息");
    message.textContent = "保留这段对话";
    fireEvent.input(message);
    fireEvent.click(await screen.findByRole("button", { name: "AI 设置" }));
    await screen.findByRole("dialog", { name: "AI 设置" });
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "AI 设置" })).toBeNull(),
    );
    expect(screen.getByLabelText("消息").textContent).toBe("保留这段对话");
  });

  it("renders all five tabs with clean section bars and no boxed category cards", async () => {
    render(<WindowRouter kind="chat" />);
    fireEvent.click(await screen.findByRole("button", { name: "AI 设置" }));
    const dialog = await screen.findByRole("dialog", { name: "AI 设置" });
    const settings = within(dialog);

    expect(screen.getByText("保存到 config/ai.json ; 点一行切换当前模型，下一回合生效。")).toBeTruthy();

    // 导航精简为 5 项：模型 / 技能与工具 / 人格 / 用量与成本 / 认知与演进。
    expect(settings.queryByRole("button", { name: "工具" })).toBeNull();
    expect(settings.queryByRole("button", { name: "能力与技能" })).toBeNull();

    // 「能力 / 能力包」那层冗余壳已收口，导航项直接叫「技能与工具」。
    expect(settings.queryByRole("button", { name: "能力" })).toBeNull();
    fireEvent.click(settings.getByRole("button", { name: "技能与工具" }));
    expect(screen.queryByText(/CapabilityPack/)).toBeNull();
    expect(screen.queryByRole("tab", { name: "能力" })).toBeNull();
    expect(screen.getByRole("tab", { name: "技能" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "工具与 MCP" })).toBeTruthy();
    expect(document.querySelector(".lunac-settings-section")).toBeNull();

    fireEvent.click(settings.getByRole("button", { name: "人格" }));
    expect(screen.getByText("共 1 个人格")).toBeTruthy();

    fireEvent.click(settings.getByRole("button", { name: "用量与成本" }));
    expect(screen.getByText("0 个模型")).toBeTruthy();
    expect(settings.getByRole("button", { name: "近 7 天" })).toBeTruthy();

    fireEvent.click(settings.getByRole("button", { name: "认知与演进" }));
    // Batch 11：认知页收敛成「自我演进路线图」，向量参数收进折叠诊断层。
    expect(screen.getByText("自我演进")).toBeTruthy();
    expect(settings.getByRole("button", { name: "立即提炼" })).toBeTruthy();
    expect(screen.getByTestId("roadmap-diag-btn")).toBeTruthy();
    fireEvent.click(screen.getByTestId("roadmap-diag-btn"));
    expect(screen.getByTestId("roadmap-diag-btn").getAttribute("aria-expanded")).toBe("true");
  });

  it("folds tools and skills into two sub-tabs with external SKILL.md and MCP entry", async () => {
    render(<WindowRouter kind="chat" />);
    fireEvent.click(await screen.findByRole("button", { name: "AI 设置" }));
    const dialog = await screen.findByRole("dialog", { name: "AI 设置" });
    fireEvent.click(within(dialog).getByRole("button", { name: "技能与工具" }));

    // 默认就落在技能子页签：内置技能 + 外部标准技能导入入口。
    expect(screen.getByRole("tab", { name: "技能" }).getAttribute("aria-selected")).toBe("true");
    expect(screen.getByText("外部标准技能（SKILL.md / .mdc）")).toBeTruthy();
    expect(screen.getByRole("button", { name: "导入 / 关联外部技能" })).toBeTruthy();
    expect(screen.getByText("D:/Lunac/extensions")).toBeTruthy();

    // 工具与 MCP 子页签：内置工具按黑名单保存 + 外置 MCP 服务器粘贴入口。
    fireEvent.click(screen.getByRole("tab", { name: "工具与 MCP" }));
    expect(screen.getByText("内置工具与权限")).toBeTruthy();
    expect(screen.getByText("关掉一个工具就是把它加进黑名单：请求里不再出现（缓存不易失效）。「保存并生效」之后 AI 才看到新清单。")).toBeTruthy();
    expect(screen.getByText("外置工具 / MCP 服务器")).toBeTruthy();
    expect(screen.getByLabelText("mcpServers JSON")).toBeTruthy();
  });

  it("distills recent sessions from the mind pane and refreshes proposals and stats", async () => {
    pendingProposals = 0;
    render(<WindowRouter kind="chat" />);
    fireEvent.click(await screen.findByRole("button", { name: "AI 设置" }));
    const dialog = await screen.findByRole("dialog", { name: "AI 设置" });
    fireEvent.click(within(dialog).getByRole("button", { name: "认知与演进" }));
    await screen.findByText("自我演进");

    const button = await screen.findByTestId("mind-distill-btn");
    expect(button.textContent).toBe("立即提炼");
    await act(async () => {
      fireEvent.click(button);
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(distillCalls).toBe(1);
    expect(await screen.findByText("已扫描 3 个会话，新增 2 条建议")).toBeTruthy();
    // 提炼完成后刷新了提案列表：新建议作为路线图节点出现（待审计数为 2）。
    expect(await screen.findByText("提炼出的建议")).toBeTruthy();
    expect(screen.getByTestId("roadmap-count-pending").textContent).toContain("1");
  });

  it("silently distills once when self-evolution is switched on with zero pending proposals", async () => {
    pendingProposals = 0;
    render(<WindowRouter kind="chat" />);
    fireEvent.click(await screen.findByRole("button", { name: "AI 设置" }));
    const dialog = await screen.findByRole("dialog", { name: "AI 设置" });
    fireEvent.click(within(dialog).getByRole("button", { name: "认知与演进" }));
    // Batch 11 的总开关整合了原来的「自举演进」开关。
    const toggle = await screen.findByRole("checkbox", { name: "自我演进总开关" });
    expect(distillCalls).toBe(0);

    await act(async () => {
      fireEvent.click(toggle);
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(chatSelfEvolve).toBe(true);
    await waitFor(() => expect(distillCalls).toBe(1));
    await waitFor(() =>
      expect(screen.getByTestId("roadmap-count-pending").textContent).toContain("1"),
    );
  });

  it("reflects learned policies from telemetry and applies human approve / rollback", async () => {
    render(<WindowRouter kind="chat" />);
    fireEvent.click(await screen.findByRole("button", { name: "AI 设置" }));
    const dialog = await screen.findByRole("dialog", { name: "AI 设置" });
    fireEvent.click(within(dialog).getByRole("button", { name: "认知与演进" }));
    await screen.findByText("自我演进");
    // 收在诊断层里的策略列表要先展开。
    fireEvent.click(screen.getByTestId("roadmap-diag-btn"));

    const reflect = await screen.findByTestId("mind-reflect-policies-btn");
    expect(reflect.textContent).toBe("从遥测反思");
    await act(async () => {
      fireEvent.click(reflect);
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(reflectCalls).toBe(1);
    expect(await screen.findByText("已提炼 1 条策略")).toBeTruthy();
    expect(await screen.findByText("调研达 20 轮先列修改清单并落盘首块代码")).toBeTruthy();
    expect(await screen.findByText("候选")).toBeTruthy();
    expect(await screen.findByText("工作区 abc123")).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByTestId("mind-policy-approve-abc123456789-late_first_edit"));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(await screen.findByText("生效中")).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByTestId("mind-policy-rollback-abc123456789-late_first_edit"));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(
      await screen.findByText("已回滚", { selector: ".lunac-mind-policy-item__badge" }),
    ).toBeTruthy();
  });
});
