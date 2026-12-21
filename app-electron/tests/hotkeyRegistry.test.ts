import { describe, expect, it, vi } from "vitest";

import {
  HotkeyRegistry,
  isValidAccelerator,
  normalizeAccelerator,
  type GlobalShortcutAdapter,
} from "../src/main/hotkeyRegistry";

/** In-memory stand-in for Electron's `globalShortcut` (no Electron runtime). */
class FakeGlobalShortcut implements GlobalShortcutAdapter {
  readonly live = new Map<string, () => void>();
  /** Accelerators the OS refuses even though nothing here holds them. */
  readonly blocked = new Set<string>();
  readonly calls: Array<{ op: "register" | "unregister"; accelerator: string }> = [];

  register(accelerator: string, callback: () => void): boolean {
    this.calls.push({ op: "register", accelerator });
    if (this.live.has(accelerator) || this.blocked.has(accelerator)) {
      return false;
    }
    this.live.set(accelerator, callback);
    return true;
  }

  unregister(accelerator: string): void {
    this.calls.push({ op: "unregister", accelerator });
    this.live.delete(accelerator);
  }
}

function setup() {
  const adapter = new FakeGlobalShortcut();
  const registry = new HotkeyRegistry(adapter);
  return { adapter, registry };
}

describe("HotkeyRegistry: exact-id replacement", () => {
  it("replaces one id without touching any other module's hotkey", () => {
    const { adapter, registry } = setup();
    const launch = vi.fn();
    const region = vi.fn();

    expect(registry.register("launcher", "CommandOrControl+Alt+Space", launch)).toEqual({
      ok: true,
      id: "launcher",
      accelerator: "CommandOrControl+Alt+Space",
    });
    expect(registry.register("shot:region", "CommandOrControl+Alt+A", region).ok).toBe(true);

    const replaced = registry.register("launcher", "CommandOrControl+Alt+K", launch);
    expect(replaced).toEqual({
      ok: true,
      id: "launcher",
      accelerator: "CommandOrControl+Alt+K",
    });

    // Only the launcher's old accelerator was released; the screenshot one lives.
    expect(adapter.live.has("CommandOrControl+Alt+Space")).toBe(false);
    expect(adapter.live.has("CommandOrControl+Alt+K")).toBe(true);
    expect(adapter.live.has("CommandOrControl+Alt+A")).toBe(true);
    expect(registry.get("launcher")).toBe("CommandOrControl+Alt+K");
    expect(registry.get("shot:region")).toBe("CommandOrControl+Alt+A");
    expect(registry.get("shot:nope")).toBeNull();
    expect(registry.list()).toEqual([
      { id: "launcher", accelerator: "CommandOrControl+Alt+K" },
      { id: "shot:region", accelerator: "CommandOrControl+Alt+A" },
    ]);

    adapter.live.get("CommandOrControl+Alt+A")?.();
    expect(region).toHaveBeenCalledTimes(1);
    expect(launch).not.toHaveBeenCalled();
  });

  it("restores the previous accelerator when the new one is refused by the OS", () => {
    const { adapter, registry } = setup();
    const launch = vi.fn();
    registry.register("launcher", "CommandOrControl+Alt+Space", launch);
    adapter.blocked.add("CommandOrControl+Alt+K");

    const result = registry.register("launcher", "CommandOrControl+Alt+K", launch);
    expect(result.ok).toBe(false);
    expect(result.ok === false && result.error).toContain("注册失败");
    // The user is never left with no hotkey at all.
    expect(registry.get("launcher")).toBe("CommandOrControl+Alt+Space");
    expect(adapter.live.has("CommandOrControl+Alt+Space")).toBe(true);
  });

  it("unregisters exactly one id", () => {
    const { adapter, registry } = setup();
    registry.register("shot:region", "CommandOrControl+Alt+A", () => undefined);
    registry.register("shot:window", "CommandOrControl+Alt+W", () => undefined);

    registry.unregister("shot:region");

    expect(registry.get("shot:region")).toBeNull();
    expect(registry.get("shot:window")).toBe("CommandOrControl+Alt+W");
    expect(adapter.live.has("CommandOrControl+Alt+W")).toBe(true);
    registry.unregister("shot:unknown");
  });
});

