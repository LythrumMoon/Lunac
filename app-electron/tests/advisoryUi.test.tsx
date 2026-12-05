// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { AdvisoryHeaderPill, severityRows } from "../src/renderer/windows/chat/AdvisoryHeaderPill";
import { AdvisoryQuestionnaireOverlay, AdvisoryToast } from "../src/renderer/windows/chat/AdvisoryOverlay";
import { AdvisoryStore } from "../src/renderer/stores/advisoryStore";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function push(
  store: AdvisoryStore,
  id: string,
  severity: "critical" | "warning" | "info",
  title = id,
  createdAt = 1,
) {
  act(() => {
    store.push({ id, categoryKey: id, severity, title, detail: `${title} detail`, createdAt });
  });
}

describe("AdvisoryHeaderPill", () => {
  it("is plain text when clear and shows the highest-severity badge otherwise", () => {
    vi.useFakeTimers();
    const store = new AdvisoryStore();
    const { rerender } = render(<AdvisoryHeaderPill store={store} />);
    expect(screen.getByTestId("advisory-plain").textContent).toBe("AI 助手");

    push(store, "w", "warning", "warn");
    push(store, "c", "critical", "crit");
    rerender(<AdvisoryHeaderPill store={store} />);
    const pill = screen.getByTestId("advisory-pill");
    expect(pill.getAttribute("data-severity")).toBe("critical");
    expect(screen.getByTestId("advisory-badge").textContent).toContain("2");
    expect(severityRows(store.getSnapshot())).toEqual(["critical", "warning"]);
  });

  it("pops in on the first alert, expands on hover and keeps a 150ms hover bridge", () => {
    vi.useFakeTimers();
    const onOpenPanel = vi.fn();
    const onOpenSeverity = vi.fn();
    const store = new AdvisoryStore();
    render(
      <AdvisoryHeaderPill store={store} onOpenPanel={onOpenPanel} onOpenSeverity={onOpenSeverity} />,
    );

    push(store, "c", "critical", "crit");
    push(store, "w", "warning", "warn");
    const pill = screen.getByTestId("advisory-pill");
    expect(pill.getAttribute("data-popping")).toBe("true");
    act(() => {
      vi.advanceTimersByTime(260);
    });
    expect(pill.getAttribute("data-popping")).toBe("false");

    fireEvent.click(pill);
    expect(onOpenPanel).toHaveBeenCalledTimes(1);

    fireEvent.mouseEnter(pill);
    expect(pill.getAttribute("data-hovered")).toBe("true");
    const table = screen.getByTestId("advisory-table");
    expect(table.querySelectorAll('[role="menuitem"]')).toHaveLength(2);

    fireEvent.mouseLeave(pill);
    act(() => {
      vi.advanceTimersByTime(149);
    });
    expect(screen.queryByTestId("advisory-table")).not.toBeNull();
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByTestId("advisory-table")).toBeNull();

    // Crossing from the pill to the table inside the bridge keeps it open.
    fireEvent.mouseEnter(pill);
    fireEvent.mouseLeave(pill);
    act(() => {
      vi.advanceTimersByTime(100);
    });
    fireEvent.mouseEnter(screen.getByTestId("advisory-table"));
    act(() => {
      vi.advanceTimersByTime(200);
    });
    expect(screen.queryByTestId("advisory-table")).not.toBeNull();

    fireEvent.click(screen.getByRole("menuitem", { name: "严重警告 1" }));
    expect(onOpenSeverity).toHaveBeenCalledWith("critical");
    expect(screen.queryByTestId("advisory-table")).toBeNull();
  });
});

describe("AdvisoryToast", () => {
  it("auto-dismisses after 3s and pauses while hovered", () => {
    vi.useFakeTimers();
    const store = new AdvisoryStore({ toastDurationMs: 3000 });
    render(<AdvisoryToast store={store} />);
    push(store, "a", "warning", "Disk low");
    expect(screen.getByTestId("advisory-toast").textContent).toContain("Disk low");

    act(() => {
      vi.advanceTimersByTime(3000);
    });
    expect(screen.queryByTestId("advisory-toast")).toBeNull();

    push(store, "b", "info", "Sync done");
    act(() => {
      vi.advanceTimersByTime(1000);
    });
    fireEvent.mouseEnter(screen.getByTestId("advisory-toast"));
    act(() => {
      vi.advanceTimersByTime(10_000);
    });
    expect(screen.queryByTestId("advisory-toast")).not.toBeNull();
    fireEvent.mouseLeave(screen.getByTestId("advisory-toast"));
    act(() => {
      vi.advanceTimersByTime(2000);
    });
    expect(screen.queryByTestId("advisory-toast")).toBeNull();
  });

  it("mutes the category from the toast", () => {
    vi.useFakeTimers();
    const store = new AdvisoryStore();
    render(<AdvisoryToast store={store} />);
    push(store, "a", "warning", "Disk low");
    fireEvent.click(screen.getByRole("button", { name: "不再提醒" }));
    expect(store.mutedCategories.has("a")).toBe(true);
    expect(screen.queryByTestId("advisory-toast")).toBeNull();
  });
});

describe("AdvisoryQuestionnaireOverlay", () => {
  it("pages through advisories and closes after the last one is ignored", () => {
    const onClose = vi.fn();
    const store = new AdvisoryStore();
    push(store, "c", "critical", "Critical one");
    push(store, "i", "info", "Info one");
    render(
      <AdvisoryQuestionnaireOverlay store={store} initialSeverity="critical" onClose={onClose} />,
    );
    expect(screen.getByText("1 / 2")).toBeTruthy();
    expect(screen.getByText("Critical one")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "下一条" }));
    expect(screen.getByText("2 / 2")).toBeTruthy();
    expect(screen.getByText("Info one")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "忽略当前" }));
    expect(store.getSnapshot().items.map((item) => item.id)).toEqual(["c"]);
    expect(screen.getByText("1 / 1")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "忽略当前" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("advisory-questionnaire")).toBeNull();
  });

  it("runs an action before dismissing the advisory", () => {
    const onAction = vi.fn();
    const store = new AdvisoryStore();
    act(() => {
      store.push({
        id: "a",
        categoryKey: "a",
        severity: "warning",
        title: "Open settings",
        actionLabel: "打开设置",
        onAction,
      });
    });
    render(<AdvisoryQuestionnaireOverlay store={store} />);
    fireEvent.click(screen.getByRole("button", { name: "打开设置" }));
    expect(onAction).toHaveBeenCalledTimes(1);
    expect(store.getSnapshot().items).toHaveLength(0);
  });
});
