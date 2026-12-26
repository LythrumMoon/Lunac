/**
 * Batch P2: pure 3-tier window lifecycle policy + idle reclaim timer helper.
 *
 * Kept separate from `windowPool.ts` so the pool stays a thin Electron adapter
 * and the tier rules are easy to unit-test without Electron.
 */

export type WindowKind =
  | "launcher"
  | "chat"
  | "settings"
  | "theme-editor"
  | "pet"
  | "pet-console"
  | "preview"
  | "preview-detached"
  | "detached-preview"
  | "music"
  | "music-queue"
  | "plugin-console"
  | "tuning"
  | "proxy"
  | "toolbox"
  | "market"
  | `plugin:${string}`;

export type WindowTier = "resident" | "reclaim" | "popup";

/** L1 heavy windows are reclaimed after 3 minutes hidden. */
export const WINDOW_IDLE_TTL_MS = 180_000;

/** L0 — warm resident. Only the launcher stays hidden in memory forever. */
export const RESIDENT_WINDOW_KINDS: ReadonlySet<string> = new Set(["launcher"]);

/**
 * L1 — heavy renderers. Hidden windows start an idle timer and are destroyed
 * (reclaiming the whole Chromium renderer process) once the TTL expires.
 * `plugin:` aliases are included because the renderer opens plugin windows by
 * their plugin id (`plugin:tuning`, `plugin:proxy`, ...).
 */
export const HEAVY_WINDOW_KINDS: ReadonlySet<string> = new Set([
  "chat",
  "tuning",
  "music",
  "pet-console",
  "proxy",
  "settings",
  "toolbox",
  "market",
  "theme-editor",
  "preview",
  "plugin:chat",
  "plugin:tuning",
  "plugin:music",
  "plugin:pet-console",
  "plugin:proxy",
  "plugin:settings",
  "plugin:toolbox",
  "plugin:market",
  "plugin:theme-editor",
  "plugin:preview",
]);

/**
 * L2 — lightweight popups. Closing them destroys the window immediately; they
 * are never cached hidden in the pool.
 */
export const POPUP_WINDOW_KINDS: ReadonlySet<string> = new Set([
  "music-queue",
  "plugin-console",
  "detached-preview",
  "preview-detached",
  "plugin:console",
  "plugin:runtime",
]);

export function windowTier(kind: string): WindowTier {
  if (RESIDENT_WINDOW_KINDS.has(kind)) {
    return "resident";
  }
  if (POPUP_WINDOW_KINDS.has(kind)) {
    return "popup";
  }
  // Unknown / future plugin windows are heavy by default: reclaiming them is
  // always safer than leaking a renderer process forever.
  return "reclaim";
}

export interface IdleReclaimOptions<K extends string> {
  ttlMs: number;
  canDestroy?(kind: K): boolean | Promise<boolean>;
  isAlive(kind: K): boolean;
  isVisible(kind: K): boolean;
  onExpire(kind: K): void;
}

/**
 * Per-kind idle timer. When the TTL expires while the window is still hidden,
 * ask the optional guard; `false` (or a thrown error) retries after another TTL.
 */
export class IdleReclaimTimers<K extends string> {
  private readonly timers = new Map<K, ReturnType<typeof setTimeout>>();

  constructor(private readonly options: IdleReclaimOptions<K>) {}

  schedule(kind: K): void {
    this.cancel(kind);
    const timer = setTimeout(() => {
      this.timers.delete(kind);
      void this.expire(kind);
    }, this.options.ttlMs);
    timer.unref?.();
    this.timers.set(kind, timer);
  }

  cancel(kind: K): void {
    const timer = this.timers.get(kind);
    if (timer !== undefined) {
      clearTimeout(timer);
      this.timers.delete(kind);
    }
  }

  clear(): void {
    for (const timer of this.timers.values()) {
      clearTimeout(timer);
    }
    this.timers.clear();
  }

  private async expire(kind: K): Promise<void> {
    if (!this.options.isAlive(kind) || this.options.isVisible(kind)) {
      return;
    }
    let allowed = true;
    try {
      allowed = (await this.options.canDestroy?.(kind)) !== false;
    } catch {
      // A failing guard is treated as "not safe yet"; retry next TTL.
      allowed = false;
    }
    // Re-check after an async guard: the window may have been re-shown or
    // destroyed while the guard was pending.
    if (!this.options.isAlive(kind) || this.options.isVisible(kind)) {
      return;
    }
    if (!allowed) {
      this.schedule(kind);
      return;
    }
    this.options.onExpire(kind);
  }
}
