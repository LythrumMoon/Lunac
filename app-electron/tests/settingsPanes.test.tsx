// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { AppearancePane } from "../src/renderer/windows/settings/AppearancePane";
import { AiSettingsWindow } from "../src/renderer/windows/settings/AiSettingsWindow";
import { MindGraphPane } from "../src/renderer/windows/settings/MindGraphPane";
import { ModelsPane } from "../src/renderer/windows/settings/ModelsPane";
import { PersonasPane } from "../src/renderer/windows/settings/PersonasPane";
import { SettingsWindow } from "../src/renderer/windows/settings/SettingsWindow";
import { SkillsPacksPane } from "../src/renderer/windows/settings/SkillsPacksPane";
import { ToolsMcpPane } from "../src/renderer/windows/settings/ToolsMcpPane";
import { UsageCostPane } from "../src/renderer/windows/settings/UsageCostPane";

afterEach(cleanup);

describe("AppearancePane", () => {
  it("guards low-contrast colors and renders a live mini preview", () => {
    const onChange = vi.fn();
    render(<AppearancePane initialOverrides={{ text: "#333333" }} onChange={onChange} />);
    expect(screen.getByTestId("contrast-guard-note").textContent).toContain("text");
    const preview = screen.getByTestId("appearance-preview");
    expect(preview.textContent).toContain("正文内容");

    fireEvent.blur(screen.getByLabelText("主色色值"), { target: { value: "#3a7bd5" } });
    expect(onChange).toHaveBeenCalled();
    const [, adjusted] = onChange.mock.calls.at(-1)!;
    expect(adjusted).toContain("accent");
  });

  it("picks and clears the background image, then resets the theme", () => {
    const onPick = vi.fn();
    const onClear = vi.fn();
    const onReset = vi.fn();
    const { rerender } = render(
      <AppearancePane backgroundImage="data:image/png;base64,AA" onPickBackground={onPick} onClearBackground={onClear} onReset={onReset} />,
    );
    expect(screen.getByTestId("appearance-background")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "选择图片" }));
    expect(onPick).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "清除" }));
    expect(onClear).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("appearance-background")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "恢复默认主题" }));
    expect(onReset).toHaveBeenCalledTimes(1);
    rerender(<AppearancePane />);
    expect(screen.getByTestId("appearance-preview")).toBeTruthy();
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
    const agent = vi.fn().mockResolvedValue(undefined);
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
        onAgentPricing={agent}
        onOpenPricing={openPricing}
      />,
    );
    for (const label of ["缓存命中率", "请求次数", "总输出", "估算成本"]) {
      expect(screen.getByRole("region", { name: label })).toBeTruthy();
    }
    expect(screen.getByText("价格表已就绪 1 个模型")).toBeTruthy();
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
      fireEvent.click(screen.getByRole("button", { name: "更新价格（静默）" }));
      await Promise.resolve();
    });
    expect(update).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "更新价格（让 agent 抓官方定价页）" }));
    fireEvent.click(screen.getByRole("button", { name: "打开 pricing.json" }));
    expect(openPricing).toHaveBeenCalledTimes(1);
    expect(agent).toHaveBeenCalledTimes(1);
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
});

describe("Settings windows", () => {
  it("navigates global settings categories without AI tab", () => {
    render(<SettingsWindow initialCategory="appearance" />);
    expect(screen.getByTestId("appearance-preview")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "AI" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "常规" }));
    expect(screen.getByRole("heading", { name: "常规" })).toBeTruthy();
  });

  it("switches all six AI panes and exposes the back affordance", () => {
    const onClose = vi.fn();
    render(
      <AiSettingsWindow
        onClose={onClose}
        modelsPane={{ models: [] }}
        toolsPane={{ tools: [] }}
        skillsPane={{}}
        personasPane={{ personas: [{ id: "p", name: "P", scope: "both", prompt: "" }] }}
        usagePane={{}}
        mindPane={{}}
      />,
    );
    expect(screen.getByText("还没有模型配置")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "工具" }));
    expect(screen.getByRole("region", { name: "工具" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "能力与技能" }));
    expect(screen.getByRole("region", { name: "能力与技能" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "人格" }));
    expect(screen.getByRole("region", { name: "人格" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "用量与成本" }));
    expect(screen.getByRole("region", { name: "用量与成本" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "认知与演进" }));
    expect(screen.getByRole("region", { name: "认知与演进" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "返回" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
