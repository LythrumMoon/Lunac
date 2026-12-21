// @vitest-environment jsdom
import { useState } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ActionProgressButton,
  BackdropSurface,
  DraftNumberInput,
  PopoverSelect,
  type PopoverSelectOption,
} from "../src/renderer/components/primitives";

afterEach(cleanup);

interface HarnessProps {
  initial?: number;
  min?: number;
  max?: number;
  onCancel?: () => void;
}

/** Mirrors real usage: the committed value flows back in as `value`. */
function renderNumberInput({ initial = 5, min, max, onCancel }: HarnessProps = {}) {
  const onCommit = vi.fn();
  function Harness() {
    const [value, setValue] = useState(initial);
    return (
      <DraftNumberInput
        ariaLabel="音量"
        value={value}
        min={min}
        max={max}
        onCancel={onCancel}
        onCommit={(next) => {
          onCommit(next);
          setValue(next);
        }}
      />
    );
  }
  render(<Harness />);
  const input = screen.getByLabelText("音量") as HTMLInputElement;
  return { input, onCommit };
}

describe("DraftNumberInput", () => {
  it("uses text + decimal inputMode instead of a number input", () => {
    const { input } = renderNumberInput();
    expect(input.type).toBe("text");
    expect(input.getAttribute("inputmode")).toBe("decimal");
  });

  it("keeps an emptied field empty and never snaps back to 0", () => {
    const { input, onCommit } = renderNumberInput();
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "" } });
    expect(input.value).toBe("");
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("keeps half-typed -, +, ., -. and -0. drafts without committing", () => {
    const { input, onCommit } = renderNumberInput();
    fireEvent.focus(input);
    for (const draft of ["-", "+", ".", "-.", "-0."]) {
      fireEvent.change(input, { target: { value: draft } });
      expect(input.value).toBe(draft);
    }
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("commits a legal finite number immediately and clamps to min/max", () => {
    const { input, onCommit } = renderNumberInput({ min: 0, max: 100 });
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "42" } });
    expect(onCommit).toHaveBeenLastCalledWith(42);
    // Mid-edit the field keeps what the user typed; the commit is clamped.
    fireEvent.change(input, { target: { value: "250" } });
    expect(onCommit).toHaveBeenLastCalledWith(100);
    expect(input.value).toBe("250");
    fireEvent.blur(input);
    expect(input.value).toBe("100");
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "-3" } });
    expect(onCommit).toHaveBeenLastCalledWith(0);
    fireEvent.blur(input);
    expect(input.value).toBe("0");
  });

  it("rolls back to the focus-time value on Escape", () => {
    const onCancel = vi.fn();
    const { input, onCommit } = renderNumberInput({ onCancel });
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "9" } });
    expect(input.value).toBe("9");
    fireEvent.keyDown(input, { key: "Escape" });
    expect(input.value).toBe("5");
    expect(onCommit).toHaveBeenLastCalledWith(5);
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it("commits on Enter and restores the last valid value on blur", () => {
    const { input, onCommit } = renderNumberInput({ min: 0, max: 10 });
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "7" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(input.value).toBe("7");
    expect(onCommit).toHaveBeenLastCalledWith(7);

    // A half-typed draft is dropped on blur: back to the last valid value.
    fireEvent.change(input, { target: { value: "-" } });
    expect(input.value).toBe("-");
    fireEvent.blur(input);
    expect(input.value).toBe("7");
    expect(onCommit).toHaveBeenLastCalledWith(7);

    // So is an emptied field — never `0`.
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "" } });
    fireEvent.blur(input);
    expect(input.value).toBe("7");
    expect(onCommit).toHaveBeenLastCalledWith(7);
  });
});

const OPTIONS: PopoverSelectOption[] = [
  { value: "region", label: "选区" },
  { value: "fullscreen", label: "全屏" },
  { value: "window", label: "窗口" },
];

