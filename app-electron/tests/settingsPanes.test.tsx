// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { AppearancePane } from "../src/renderer/windows/settings/AppearancePane";
import { AiSettingsWindow } from "../src/renderer/windows/settings/AiSettingsWindow";
import { CapabilitiesPane } from "../src/renderer/windows/settings/CapabilitiesPane";
import { MindGraphPane } from "../src/renderer/windows/settings/MindGraphPane";
import { ModelsPane } from "../src/renderer/windows/settings/ModelsPane";
import { PersonasPane } from "../src/renderer/windows/settings/PersonasPane";
import { SettingsWindow } from "../src/renderer/windows/settings/SettingsWindow";
import { SkillsPacksPane } from "../src/renderer/windows/settings/SkillsPacksPane";
import { ToolsMcpPane } from "../src/renderer/windows/settings/ToolsMcpPane";
import { UsageCostPane } from "../src/renderer/windows/settings/UsageCostPane";

afterEach(cleanup);

describe("AppearancePane", () => {
  it("guards low-contrast colors and renders the immersive scene preview", () => {
    const onChange = vi.fn();
    render(<AppearancePane initialOverrides={{ text: "#333333" }} onChange={onChange} />);
    expect(screen.getByTestId("contrast-guard-note").textContent).toContain("text");
    const preview = screen.getByTestId("appearance-preview");
    expect(preview.textContent).toContain("搜索应用、文件与插件");

    fireEvent.blur(screen.getByLabelText("主色色值"), { target: { value: "#3a7bd5" } });
    expect(onChange).toHaveBeenCalled();
    const [, adjusted] = onChange.mock.calls.at(-1)!;
    expect(adjusted).toContain("accent");
  });

  it("picks and clears the background image, then resets the theme", () => {
    const onReset = vi.fn();
    const { rerender } = render(
      <AppearancePane backgroundImage="data:image/png;base64,AA" onReset={onReset} />,
    );
    expect(screen.getByTestId("appearance-background")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "选择图片" }));
    fireEvent.click(screen.getByRole("button", { name: "清除" }));
    expect(screen.queryByTestId("appearance-background")).toBeNull();

    expect(screen.queryByTestId("appearance-open-theme-editor")).toBeNull();
    rerender(<AppearancePane onReset={onReset} />);
    expect(screen.getByTestId("appearance-preview")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "恢复默认主题" }));
    expect(onReset).toHaveBeenCalledTimes(1);
  });
});

