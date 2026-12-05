import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ADVISORY_MUTED_KEY,
  ADVISORY_NOTIFICATIONS_KEY,
  AdvisoryStore,
} from "../src/renderer/stores/advisoryStore";
import { ChatStore } from "../src/renderer/stores/chatStore";

afterEach(() => {
  vi.useRealTimers();
});

function item(
  id: string,
  severity: "critical" | "warning" | "info",
  categoryKey = id,
  title = id,
  createdAt = 1,
) {
  return { id, categoryKey, severity, title, detail: "", createdAt };
}

describe("AdvisoryStore severity priority", () => {
  it("sorts critical > warning > info and exposes the highest severity", () => {
    const store = new AdvisoryStore();
    store.push(item("i", "info", "a", "info", 3));
    store.push(item("w", "warning", "b", "warn", 2));
    store.push(item("c", "critical", "c", "crit", 1));
    expect(store.highestSeverity).toBe("critical");
    expect(store.getSnapshot().items.map((entry) => entry.severity)).toEqual([
      "critical",
      "warning",
      "info",
    ]);
    expect(store.countFor("critical")).toBe(1);
    expect(store.countFor("info")).toBe(1);
  });

  it("merges by category, keeps the original id/time and bumps count", () => {
    const store = new AdvisoryStore({ now: () => 99, toastDurationMs: 3000 });
    store.push(item("first", "warning", "same", "old", 5));
    store.push(item("second", "critical", "same", "new", 6));
    const merged = store.getSnapshot().items[0];
    expect(merged.id).toBe("first");
    expect(merged.title).toBe("new");
    expect(merged.severity).toBe("critical");
    expect(merged.count).toBe(2);
    expect(merged.createdAt).toBe(5);
  });
});

describe("AdvisoryStore toast", () => {
  it("auto-dismisses after 3s, pauses on hover and resumes the remainder", () => {
    vi.useFakeTimers();
    const store = new AdvisoryStore({ toastDurationMs: 3000 });
    store.push(item("a", "warning"));
    expect(store.getSnapshot().activeToast?.id).toBe("a");

    vi.advanceTimersByTime(2999);
    expect(store.getSnapshot().activeToast).not.toBeNull();
    vi.advanceTimersByTime(1);
    expect(store.getSnapshot().activeToast).toBeNull();

    store.push(item("b", "info", "b", "hello"));
    vi.advanceTimersByTime(1000);
    store.pauseToastTimer();
    expect(store.getSnapshot().toastPaused).toBe(true);
    vi.advanceTimersByTime(10_000);
    expect(store.getSnapshot().activeToast?.id).toBe("b");

    store.resumeToastTimer();
    vi.advanceTimersByTime(1999);
    expect(store.getSnapshot().activeToast?.id).toBe("b");
    vi.advanceTimersByTime(1);
    expect(store.getSnapshot().activeToast).toBeNull();
  });

  it("records muted or disabled advisories without showing a toast", () => {
    const store = new AdvisoryStore({ toastDurationMs: 3000 });
    store.muteCategory("muted");
    store.push(item("m", "warning", "muted"));
    expect(store.getSnapshot().items).toHaveLength(1);
    expect(store.getSnapshot().activeToast).toBeNull();

    store.unmuteCategory("muted");
    store.setNotificationsEnabled(false);
    store.push(item("n", "critical", "other"));
    expect(store.getSnapshot().activeToast).toBeNull();
    expect(store.getSnapshot().items).toHaveLength(2);
  });

  it("dismisses a toast or all items and persists switches", () => {
    const saved: Record<string, unknown> = {};
    const store = new AdvisoryStore({
      toastDurationMs: 3000,
      load: (key) => (key === ADVISORY_MUTED_KEY ? JSON.stringify(["quiet"]) : null),
      save: (key, value) => {
        saved[key] = value;
      },
    });
    expect(store.mutedCategories.has("quiet")).toBe(true);

    store.push(item("a", "warning"));
    store.dismissToast();
    expect(store.getSnapshot().activeToast).toBeNull();
    store.dismiss("a");
    expect(store.getSnapshot().items).toHaveLength(0);

    store.setNotificationsEnabled(false);
    expect(saved[ADVISORY_NOTIFICATIONS_KEY]).toBe(false);
    store.muteCategory("cat");
    expect(saved[ADVISORY_MUTED_KEY]).toEqual(["quiet", "cat"]);

    store.push(item("b", "info"));
    store.clearAll();
    expect(store.getSnapshot().items).toHaveLength(0);
  });

  it("reports zero coupling to chat sessions or approvals", () => {
    const chat = new ChatStore();
    const session = chat.createSession({ title: "main" });
    const before = JSON.stringify(chat.getSnapshot());
    const store = new AdvisoryStore();
    store.push(item("a", "critical", "approval-ish", "tool call failed"));
    const snapshot = store.getSnapshot();
    expect(Object.keys(snapshot).sort()).toEqual([
      "activeToast",
      "items",
      "mutedCategories",
      "notificationsEnabled",
      "toastPaused",
    ]);
    expect(JSON.stringify(chat.getSnapshot())).toBe(before);
    expect(chat.getSession(session.id)?.status).toBe("idle");
  });
});
