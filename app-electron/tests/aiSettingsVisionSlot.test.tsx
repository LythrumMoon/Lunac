// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

afterEach(cleanup);

import { ModelsPane, type ModelProfile } from "../src/renderer/windows/settings/ModelsPane";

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

describe("ModelsPane visionModelId slot (Slice U2-B)", () => {
  it("renders saved models with default fallback option and notifies on change", () => {
    const onSetVisionModel = vi.fn();
    render(
      <ModelsPane
        models={SAMPLE_MODELS}
        activeModelId="m-text"
        visionModelId=""
        onSetVisionModel={onSetVisionModel}
      />,
    );

    const select = screen.getByLabelText("视觉辅助模型") as HTMLSelectElement;
    expect(select.value).toBe("");
    expect(screen.getByText("跟随当前主模型（默认）")).toBeTruthy();

    fireEvent.change(select, { target: { value: "m-vision" } });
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

    const select = screen.getByLabelText("视觉辅助模型") as HTMLSelectElement;
    expect(select.value).toBe("m-vision");
    expect(screen.getByText("视觉")).toBeTruthy();
  });
});
