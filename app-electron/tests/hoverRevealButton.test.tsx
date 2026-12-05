// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { HoverRevealButton } from "../src/renderer/components/HoverRevealButton";

afterEach(cleanup);

function renderButton(overrides: Partial<Parameters<typeof HoverRevealButton>[0]> = {}) {
  const onPressed = vi.fn();
  const view = render(
    <HoverRevealButton
      icon={<svg data-testid="icon" />}
      label="置顶"
      tooltip="置顶"
      onPressed={onPressed}
      {...overrides}
    />,
  );
  return { ...view, onPressed };
}

describe("HoverRevealButton", () => {
  it("starts collapsed at the 28px icon width with a measurable label", () => {
    renderButton();
    const button = screen.getByRole("button", { name: "置顶" });
    expect(button.dataset.expanded).toBe("false");
    expect(button.dataset.active).toBe("false");
    expect(button.title).toBe("置顶");
    const labelWidth = Number(
      button.style.getPropertyValue("--lunac-hover-reveal-label-width").replace("px", ""),
    );
    expect(labelWidth).toBeGreaterThan(0);
    expect(button.style.getPropertyValue("--lunac-hover-reveal-height")).toBe("28px");
  });

  it("expands on hover and collapses again when the pointer leaves", () => {
    renderButton();
    const button = screen.getByRole("button", { name: "置顶" });
    fireEvent.mouseEnter(button);
    expect(button.dataset.expanded).toBe("true");
    fireEvent.mouseLeave(button);
    expect(button.dataset.expanded).toBe("false");
  });

  it("stays expanded while lockedExpanded is set", () => {
    const { rerender } = render(
      <HoverRevealButton icon={<svg />} label="置顶" lockedExpanded />,
    );
    const button = screen.getByRole("button", { name: "置顶" });
    expect(button.dataset.expanded).toBe("true");
    expect(button.dataset.locked).toBe("true");
    fireEvent.mouseEnter(button);
    fireEvent.mouseLeave(button);
    expect(button.dataset.expanded).toBe("true");

    rerender(<HoverRevealButton icon={<svg />} label="置顶" lockedExpanded={false} />);
    expect(button.dataset.expanded).toBe("false");
  });

  it("marks active buttons and reports them with aria-pressed", () => {
    renderButton({ active: true });
    const button = screen.getByRole("button", { name: "置顶" });
    expect(button.dataset.active).toBe("true");
    expect(button.getAttribute("aria-pressed")).toBe("true");
  });

  it("fires the callback and disables itself when no handler exists", () => {
    const { onPressed } = renderButton();
    const button = screen.getByRole("button", { name: "置顶" });
    fireEvent.click(button);
    expect(onPressed).toHaveBeenCalledTimes(1);

    cleanup();
    render(<HoverRevealButton icon={<svg />} label="关闭" />);
    expect((screen.getByRole("button", { name: "关闭" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("uses the red hover label when a danger action is requested", () => {
    renderButton({ label: "关闭", hoverLabelColor: "var(--lunac-danger)" });
    const button = screen.getByRole("button", { name: "关闭" });
    fireEvent.mouseEnter(button);
    const label = screen.getByText("关闭", { selector: ".lunac-hover-reveal__label" });
    expect(label.style.color).toBe("var(--lunac-danger)");
  });
});
