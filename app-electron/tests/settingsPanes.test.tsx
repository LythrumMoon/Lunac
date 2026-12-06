// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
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
  it("adds, edits, activates and deletes models", () => {
    const onAdd = vi.fn();
    const onSetActive = vi.fn();
    const onUpdate = vi.fn();
    const onDelete = vi.fn();
    render(
      <ModelsPane
        models={[
          { id: "m1", name: "Fast", provider: "openai", model: "gpt-fast" },
          { id: "m2", name: "Pro", provider: "anthropic", model: "claude" },
        ]}
        activeModelId="m1"
        onAdd={onAdd}
        onSetActive={onSetActive}
        onUpdate={onUpdate}
        onDelete={onDelete}
      />,
    );
    expect(screen.getByText("当前")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "+ 新增模型" }));
    fireEvent.change(screen.getByLabelText("模型名称"), { target: { value: "New" } });
    fireEvent.change(screen.getByLabelText("模型 ID"), { target: { value: "new-model" } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(onAdd).toHaveBeenCalled();
    expect(screen.getByText("New")).toBeTruthy();

    const editButtons = screen.getAllByRole("button", { name: "编辑" });
    fireEvent.click(editButtons[0]);
    fireEvent.change(screen.getByLabelText("模型名称"), { target: { value: "Fast 2" } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(onUpdate).toHaveBeenCalled();
    expect(screen.getByText("Fast 2")).toBeTruthy();

    fireEvent.click(screen.getAllByRole("button", { name: "删除" })[0]);
    expect(onDelete).toHaveBeenCalled();
  });
});

describe("ToolsMcpPane", () => {
  it("collapses sections and edits tools, blacklist and MCP", () => {
    const onTools = vi.fn();
    const onBlacklist = vi.fn();
    const onMcp = vi.fn();
    render(
      <ToolsMcpPane
        tools={[{ id: "t1", name: "Read", enabled: true }]}
        blacklist={["rm"]}
        mcpServers={[{ id: "s1", name: "Files", url: "http://x", enabled: false }]}
        onToolsChange={onTools}
        onBlacklistChange={onBlacklist}
        onMcpChange={onMcp}
      />,
    );
    const toolsToggle = screen.getByRole("button", { name: /^- 工具 1$/ });
    fireEvent.click(toolsToggle);
    expect(toolsToggle.textContent).toContain("+");
    expect(screen.queryByLabelText("Read")).toBeNull();
    fireEvent.click(toolsToggle);
    fireEvent.click(screen.getByLabelText("Read"));
    expect(onTools).toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText("添加黑名单工具"), { target: { value: "curl" } });
    fireEvent.click(screen.getByRole("button", { name: "添加" }));
    expect(onBlacklist).toHaveBeenCalledWith(["rm", "curl"]);
    fireEvent.click(screen.getByRole("button", { name: "移除黑名单 rm" }));
    expect(onBlacklist).toHaveBeenLastCalledWith(["curl"]);

    fireEvent.click(screen.getByLabelText("Files"));
    expect(onMcp).toHaveBeenCalled();
  });
});

describe("SkillsPacksPane", () => {
  it("installs/uninstalls abi:3 packs and shows mounted receipts", () => {
    const onInstall = vi.fn();
    const onUninstall = vi.fn();
    render(
      <SkillsPacksPane
        packs={[{ id: "p1", name: "Core Pack", abi: 3, installed: false, nodes: 12, edges: 7 }]}
        skills={[{ id: "sk1", name: "Skill", installed: false }]}
        onPackInstall={onInstall}
        onPackUninstall={onUninstall}
      />,
    );
    expect(screen.getByText("abi: 3")).toBeTruthy();
    fireEvent.click(screen.getAllByRole("button", { name: "安装" })[0]);
    expect(onInstall).toHaveBeenCalledWith("p1");
    expect(screen.getByText("已挂载 12 节点 / 7 边 · abi 3")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "卸载" }));
    expect(onUninstall).toHaveBeenCalledWith("p1");
    expect(screen.getByText("已卸载 12 节点 / 7 边 · abi 3")).toBeTruthy();
  });
});

describe("PersonasPane", () => {
  it("shows scope badges, a live 8000 counter and the last-preset guard", () => {
    const onSave = vi.fn();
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
    fireEvent.change(screen.getByLabelText("人格提示词"), { target: { value: "abcde" } });
    expect(screen.getByText("5 / 8000")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(onSave).toHaveBeenCalled();

    rerender(<PersonasPane personas={[{ id: "only", name: "Only", scope: "ai", prompt: "" }]} />);
    expect(
      (screen.getByRole("button", { name: "删除人格 Only" }) as HTMLButtonElement).disabled,
    ).toBe(true);
  });
});

describe("UsageCostPane", () => {
  it("renders three sections and silently updates pricing", async () => {
    const update = vi.fn().mockResolvedValue(undefined);
    render(
      <UsageCostPane
        stats={{ tokens: 1200, requests: 3, cost: 0.25 }}
        breakdown={[{ model: "gpt", tokens: 1200, cost: 0.25 }]}
        onUpdatePricing={update}
      />,
    );
    expect(screen.getByRole("region", { name: "用量" })).toBeTruthy();
    expect(screen.getByRole("region", { name: "成本" })).toBeTruthy();
    expect(screen.getByRole("region", { name: "价格" })).toBeTruthy();
    expect(screen.getAllByText("USD 0.2500").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "静默更新价格" }));
    expect(await screen.findByText("价格表已静默更新")).toBeTruthy();
    expect(update).toHaveBeenCalledTimes(1);
  });
});