describe("HotkeyRegistry: conflicts and malformed accelerators", () => {
  it("reports a Chinese conflict error when another id already holds the combo", () => {
    const { registry } = setup();
    registry.register("shot:region", "Ctrl+Alt+A", () => undefined);

    // Same combo written differently (alias + modifier order) still collides.
    const result = registry.register("shot:fullscreen", "Alt+Control+A", () => undefined);
    expect(result.ok).toBe(false);
    expect(result.ok === false && result.error).toContain("shot:region");
    expect(result.ok === false && result.error).toContain("已被");
    expect(result.ok === false && result.error).toContain("占用");
    expect(registry.get("shot:fullscreen")).toBeNull();
  });

  it("reports a Chinese error when the OS refuses an unheld accelerator", () => {
    const { adapter, registry } = setup();
    adapter.blocked.add("CommandOrControl+Shift+S");
    const result = registry.register("shot:delayed", "CommandOrControl+Shift+S", () => undefined);
    expect(result.ok).toBe(false);
    expect(result.ok === false && result.error).toContain("快捷键 CommandOrControl+Shift+S 注册失败");
    expect(adapter.calls.filter((c) => c.op === "unregister")).toHaveLength(0);
  });

  it("rejects empty and malformed accelerators with Chinese errors", () => {
    const { adapter, registry } = setup();

    const empty = registry.register("launcher", "   ", () => undefined);
    expect(empty).toEqual({
      ok: false,
      error: "快捷键不能为空，请输入例如 CommandOrControl+Shift+L 的组合",
    });

    const malformed = registry.register("launcher", "Ctrl+Nope", () => undefined);
    expect(malformed.ok).toBe(false);
    expect(malformed.ok === false && malformed.error).toContain("快捷键格式无效");

    const bare = registry.register("launcher", "K", () => undefined);
    expect(bare.ok).toBe(false);

    const noId = registry.register("", "CommandOrControl+Alt+K", () => undefined);
    expect(noId.ok).toBe(false);
    expect(registry.list()).toEqual([]);
    expect(adapter.calls).toHaveLength(0);
  });

  it("validates and normalises accelerators", () => {
    expect(isValidAccelerator("CommandOrControl+Alt+A")).toBe(true);
    expect(isValidAccelerator("Ctrl+Shift+F12")).toBe(true);
    expect(isValidAccelerator("F9")).toBe(true);
    // A bare key is only a global hotkey when it is F1–F24.
    expect(isValidAccelerator("K")).toBe(false);
    expect(isValidAccelerator("Ctrl+")).toBe(false);
    expect(isValidAccelerator("Hyper+A")).toBe(false);
    expect(normalizeAccelerator("Ctrl+Alt+A")).toBe(normalizeAccelerator("Alt+Control+A"));
    expect(normalizeAccelerator("F9")).toBe("f9");
  });
});

describe("HotkeyRegistry: group sync and dispose", () => {
  it("syncs a whole group without touching the launcher", () => {
    const { adapter, registry } = setup();
    const launch = vi.fn();
    registry.register("launcher", "CommandOrControl+Alt+Space", launch);

    const results = registry.syncGroup(
      "shot",
      {
        region: "CommandOrControl+Alt+A",
        fullscreen: "CommandOrControl+Alt+F",
      },
      () => () => undefined,
    );
    expect(Object.keys(results)).toEqual(["shot:region", "shot:fullscreen"]);
    expect(results["shot:region"].ok).toBe(true);
    expect(results["shot:fullscreen"].ok).toBe(true);
    expect(registry.get("launcher")).toBe("CommandOrControl+Alt+Space");
    expect(registry.get("shot:region")).toBe("CommandOrControl+Alt+A");

    // Clearing one id releases exactly that accelerator; the launcher stays live.
    const next = registry.syncGroup("shot", { fullscreen: null }, () => () => undefined);
    expect(next["shot:fullscreen"]).toEqual({ ok: true, id: "shot:fullscreen", accelerator: "" });
    expect(registry.get("shot:fullscreen")).toBeNull();
    expect(adapter.live.has("CommandOrControl+Alt+F")).toBe(false);
    expect(registry.get("launcher")).toBe("CommandOrControl+Alt+Space");
    expect(registry.get("shot:region")).toBe("CommandOrControl+Alt+A");
  });

  it("reports per-id errors and rollback inside a group sync", () => {
    const { adapter, registry } = setup();
    const region = vi.fn();
    registry.syncGroup(
      "shot",
      { region: "CommandOrControl+Alt+A", window: "CommandOrControl+Alt+W" },
      () => () => undefined,
    );
    registry.syncGroup(
      "shot",
      {
        "shot:region": { accelerator: "CommandOrControl+Alt+A", handler: region },
        "shot:window": { accelerator: "CommandOrControl+Alt+A" },
      },
      () => () => undefined,
    );
    // `shot:window` collided with `shot:region`: its old combo comes back, the
    // region handler is untouched.
    expect(registry.get("shot:window")).toBe("CommandOrControl+Alt+W");
    expect(adapter.live.get("CommandOrControl+Alt+A")).toBe(region);
  });

  it("clears only the group member explicitly mapped to null", () => {
    const { adapter, registry } = setup();
    registry.syncGroup(
      "shot",
      { region: "CommandOrControl+Alt+A", window: "CommandOrControl+Alt+W" },
      () => () => undefined,
    );
    const results = registry.syncGroup("shot", { window: null }, () => () => undefined);
    expect(results["shot:window"]).toEqual({ ok: true, id: "shot:window", accelerator: "" });
    expect(registry.get("shot:window")).toBeNull();
    // An id that the request does not mention keeps its binding.
    expect(registry.get("shot:region")).toBe("CommandOrControl+Alt+A");
    expect(adapter.live.has("CommandOrControl+Alt+W")).toBe(false);
  });

  it("clears everything on dispose and refuses further registrations", () => {
    const { adapter, registry } = setup();
    registry.register("launcher", "CommandOrControl+Alt+Space", () => undefined);
    registry.register("shot:region", "CommandOrControl+Alt+A", () => undefined);

    registry.dispose();

    expect(adapter.live.size).toBe(0);
    expect(registry.list()).toEqual([]);
    const after = registry.register("launcher", "CommandOrControl+Alt+K", () => undefined);
    expect(after).toEqual({
      ok: false,
      error: "热键注册表已释放，无法再注册快捷键",
    });
    // Second dispose is a no-op (no stray unregister calls).
    const before = adapter.calls.length;
    registry.dispose();
    expect(adapter.calls.length).toBe(before);
  });
});