describe("ModelsPane", () => {
  it("opens a standalone modal, applies provider presets and renders the saved row immediately", async () => {
    const onAdd = vi.fn();
    render(
      <ModelsPane
        models={[{ id: "m1", name: "Fast", provider: "openai", model: "gpt-fast" }]}
        activeModelId="m1"
        onAdd={onAdd}
      />,
    );
    expect(screen.getByText("当前")).toBeTruthy();
    expect(screen.queryByRole("dialog")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "+ 新增模型" }));
    const dialog = screen.getByRole("dialog", { name: "新增模型" });
    expect(dialog).toBeTruthy();

    fireEvent.change(screen.getByLabelText("提供商"), { target: { value: "deepseek" } });
    expect((screen.getByLabelText("接口地址") as HTMLInputElement).value).toBe(
      "https://api.deepseek.com/v1",
    );
    fireEvent.change(screen.getByLabelText("模型名称"), { target: { value: "New" } });
    fireEvent.change(screen.getByLabelText("模型 ID"), { target: { value: "deepseek-chat" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "保存" }));
      await Promise.resolve();
    });
    expect(onAdd).toHaveBeenCalled();
    expect(screen.getByText("New")).toBeTruthy();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("parses command imports and runs a real connectivity test", async () => {
    const onTest = vi.fn().mockResolvedValue({ ok: true, latencyMs: 142, category: "ok" });
    render(<ModelsPane models={[]} onTest={onTest} />);
    fireEvent.click(screen.getByRole("button", { name: "+ 新增模型" }));

    fireEvent.click(screen.getByRole("button", { name: /命令导入/ }));
    fireEvent.change(screen.getByLabelText("命令导入内容"), {
      target: {
        value:
          'curl https://api.deepseek.com/v1/chat/completions -H "Authorization: Bearer sk-test" -d \'{"model":"deepseek-chat"}\'',
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "解析导入" }));
    expect((screen.getByLabelText("提供商") as HTMLInputElement).value).toBe("deepseek");
    expect((screen.getByLabelText("模型 ID") as HTMLInputElement).value).toBe("deepseek-chat");
    expect((screen.getByLabelText("API 密钥") as HTMLInputElement).value).toBe("sk-test");

    fireEvent.click(screen.getByRole("button", { name: "连通测试" }));
    expect(await screen.findByText("成功 · 142 ms")).toBeTruthy();
    expect(onTest).toHaveBeenCalledTimes(1);
  });

  it("badges each model row with the role it currently serves in tiered routing", async () => {
    vi.stubGlobal("WebSocket", undefined);
    window.lunac = {
      getDaemon: vi.fn(async () => ({ port: 41234, token: "token", pid: 1 })),
      platform: "win32",
      windowKind: "chat",
    } as unknown as typeof window.lunac;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url.includes("/api/ai/models")) {
          return new Response(
            JSON.stringify({
              ok: true,
              routing: {
                tiers: { deep: "m1", balanced: "m2" },
                fallbackChain: ["m2"],
                budget: {},
              },
              routingConfigured: true,
              routingPath: "D:/Lunac/config/ai/routing.json",
              models: { savedModels: [], activeModelId: "m1" },
            }),
            { status: 200, headers: { "Content-Type": "application/json" } },
          );
        }
        return new Response(JSON.stringify({ ok: true }), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      }) as unknown as typeof fetch,
    );

    try {
      render(
        <ModelsPane
          models={[
            { id: "m1", name: "Fast", provider: "openai", model: "gpt-fast" },
            { id: "m2", name: "Pro", provider: "anthropic", model: "claude" },
          ]}
          activeModelId="m1"
        />,
      );

      // 规划槽 = m1、力工槽 = m2、容灾链里 m2 还是备胎；`fast` 空 = 跟随当前模型（m1）。
      const rows = Array.from(document.querySelectorAll(".lunac-model-row"));
      expect(rows.length).toBe(2);
      const rolesOf = (index: number) =>
        Array.from(
          rows[index].querySelectorAll(".lunac-model-row__roles .lunac-settings-badge"),
        ).map((node) => node.textContent);
      await waitFor(() => expect(rolesOf(0)).toEqual(["规划", "杂活"]));
      expect(rolesOf(1)).toEqual(["力工", "备胎"]);
    } finally {
      delete window.lunac;
      vi.unstubAllGlobals();
    }
  });

  it("edits and deletes rows", async () => {
    const onUpdate = vi.fn();
    const onDelete = vi.fn();
    render(
      <ModelsPane
        models={[
          { id: "m1", name: "Fast", provider: "openai", model: "gpt-fast" },
          { id: "m2", name: "Pro", provider: "anthropic", model: "claude" },
        ]}
        activeModelId="m1"
        onUpdate={onUpdate}
        onDelete={onDelete}
      />,
    );
    fireEvent.click(screen.getAllByRole("button", { name: "编辑" })[0]);
    fireEvent.change(screen.getByLabelText("模型名称"), { target: { value: "Fast 2" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "保存" }));
      await Promise.resolve();
    });
    expect(onUpdate).toHaveBeenCalled();
    expect(screen.getByText("Fast 2")).toBeTruthy();

    fireEvent.click(screen.getAllByRole("button", { name: "删除" })[0]);
    expect(onDelete).toHaveBeenCalled();
  });
});

describe("ToolsMcpPane", () => {
  it("renders open rows with pill toggles and saves the blacklist when dirty", async () => {
    const onSave = vi.fn().mockResolvedValue(undefined);
    render(
      <ToolsMcpPane
        tools={[
          { id: "Read", name: "Read", enabled: true },
          { id: "Write", name: "Write", enabled: true },
        ]}
        onSave={onSave}
      />,
    );
    expect(screen.getByText("内置工具与权限")).toBeTruthy();
    expect(screen.getByText("2 个")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("Write"));
    const save = screen.getByRole("button", { name: "保存并生效" });
    await act(async () => {
      fireEvent.click(save);
      await Promise.resolve();
    });
    expect(onSave).toHaveBeenCalledWith([
      { id: "Read", name: "Read", enabled: true },
      { id: "Write", name: "Write", enabled: false },
    ]);
  });
});

