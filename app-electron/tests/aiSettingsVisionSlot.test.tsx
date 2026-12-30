// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";

import { ModelsPane, type ModelProfile } from "../src/renderer/windows/settings/ModelsPane";

afterEach(cleanup);

const SAMPLE_MODELS: ModelProfile[] = [
  {
    id: "m-text",
    name: "DeepSeek Flash",
    provider: "opencode",
    model: "deepseek-v4.1-flash",
    url: "https://opencode.ai/inference/go",
    key: "k-text",
  },
  {
    id: "m-vision",
    name: "Qwen VL",
    provider: "dashscope",
    model: "qwen-vl-max",
    url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    key: "k-vision",
  },
];

describe("ModelsPane vision slot through the model dialog (Wave 5C)", () => {
  it("sets the vision slot from the 视觉看屏 role tag inside the edit dialog", async () => {
    const onSetVisionModel = vi.fn();
    render(
      <ModelsPane
        models={SAMPLE_MODELS}
        activeModelId="m-text"
        visionModelId=""
        onSetVisionModel={onSetVisionModel}
      />,
    );

    fireEvent.click(screen.getAllByRole("button", { name: "编辑" })[1]);
    await screen.findByRole("dialog", { name: "编辑模型" });
    fireEvent.click(screen.getByRole("button", { name: "视觉看屏" }));
    fireEvent.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() => expect(onSetVisionModel).toHaveBeenCalledWith("m-vision"));
  });

  it("badges the vision model row with its role tag", () => {
    render(
      <ModelsPane
        models={SAMPLE_MODELS}
        activeModelId="m-text"
        visionModelId="m-vision"
      />,
    );

    expect(screen.getByText("视觉看屏")).toBeTruthy();
    // 主页面不再重复渲染独立占屏的「视觉辅助模型」大块。
    expect(document.querySelector('[data-testid="vision-model-slot"]')).toBeNull();
    expect(document.querySelector("select")).toBeNull();
  });
});