describe("MindGraphPane", () => {
  it("approves/rejects proposals, reindexes and keeps self-bootstrap OFF by default", async () => {
    const onApprove = vi.fn();
    const onReject = vi.fn();
    const onReindex = vi.fn().mockResolvedValue(undefined);
    const onBootstrap = vi.fn();
    render(
      <MindGraphPane
        proposals={[
          { id: "p1", title: "Proposal one", severity: "critical" },
          { id: "p2", title: "Proposal two", severity: "warning" },
        ]}
        embedding={{ nodes: 10, edges: 20, coverage: 0.5 }}
        onApprove={onApprove}
        onReject={onReject}
        onReindex={onReindex}
        onToggleSelfBootstrap={onBootstrap}
      />,
    );
    expect(screen.getByText("10")).toBeTruthy();
    expect(screen.getByText("50%")).toBeTruthy();
    const bootstrap = screen.getByRole("checkbox", { name: "自举演进" }) as HTMLInputElement;
    expect(bootstrap.checked).toBe(false);

    fireEvent.click(screen.getAllByRole("button", { name: "批准" })[0]);
    expect(onApprove).toHaveBeenCalledWith("p1");
    fireEvent.click(screen.getAllByRole("button", { name: "拒绝" })[0]);
    expect(onReject).toHaveBeenCalledWith("p2");

    fireEvent.click(screen.getByRole("button", { name: "重建嵌入" }));
    expect(await screen.findByText("嵌入已重建")).toBeTruthy();
    fireEvent.click(bootstrap);
    expect(onBootstrap).toHaveBeenCalledWith(true);
  });

  it("renders compact cards and a dual-pane diff review panel", () => {
    const onApprove = vi.fn();
    render(
      <MindGraphPane
        monacoLoader={null}
        proposals={[
          {
            id: "p1",
            title: "发布流程规则",
            targetPath: "mind://global/procedure/skill:release",
            beforeText: "技能流程：release",
            afterText: "反模式：失败后原样重试。\n规则：发布前先跑完整测试。",
            rationale: "语义新颖度 0.91",
            sourceExcerpt: "用户：不对，重来一次",
            novelty: 0.91,
          },
        ]}
        onApprove={onApprove}
      />,
    );
    expect(screen.getByText(/91% 新颖/)).toBeTruthy();
    expect(
      screen.getAllByText("mind://global/procedure/skill:release").length,
    ).toBeGreaterThan(0);
    expect(screen.getByText("+2/-1")).toBeTruthy();
    expect(screen.getByText("语义新颖度 0.91")).toBeTruthy();

    const left = screen.getByLabelText("左侧对照");
    expect(within(left).getByText("技能流程：release")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "来源摘录" }));
    expect(within(left).getByText("用户：不对，重来一次")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "采纳写入" }));
    expect(onApprove).toHaveBeenCalledWith("p1", undefined);
  });

  it("supports tweak-and-approve and reject from the review panel", () => {
    const onApprove = vi.fn();
    const onReject = vi.fn();
    render(
      <MindGraphPane
        monacoLoader={null}
        proposals={[
          {
            id: "p1",
            title: "提案一",
            targetPath: "mind://a",
            beforeText: "旧规则",
            afterText: "新规则",
            rationale: "理由一",
          },
          {
            id: "p2",
            title: "提案二",
            targetPath: "mind://b",
            beforeText: "旧规则二",
            afterText: "新规则二",
            rationale: "理由二",
          },
        ]}
        onApprove={onApprove}
        onReject={onReject}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "微调采纳" }));
    fireEvent.change(screen.getByLabelText("微调建议"), {
      target: { value: "微调后的规则" },
    });
    fireEvent.click(screen.getByRole("button", { name: "确认微调" }));
    expect(onApprove).toHaveBeenCalledWith("p1", "微调后的规则");

    fireEvent.click(screen.getByRole("button", { name: "审阅提案 提案二" }));
    fireEvent.click(screen.getByRole("button", { name: "驳回" }));
    expect(onReject).toHaveBeenCalledWith("p2");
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

  it("switches all six AI panes", () => {
    render(
      <AiSettingsWindow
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
  });
});