describe("SkillsPacksPane", () => {
  it("installs a pack from a directory, reads a skill and deletes user skills", async () => {
    const onPackInstall = vi.fn().mockResolvedValue(undefined);
    const onSkillRead = vi.fn().mockResolvedValue("---\nname: review\n---\nbody");
    const onSkillDelete = vi.fn().mockResolvedValue(undefined);
    render(
      <SkillsPacksPane
        packs={[{ id: "p1", name: "Core Pack", abi: 3, version: "1.0.0" }]}
        skills={[
          { key: "code-review", name: "code-review", description: "审查", builtin: true },
        ]}
        extensionsDir="D:/Lunac/extensions"
        onPackInstall={onPackInstall}
        onSkillRead={onSkillRead}
        onSkillDelete={onSkillDelete}
      />,
    );
    expect(screen.getByText("abi: 3")).toBeTruthy();
    expect(screen.getByText("D:/Lunac/extensions")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("能力包目录"), { target: { value: "D:/packs/my-pack" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "安装本地能力包" }));
      await Promise.resolve();
    });
    expect(onPackInstall).toHaveBeenCalledWith("D:/packs/my-pack");

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "查看" }));
      await Promise.resolve();
    });
    expect(onSkillRead).toHaveBeenCalledWith("code-review");
    expect(await screen.findByRole("dialog", { name: "技能 code-review" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "关闭技能查看" }));
    fireEvent.click(screen.getByRole("button", { name: "删除" }));
    expect(onSkillDelete).toHaveBeenCalledWith("code-review");
  });

  it("registers and removes external standard skills without rewriting them", async () => {
    const onExternalSkillAdd = vi.fn().mockResolvedValue(undefined);
    const onExternalSkillDelete = vi.fn().mockResolvedValue(undefined);
    render(
      <SkillsPacksPane
        packs={[]}
        skills={[]}
        externalSkills={[
          {
            path: "D:/repo/.cursor/rules/style.mdc",
            kind: "cursor-mdc",
            exists: true,
            name: "style",
            description: "代码风格",
          },
        ]}
        onExternalSkillAdd={onExternalSkillAdd}
        onExternalSkillDelete={onExternalSkillDelete}
      />,
    );
    expect(screen.getByText("外部标准技能（SKILL.md / .mdc）")).toBeTruthy();
    expect(screen.getByText(".mdc")).toBeTruthy();
    expect(screen.getByText("D:/repo/.cursor/rules/style.mdc")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("外部技能路径"), {
      target: { value: "D:/repo/.claude/skills/review/SKILL.md" },
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "导入 / 关联外部技能" }));
      await Promise.resolve();
    });
    expect(onExternalSkillAdd).toHaveBeenCalledWith("D:/repo/.claude/skills/review/SKILL.md");
    expect(await screen.findByText("外部技能已关联")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "移除" }));
    expect(onExternalSkillDelete).toHaveBeenCalledWith("D:/repo/.cursor/rules/style.mdc");
  });
});

describe("PersonasPane", () => {
  it("shows scope badges, opens the persona dialog and keeps the last-preset guard", async () => {
    const onSave = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(
      <PersonasPane
        personas={[
          { id: "a", name: "Alpha", scope: "ai", prompt: "hello" },
          { id: "b", name: "Beta", scope: "pet", prompt: "" },
          { id: "c", name: "Common", scope: "both", prompt: "" },
        ]}
        activeAiId="a"
        activePetId="b"
        onSave={onSave}
      />,
    );
    expect(screen.getAllByText("AI").length).toBeGreaterThan(0);
    expect(screen.getAllByText("桌宠").length).toBeGreaterThan(0);
    expect(screen.getAllByText("通用").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "+ 新增人格" }));
    expect(screen.getByRole("dialog", { name: "新增人格" })).toBeTruthy();
    fireEvent.change(screen.getByLabelText("人格提示词"), { target: { value: "abcde" } });
    expect(screen.getByText("5 / 8000")).toBeTruthy();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "保存" }));
      await Promise.resolve();
    });
    expect(onSave).toHaveBeenCalled();

    rerender(<PersonasPane personas={[{ id: "only", name: "Only", scope: "ai", prompt: "" }]} />);
    expect(
      (screen.getByRole("button", { name: "删除人格 Only" }) as HTMLButtonElement).disabled,
    ).toBe(true);
  });
});

