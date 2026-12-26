// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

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

describe("ModelsPane visionModelId slot (custom dropdown)", () => {
  it("renders default fallback and selects a vision model via custom listbox", () => {
    const onSetVisionModel = vi.fn();
    render(
      <ModelsPane
        models={SAMPLE_MODELS}
        activeModelId="m-text"
        visionModelId=""
        onSetVisionModel={onSetVisionModel}
      />,
    );

    const trigger = screen.getByLabelText("视觉辅助模型");
    expect(trigger.textContent).toContain("跟随当前主模型（默认）");

    fireEvent.click(trigger);
    fireEvent.click(screen.getByRole("option", { name: /Qwen VL/ }));
    expect(onSetVisionModel).toHaveBeenCalledWith("m-vision");
  });

  it("displays the vision role badge on the selected vision model", () => {
    render(
      <ModelsPane
        models={SAMPLE_MODELS}
        activeModelId="m-text"
        visionModelId="m-vision"
      />,
    );

    const trigger = screen.getByLabelText("视觉辅助模型");
    expect(trigger.textContent).toContain("Qwen VL");
    expect(screen.getByText("视觉")).toBeTruthy();
  });
});