describe("PopoverSelect", () => {
  it("opens a listbox of options (never a native select) and picks one", () => {
    const onChange = vi.fn();
    const { container } = render(
      <PopoverSelect
        ariaLabel="截图模式"
        value="region"
        options={OPTIONS}
        onChange={onChange}
      />,
    );
    expect(container.querySelector("select")).toBeNull();

    const trigger = screen.getByRole("button", { name: "截图模式" });
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByRole("listbox")).toBeNull();

    fireEvent.click(trigger);
    expect(screen.getByRole("listbox")).toBeTruthy();
    const options = screen.getAllByRole("option");
    expect(options).toHaveLength(3);
    expect(options[0].getAttribute("aria-selected")).toBe("true");

    fireEvent.click(options[1]);
    expect(onChange).toHaveBeenCalledWith("fullscreen");
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("moves the active option with the arrow keys and closes on Escape", () => {
    const onChange = vi.fn();
    render(
      <PopoverSelect
        ariaLabel="截图模式"
        value="region"
        options={OPTIONS}
        onChange={onChange}
      />,
    );
    const trigger = screen.getByRole("button", { name: "截图模式" });

    // ArrowDown on the closed trigger opens the panel.
    fireEvent.keyDown(trigger, { key: "ArrowDown" });
    const options = screen.getAllByRole("option");
    expect(options[0].dataset.active).toBe("true");

    // ArrowDown again moves the active row to the next option (and focuses it).
    fireEvent.keyDown(trigger, { key: "ArrowDown" });
    expect(screen.getAllByRole("option")[1].dataset.active).toBe("true");

    fireEvent.click(screen.getAllByRole("option")[2]);
    expect(onChange).toHaveBeenCalledWith("window");
    expect(screen.queryByRole("listbox")).toBeNull();

    fireEvent.click(trigger);
    expect(screen.getByRole("listbox")).toBeTruthy();
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("closes when a pointer-down lands outside the popover", () => {
    render(
      <div>
        <button type="button">外面</button>
        <PopoverSelect
          ariaLabel="截图模式"
          value="region"
          options={OPTIONS}
          onChange={() => undefined}
        />
      </div>,
    );
    fireEvent.click(screen.getByRole("button", { name: "截图模式" }));
    expect(screen.getByRole("listbox")).toBeTruthy();
    fireEvent.mouseDown(screen.getByRole("button", { name: "外面" }));
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("carries direction and align onto the panel for edge alignment", () => {
    render(
      <PopoverSelect
        ariaLabel="截图模式"
        value="region"
        options={OPTIONS}
        onChange={() => undefined}
        direction="up"
        align="end"
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "截图模式" }));
    const listbox = screen.getByRole("listbox");
    expect(listbox.className).toContain("lunac-popover-select__panel--up");
    expect(listbox.className).toContain("lunac-popover-select__panel--end");
  });
});

describe("BackdropSurface", () => {
  it("renders exactly the three ordered layers plus optional content", () => {
    render(
      <BackdropSurface image="pet.png" scope="chat">
        <span>内容</span>
      </BackdropSurface>,
    );
    const root = screen.getByTestId("backdrop-surface");
    const layers = [...root.children]
      .filter((node) => node instanceof HTMLElement && !node.className.includes("__content"))
      .map((node) => (node as HTMLElement).dataset.testid);
    expect(layers).toEqual(["backdrop-base", "backdrop-media", "backdrop-scrim"]);
    expect(screen.getByText("内容")).toBeTruthy();
  });

  it("puts the opacity override on the media layer token only", () => {
    render(<BackdropSurface image="pet.png" opacity={0.8} blur={6} />);
    const root = screen.getByTestId("backdrop-surface");
    expect(root.style.getPropertyValue("--lunac-backdrop-opacity")).toBe("0.8");
    expect(root.style.getPropertyValue("--lunac-backdrop-blur")).toBe("6px");
    // The base layer carries no inline opacity at all: it is 1 by CSS.
    const base = screen.getByTestId("backdrop-base");
    expect(base.style.opacity).toBe("");
  });
});

describe("ActionProgressButton", () => {
  it("is a plain button when idle and reports its click", () => {
    const onClick = vi.fn();
    render(
      <ActionProgressButton
        label="导入"
        description="从本地文件导入模型"
        onClick={onClick}
      />,
    );
    const button = screen.getByRole("button", { name: /导入/ });
    expect(button.tagName).toBe("BUTTON");
    fireEvent.click(button);
    expect(onClick).toHaveBeenCalledTimes(1);
  });

  it("swaps in place to a compact ring plus cancel and hides the description", () => {
    const onCancel = vi.fn();
    render(
      <ActionProgressButton
        label="导入"
        description="从本地文件导入模型"
        onClick={() => undefined}
        active
        progress={0.4}
        activeLabel="导入中"
        onCancel={onCancel}
      />,
    );
    const ring = screen.getByRole("progressbar", { name: "导入进度" });
    expect(ring.getAttribute("aria-valuenow")).toBe("40");
    expect(ring.getAttribute("data-indeterminate")).toBe("false");
    expect(screen.queryByText("从本地文件导入模型")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it("shows a concise Chinese error with optional recovery actions", () => {
    const openBrowser = vi.fn();
    const retry = vi.fn();
    render(
      <ActionProgressButton
        label="导入"
        onClick={() => undefined}
        error="这一步没能完成"
        errorActions={[
          { label: "浏览器打开", onClick: openBrowser },
          { label: "重试", onClick: retry, tone: "primary" },
        ]}
      />,
    );
    expect(screen.getByRole("alert").textContent).toBe("这一步没能完成");
    fireEvent.click(screen.getByRole("button", { name: "浏览器打开" }));
    fireEvent.click(screen.getByRole("button", { name: "重试" }));
    expect(openBrowser).toHaveBeenCalledTimes(1);
    expect(retry).toHaveBeenCalledTimes(1);
  });
});