describe("UsageCostPane", () => {
  it("renders the four KPI cards, the breakdown table and pricing actions", async () => {
    const update = vi.fn().mockResolvedValue(undefined);
    const openPricing = vi.fn();
    render(
      <UsageCostPane
        days={[
          {
            date: "2026-12-01",
            requests: 3,
            input: 100,
            output: 200,
            cacheRead: 300,
            models: [
              {
                model: "deepseek-v4.1-flash",
                requests: 3,
                input: 100,
                output: 200,
                cacheRead: 300,
              },
            ],
          },
        ]}
        pricing={{
          path: "D:/Lunac/config/pricing.json",
          text: JSON.stringify({
            models: {
              "deepseek-v4.1-flash": { input: 1, cache_read: 0.02, cache_write: 0, output: 4 },
            },
          }),
        }}
        onUpdatePricing={update}
        onOpenPricing={openPricing}
      />,
    );
    for (const label of ["缓存命中率", "请求次数", "总输出", "估算成本"]) {
      expect(screen.getByRole("region", { name: label })).toBeTruthy();
    }
    expect(screen.getByText("1 个模型")).toBeTruthy();
    // Uses the days prop as-is: the model filter is host-owned, so the custom
    // listbox only reports the host-visible value.
    fireEvent.click(screen.getByRole("button", { name: "模型筛选" }));
    const filterList = screen.getByRole("listbox", { name: "模型筛选" });
    expect(filterList).toBeTruthy();
    fireEvent.click(screen.getByRole("option", { name: "全部模型" }));
    expect(screen.queryByRole("listbox", { name: "模型筛选" })).toBeNull();
    expect(screen.getByRole("table")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "今天" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "更新价格" }));
      await Promise.resolve();
    });
    expect(update).toHaveBeenCalledTimes(1);

    // 跟随式小弹窗：顶栏 + 三个阶段 + 价格明细表。
    const pop = screen.getByRole("dialog", { name: "更新模型价格" });
    expect(within(pop).getByText("扫描已配置模型")).toBeTruthy();
    expect(within(pop).getByText("静默子 Agent 联网核对官方定价")).toBeTruthy();
    expect(within(pop).getByText("写入 pricing.json")).toBeTruthy();
    expect(within(pop).getByText("deepseek-v4.1-flash")).toBeTruthy();

    // 关闭后弹窗消失，但后台更新依然跑完且明细保留。
    fireEvent.click(within(pop).getByRole("button", { name: "关闭更新面板" }));
    expect(screen.queryByRole("dialog", { name: "更新模型价格" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "更新价格" }));
    expect(screen.getByRole("dialog", { name: "更新模型价格" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "打开 pricing.json" }));
    expect(openPricing).toHaveBeenCalledTimes(1);
  });
});

describe("MindGraphPane", () => {
  it("renders stats, filters proposals, approves/rejects and persists both toggles", async () => {
    const onApprove = vi.fn();
    const onReject = vi.fn();
    const onReindex = vi.fn().mockResolvedValue(undefined);
    const onStatus = vi.fn();
    const onBootstrap = vi.fn();
    const onAutoPopup = vi.fn();
    render(
      <MindGraphPane
        stats={{ nodes: 24, edges: 11, pendingProposals: 2 }}
        embedding={{ total_nodes: 24, embedded_nodes: 24, model: "builtin-hash", backend: "builtin-hash", dim: 256 }}
        proposals={[
          {
            id: "p1",
            title: "Proposal one",
            kind: "semantic",
            scope: "global",
            surprise: 0.85,
            targetPath: "mind://a",
            beforeText: "旧规则",
            afterText: "新规则",
          },
          { id: "p2", title: "Proposal two" },
        ]}
        onApprove={onApprove}
        onReject={onReject}
        onReindex={onReindex}
        onProposalStatusChange={onStatus}
        onToggleSelfBootstrap={onBootstrap}
        onToggleAutoPopup={onAutoPopup}
      />,
    );
    expect(screen.getByText("24")).toBeTruthy();
    expect(screen.getByText("100%")).toBeTruthy();
    expect(screen.getByText(/模型 builtin-hash/)).toBeTruthy();
    const bootstrap = screen.getByRole("checkbox", { name: "自举演进" }) as HTMLInputElement;
    expect(bootstrap.checked).toBe(false);

    fireEvent.click(screen.getAllByRole("button", { name: "批准" })[0]);
    expect(onApprove).toHaveBeenCalledWith("p1");
    fireEvent.click(screen.getAllByRole("button", { name: "拒绝" })[0]);
    expect(onReject).toHaveBeenCalledWith("p2");

    fireEvent.click(screen.getByRole("button", { name: "已批准" }));
    expect(onStatus).toHaveBeenCalledWith("approved");

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "重建向量索引" }));
      await Promise.resolve();
    });
    expect(onReindex).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("向量索引已重建")).toBeTruthy();

    fireEvent.click(bootstrap);
    expect(onBootstrap).toHaveBeenCalledWith(true);
    fireEvent.click(screen.getByRole("checkbox", { name: "自动弹出通知浮窗" }));
    expect(onAutoPopup).toHaveBeenCalledWith(false);
  });

  it("distills proposals from recent sessions with a busy state and a result note", async () => {
    let release: (value: { sessionsScanned: number; proposalsCreated: number; pendingTotal: number }) => void =
      () => undefined;
    const onDistill = vi.fn(
      () =>
        new Promise<{ sessionsScanned: number; proposalsCreated: number; pendingTotal: number }>(
          (resolve) => {
            release = resolve;
          },
        ),
    );
    render(<MindGraphPane stats={{ nodes: 3, edges: 1, pendingProposals: 0 }} onDistill={onDistill} />);

    const button = screen.getByTestId("mind-distill-btn") as HTMLButtonElement;
    expect(button.textContent).toBe("从近期会话提炼建议");
    expect(button.disabled).toBe(false);

    fireEvent.click(button);
    // 提炼中：文案变「提炼中...」且按钮禁用防连点。
    expect(button.disabled).toBe(true);
    expect(button.textContent).toBe("提炼中...");
    fireEvent.click(button);
    expect(onDistill).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("提炼中...")).toBeTruthy();

    await act(async () => {
      release({ sessionsScanned: 4, proposalsCreated: 2, pendingTotal: 2 });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(onDistill).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("已扫描 4 个会话，新增 2 条建议")).toBeTruthy();
    expect(button.disabled).toBe(false);
    expect(button.textContent).toBe("从近期会话提炼建议");
  });

  it("reports that recent sessions hold no new suggestion", async () => {
    const onDistill = vi
      .fn()
      .mockResolvedValue({ sessionsScanned: 0, proposalsCreated: 0, pendingTotal: 0 });
    render(<MindGraphPane stats={{ nodes: 3, edges: 1, pendingProposals: 0 }} onDistill={onDistill} />);

    await act(async () => {
      fireEvent.click(screen.getByTestId("mind-distill-btn"));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(onDistill).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("近期会话暂无新建议")).toBeTruthy();
  });

  it("本地源码自更新：未检测到源码仓库时如实提示，不外泄无关控件", async () => {
    const getSelfUpdateStatus = vi.fn().mockResolvedValue({
      found: false,
      sourceDir: null,
      currentVersion: "2.0.0",
      sourceCommit: null,
      dirty: false,
      hasUpdate: false,
      tiers: { renderer: false, daemon: false, main: false },
      summary: "no-source",
      running: false,
      phase: "idle",
      logTail: [],
      lastError: null,
      lastDeployedCommit: null,
      lastDeployedAt: null,
      changedFiles: [],
    });
    vi.stubGlobal("lunac", { getSelfUpdateStatus });
    render(<MindGraphPane stats={{ nodes: 0, edges: 0, pendingProposals: 0 }} />);
    expect(await screen.findByText("未检测到本地源码仓库，可手动指定或忽略。")).toBeTruthy();
    expect(getSelfUpdateStatus).toHaveBeenCalledTimes(1);
    expect((screen.getByTestId("self-update-run-btn") as HTMLButtonElement).disabled).toBe(true);
    vi.unstubAllGlobals();
  });

  it("本地源码自更新：展示提交 / 层级徽章并支持一键编译热更新", async () => {
    const snapshot = {
      found: true,
      sourceDir: "D:\\cc\\lunac-master",
      currentVersion: "2.0.0",
      sourceCommit: "abc1234",
      dirty: false,
      hasUpdate: true,
      tiers: { renderer: true, daemon: true, main: false },
      summary: "commit=abc1234 tiers=renderer+daemon update=yes",
      running: false,
      phase: "idle",
      logTail: ["[hot-deploy] 前端 -> v20260101-000000"],
      lastError: null,
      lastDeployedCommit: null,
      lastDeployedAt: null,
      changedFiles: ["app-electron/src/renderer/App.tsx"],
    };
    const triggerSelfHotUpdate = vi.fn().mockResolvedValue({
      ok: true,
      needsRestartForMain: false,
      tiers: snapshot.tiers,
      snapshot: { ...snapshot, hasUpdate: false, running: false, phase: "done" },
      lastError: null,
    });
    vi.stubGlobal("lunac", {
      getSelfUpdateStatus: vi.fn().mockResolvedValue(snapshot),
      setSelfUpdateSourceDir: vi.fn().mockResolvedValue(snapshot),
      triggerSelfHotUpdate,
    });
    render(<MindGraphPane stats={{ nodes: 0, edges: 0, pendingProposals: 0 }} />);
    expect(await screen.findByText(/源码提交/)).toBeTruthy();
    expect(screen.getByText("前端热切")).toBeTruthy();
    expect(screen.getByText("后端热换")).toBeTruthy();
    expect(screen.getByText(/v20260101-000000/)).toBeTruthy();

    const runButton = screen.getByTestId("self-update-run-btn") as HTMLButtonElement;
    expect(runButton.disabled).toBe(false);
    await act(async () => {
      fireEvent.click(runButton);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(triggerSelfHotUpdate).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("已推送，空闲时自动生效")).toBeTruthy();
    vi.unstubAllGlobals();
  });

  it("自学习行为策略：徽章 / 规则文本 / 从遥测反思 + 启用与回滚", async () => {
    const onReflectPolicies = vi.fn().mockResolvedValue([
      {
        id: "abc123456789-late_first_edit",
        scope: "workspace",
        workspace: "abc123456789",
        trigger: "late_first_edit",
        rule: "调研达 20 轮先列修改清单并落盘首块代码",
        state: "shadow",
        evidenceCount: 4,
      },
    ]);
    const onReviewPolicy = vi.fn().mockResolvedValue(undefined);
    render(
      <MindGraphPane
        stats={{ nodes: 0, edges: 0, pendingProposals: 0 }}
        policies={[
          {
            id: "abc123456789-late_first_edit",
            scope: "workspace",
            workspace: "abc123456789",
            rule: "调研达 20 轮先列修改清单并落盘首块代码",
            state: "shadow",
            evidenceCount: 4,
          },
          {
            id: "g-tool_errors",
            scope: "global",
            rule: "修改前先确认命令语法与路径存在，避免重复报错重试",
            state: "active",
            evidenceCount: 9,
          },
          {
            id: "roll-frag",
            scope: "workspace",
            workspace: "abc123456789",
            rule: "同文件多处或跨文件修改强制使用 ApplyPatch 合批",
            state: "rolled_back",
            evidenceCount: 2,
          },
        ]}
        onReflectPolicies={onReflectPolicies}
        onReviewPolicy={onReviewPolicy}
      />,
    );

    // 三个状态徽章 + 作用域（工作区只露指纹前 6 位，不外泄绝对路径）。
    expect(screen.getByText("候选")).toBeTruthy();
    expect(screen.getByText("生效中")).toBeTruthy();
    expect(screen.getByText("已回滚")).toBeTruthy();
    expect(screen.getAllByText("工作区 abc123").length).toBe(2);
    expect(screen.getByText("全局")).toBeTruthy();
    expect(screen.getByText("调研达 20 轮先列修改清单并落盘首块代码")).toBeTruthy();
    expect(screen.getByText("证据 9")).toBeTruthy();

    // 生效中的不可再启用，已回滚的不可再回滚。
    expect((screen.getByTestId("mind-policy-approve-g-tool_errors") as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByTestId("mind-policy-rollback-roll-frag") as HTMLButtonElement).disabled).toBe(true);

    await act(async () => {
      fireEvent.click(screen.getByTestId("mind-policy-approve-abc123456789-late_first_edit"));
      await Promise.resolve();
    });
    expect(onReviewPolicy).toHaveBeenCalledWith("abc123456789-late_first_edit", "approve");
    expect(await screen.findByText("已启用")).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByTestId("mind-policy-rollback-g-tool_errors"));
      await Promise.resolve();
    });
    expect(onReviewPolicy).toHaveBeenCalledWith("g-tool_errors", "rollback");
    expect(await screen.findByText("已回滚", { selector: ".lunac-mind-status" })).toBeTruthy();

    const reflectButton = screen.getByTestId("mind-reflect-policies-btn") as HTMLButtonElement;
    expect(reflectButton.textContent).toBe("从遥测反思");
    await act(async () => {
      fireEvent.click(reflectButton);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(onReflectPolicies).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("已提炼 1 条策略")).toBeTruthy();
    expect(reflectButton.textContent).toBe("从遥测反思");
  });
});

describe("CapabilitiesPane", () => {
  it("labels each capability pack with its fused node count and composes a new ability", async () => {
    const onAbilitySave = vi.fn().mockResolvedValue(undefined);
    render(
      <CapabilitiesPane
        packs={[{ id: "p1", name: "Core Pack", abi: 3, version: "1.0.0", nodes: 12, edges: 7 }]}
        skills={[{ key: "code-review", name: "code-review", description: "审查", builtin: true }]}
        tools={[{ id: "Read", name: "Read", enabled: true }]}
        onAbilitySave={onAbilitySave}
      />,
    );

    // 能力 = 技能 + 工具 + 记忆的组合单元，卡片标出糅合的节点与关系数。
    expect(screen.getByText("糅合 12 个记忆节点 · 7 条关系")).toBeTruthy();
    expect(
      screen.getByText(
        "能力 = 技能 + 工具 + 记忆的组合单元：一张能力卡片就是一组能一起干活的技能、 工具与它自己的记忆命名空间。",
      ),
    ).toBeTruthy();

    fireEvent.change(screen.getByLabelText("能力名称"), { target: { value: "代码审查" } });
    fireEvent.click(screen.getByRole("checkbox", { name: "技能 code-review" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "工具 Read" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "记忆命名空间 skill" }));
    expect(screen.getByText("预览：技能 1 · 工具 1 · 记忆命名空间 1")).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "保存能力组合" }));
      await Promise.resolve();
    });
    expect(onAbilitySave).toHaveBeenCalledWith({
      name: "代码审查",
      description: "",
      skills: ["code-review"],
      tools: ["Read"],
      memoryNamespaces: ["skill"],
    });
    expect(await screen.findByText("能力组合已保存")).toBeTruthy();
  });

  it("links an external SKILL.md path without rewriting the original format", async () => {
    const onExternalSkillAdd = vi.fn().mockResolvedValue(undefined);
    render(
      <CapabilitiesPane
        skills={[]}
        packs={[]}
        externalSkills={[
          {
            path: "D:/repo/.cursor/rules/style.mdc",
            kind: "cursor-mdc",
            exists: true,
            name: "style",
            description: "代码风格",
          },
        ]}
        onExternalSkillAdd={onExternalSkillAdd}
      />,
      );
    fireEvent.click(screen.getByRole("tab", { name: "技能" }));

    expect(screen.getByText("外部标准技能（SKILL.md / .mdc）")).toBeTruthy();
    expect(screen.getByText(".mdc")).toBeTruthy();
    expect(screen.getByText("D:/repo/.cursor/rules/style.mdc")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("外部技能路径"), {
      target: { value: "D:/repo/.claude/skills/review/SKILL.md" },
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "导入 / 关联外部技能" }));
      await Promise.resolve();
    });
    expect(onExternalSkillAdd).toHaveBeenCalledWith(
      "D:/repo/.claude/skills/review/SKILL.md",
    );
    expect(await screen.findByText("外部技能已关联")).toBeTruthy();
  });

  it("pastes standard mcpServers JSON and toggles a registered server", async () => {
    const onMcpServersSave = vi.fn().mockResolvedValue(undefined);
    const onMcpToggle = vi.fn().mockResolvedValue(undefined);
    render(
      <CapabilitiesPane
        skills={[]}
        packs={[]}
        tools={[{ id: "Read", name: "Read", enabled: true }]}
        mcpServers={[
          { name: "local-docs", enabled: true, transport: "http", valid: true },
          {
            name: "cli-bridge",
            enabled: false,
            transport: "stdio",
            valid: false,
            reason: "stdio 服务器由 agent 从项目 .mcp.json 加载（需信任确认），这里只登记",
          },
        ]}
        onMcpServersSave={onMcpServersSave}
        onMcpToggle={onMcpToggle}
      />,
      );
    fireEvent.click(screen.getByRole("tab", { name: "工具与 MCP" }));

    // 上半区仍是内置工具开关列表。
    expect(screen.getByText("内置工具与权限")).toBeTruthy();
    // 下半区是外置 MCP 服务器。
    expect(screen.getByText("外置工具 / MCP 服务器")).toBeTruthy();
    expect(screen.getByText("Streamable HTTP")).toBeTruthy();
    expect(screen.getByText("未生效")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("mcpServers JSON"), {
      target: { value: '{"mcpServers":{"docs":{"url":"https://example.com/mcp"}}}' },
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "保存 MCP 服务器" }));
      await Promise.resolve();
    });
    expect(onMcpServersSave).toHaveBeenCalledWith(
      '{"mcpServers":{"docs":{"url":"https://example.com/mcp"}}}',
    );
    expect(await screen.findByText("MCP 服务器已保存")).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByRole("checkbox", { name: "启用 cli-bridge" }));
      await Promise.resolve();
    });
    expect(onMcpToggle).toHaveBeenCalledWith("cli-bridge", true);
  });
});

describe("Settings windows", () => {  it("navigates global settings categories without AI tab", () => {
    render(<SettingsWindow initialCategory="appearance" />);
    expect(screen.getByTestId("appearance-preview")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "AI" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "常规" }));
    expect(screen.getByRole("heading", { name: "常规" })).toBeTruthy();
  });

  it("switches all five AI panes and exposes the back affordance", () => {
    const onClose = vi.fn();
    render(
      <AiSettingsWindow
        onClose={onClose}
        modelsPane={{ models: [] }}
        capabilityPane={{ tools: [], skills: [], packs: [] }}
        personasPane={{ personas: [{ id: "p", name: "P", scope: "both", prompt: "" }] }}
        usagePane={{}}
        mindPane={{}}
      />,
    );
    expect(screen.getByText("还没有模型配置")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "能力" }));
    expect(screen.getByRole("region", { name: "能力" })).toBeTruthy();
    // 工具与能力技能合成一页的三个子页签。
    fireEvent.click(screen.getByRole("tab", { name: "工具与 MCP" }));
    expect(screen.getByText("内置工具与权限")).toBeTruthy();
    fireEvent.click(screen.getByRole("tab", { name: "技能" }));
    expect(screen.getByText("外部标准技能（SKILL.md / .mdc）")).toBeTruthy();
    fireEvent.click(screen.getByRole("tab", { name: "能力" }));
    expect(screen.getByText("CapabilityPack abi: 3")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "人格" }));
    expect(screen.getByRole("region", { name: "人格" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "用量与成本" }));
    expect(screen.getByRole("region", { name: "用量与成本" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "认知与演进" }));
    expect(screen.getByRole("region", { name: "认知与演进" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "返回" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("maps legacy tools/skills initial tabs onto the capability page sub-tabs", () => {
    const { unmount } = render(<AiSettingsWindow initialTab="tools" />);
    expect(screen.getByRole("region", { name: "能力" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "工具与 MCP" }).getAttribute("aria-selected")).toBe("true");
    unmount();

    render(<AiSettingsWindow initialTab="skills" />);
    expect(screen.getByRole("region", { name: "能力" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "技能" }).getAttribute("aria-selected")).toBe("true");
  });
});
