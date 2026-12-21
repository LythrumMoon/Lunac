/**
 * Main-process hotkey registry (FE-3).
 *
 * One owner for every global shortcut, addressed by exact `id`
 * (`launcher`, `shot:region`, `shot:fullscreen`, `shot:window`, `shot:delayed`).
 * Before this module, each feature kept its own ad-hoc variable and the only
 * safe way to change one combo was a per-module `unregisterAll()` — which wiped
 * every other module's hotkeys (Batch 14 had to hand-roll around exactly that).
 *
 * Contract:
 *   - Changing an `id` unregisters ONLY that `id`'s previous accelerator, never
 *     another module's. If the new one cannot be registered the old one is put
 *     back, so the user is never left with no hotkey at all.
 *   - Conflicts (accelerator already held by another `id`, or
 *     `globalShortcut.register` returning `false`) and malformed accelerators
 *     come back as structured Chinese errors — never a throw, never a silent
 *     logout of the feature.
 *   - `dispose()` is the single place that clears everything, and only runs on
 *     app quit.
 *
 * `GlobalShortcutAdapter` is the whole Electron surface this file needs, so it
 * carries zero Electron runtime dependency and is tested with a fake adapter.
 */

/** Minimal slice of Electron's `globalShortcut`. */
export interface GlobalShortcutAdapter {
  register(accelerator: string, callback: () => void): boolean;
  unregister(accelerator: string): void;
}

/** Structured result of one registration attempt. */
export type HotkeyRegisterResult =
  | { ok: true; id: string; accelerator: string }
  | { ok: false; error: string };

/** One live registration, as reported by `list()`. */
export interface HotkeyEntry {
  id: string;
  accelerator: string;
}

/** Value accepted by `syncGroup`: a combo string, or `null` to clear that id. */
export type HotkeySyncValue =
  | string
  | null
  | { accelerator: string | null; handler?: () => void };

/** `{ id: accelerator }` (or the object form); keys may omit the group prefix. */
export type HotkeySyncEntries = Record<string, HotkeySyncValue>;

interface LiveHotkey {
  id: string;
  accelerator: string;
  handler: () => void;
}

/** Modifier aliases → canonical form, for case-insensitive comparison. */
const MODIFIER_ALIASES: Readonly<Record<string, string>> = {
  commandorcontrol: "commandorcontrol",
  cmdorctrl: "commandorcontrol",
  command: "command",
  cmd: "command",
  control: "control",
  ctrl: "control",
  alt: "alt",
  option: "alt",
  altgr: "altgr",
  shift: "shift",
  super: "super",
  meta: "super",
};

/** Named key codes Electron accepts after the final `+`. */
const NAMED_KEYS: ReadonlySet<string> = new Set([
  "plus",
  "space",
  "tab",
  "capslock",
  "numlock",
  "scrolllock",
  "backspace",
  "delete",
  "insert",
  "return",
  "enter",
  "up",
  "down",
  "left",
  "right",
  "home",
  "end",
  "pageup",
  "pagedown",
  "escape",
  "esc",
  "printscreen",
  "numdec",
  "numadd",
  "numsub",
  "nummult",
  "numdiv",
  "media_next_track",
  "media_prev_track",
  "media_stop",
  "media_play_pause",
  "volume_up",
  "volume_down",
  "volume_mute",
]);

/** `F1`–`F24`. */
const FUNCTION_KEY_RE = /^f([1-9]|1\d|2[0-4])$/;

/** `A`–`Z`, `0`–`9` and the punctuation Electron documents. */
const SINGLE_CHAR_KEY_RE = /^[a-z0-9`~!@#$%^&*()[\]{};':",./<>?\\|=+_-]$/i;

function splitAccelerator(accelerator: string): string[] {
  return accelerator
    .trim()
    .split("+")
    // `Ctrl++` / `Ctrl+A+` would otherwise produce empty trailing parts.
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
}

function isFunctionKey(key: string): boolean {
  return FUNCTION_KEY_RE.test(key.toLowerCase());
}

/**
 * Canonical comparison key: lowercase, modifiers de-aliased and sorted, key
 * last. Two accelerators that mean the same thing to Electron normalize equal.
 */
export function normalizeAccelerator(accelerator: string): string {
  const parts = splitAccelerator(accelerator);
  if (parts.length === 0) {
    return "";
  }
  const key = parts[parts.length - 1];
  const modifiers = parts
    .slice(0, -1)
    .map((part) => MODIFIER_ALIASES[part.toLowerCase()] ?? part.toLowerCase());
  modifiers.sort();
  return [...modifiers, key.toLowerCase()].join("+");
}

/**
 * Format check mirroring Electron's own rules closely enough to reject the
 * typos that would otherwise fail silently: needs at least one modifier
 * (a bare `F1`–`F24` is allowed, any other bare key is not).
 */
export function isValidAccelerator(accelerator: string): boolean {
  const parts = splitAccelerator(accelerator);
  if (parts.length === 0) {
    return false;
  }
  const key = parts[parts.length - 1];
  const modifiers = parts.slice(0, -1);

  const keyOk =
    isFunctionKey(key) ||
    NAMED_KEYS.has(key.toLowerCase()) ||
    SINGLE_CHAR_KEY_RE.test(key);
  if (!keyOk) {
    return false;
  }
  for (const modifier of modifiers) {
    const lowered = modifier.toLowerCase();
    if (!Object.prototype.hasOwnProperty.call(MODIFIER_ALIASES, lowered)) {
      return false;
    }
  }
  // Bare key: only function keys can be global hotkeys on their own.
  if (modifiers.length === 0) {
    return isFunctionKey(key);
  }
  return true;
}

/**
 * Exact-id global hotkey registry. `dispose()` is the only method that clears
 * everything; every other mutation touches exactly one id.
 */
export class HotkeyRegistry {
  private readonly live = new Map<string, LiveHotkey>();
  private disposed = false;

  constructor(private readonly adapter: GlobalShortcutAdapter) {}

  /** Accelerator currently bound to `id`, or `null`. */
  get(id: string): string | null {
    return this.live.get(id)?.accelerator ?? null;
  }

  /** Every live binding, sorted by id (stable for assertions and logs). */
  list(): HotkeyEntry[] {
    return [...this.live.values()]
      .map((entry) => ({ id: entry.id, accelerator: entry.accelerator }))
      .sort((a, b) => a.id.localeCompare(b.id));
  }

  /**
   * Bind `accelerator` to `id`.
   *
   * Only this id's previous accelerator is unregistered; on failure the
   * previous one is restored and a Chinese error explains what went wrong.
   */
  register(id: string, accelerator: string, handler: () => void): HotkeyRegisterResult {
    if (this.disposed) {
      return { ok: false, error: "热键注册表已释放，无法再注册快捷键" };
    }
    const trimmedId = id.trim();
    if (!trimmedId) {
      return { ok: false, error: "热键缺少 id，无法注册快捷键" };
    }
    const trimmed = accelerator.trim();
    if (!trimmed) {
      return { ok: false, error: "快捷键不能为空，请输入例如 CommandOrControl+Shift+L 的组合" };
    }
    if (!isValidAccelerator(trimmed)) {
      return {
        ok: false,
        error: `快捷键格式无效：${trimmed}（需包含修饰键，例如 CommandOrControl+Shift+L）`,
      };
    }

    const normalized = normalizeAccelerator(trimmed);
    for (const entry of this.live.values()) {
      if (entry.id === trimmedId) {
        continue;
      }
      if (normalizeAccelerator(entry.accelerator) === normalized) {
        return {
          ok: false,
          error: `快捷键 ${trimmed} 已被「${entry.id}」占用，请换一个组合`,
        };
      }
    }

    const previous = this.live.get(trimmedId);
    if (previous && normalizeAccelerator(previous.accelerator) === normalized) {
      // Same combo: only the handler changes, nothing to re-register.
      previous.handler = handler;
      return { ok: true, id: trimmedId, accelerator: previous.accelerator };
    }

    // Release ONLY this id's old accelerator — other modules keep theirs.
    if (previous) {
      this.adapter.unregister(previous.accelerator);
      this.live.delete(trimmedId);
    }

    const registered = this.adapter.register(trimmed, handler);
    if (!registered) {
      if (previous) {
        // Roll back so the feature keeps working with its old combo.
        if (this.adapter.register(previous.accelerator, previous.handler)) {
          this.live.set(trimmedId, previous);
        } else {
          // Even the old combo is impossible now; report both facts.
          return {
            ok: false,
            error:
              `快捷键 ${trimmed} 注册失败：已被系统或其他程序占用，` +
              `且原组合 ${previous.accelerator} 已无法恢复，请重新设置`,
          };
        }
      }
      return {
        ok: false,
        error: `快捷键 ${trimmed} 注册失败：已被系统或其他程序占用，请换一个组合`,
      };
    }

    this.live.set(trimmedId, { id: trimmedId, accelerator: trimmed, handler });
    return { ok: true, id: trimmedId, accelerator: trimmed };
  }

  /** Drop exactly one id (its accelerator is unregistered). Unknown ids are a no-op. */
  unregister(id: string): void {
    if (this.disposed) {
      return;
    }
    const entry = this.live.get(id);
    if (!entry) {
      return;
    }
    this.adapter.unregister(entry.accelerator);
    this.live.delete(id);
  }

  /**
   * Sync one module's hotkeys as a group (`prefix` such as `shot`).
   *
   * Entry keys may be full ids (`shot:region`) or bare suffixes (`region`,
   * normalised to `shot:region`). An id in this group that is ABSENT from
   * `entries` is left alone; an id explicitly mapped to `null` / `""` is
   * unregistered (so the request can tell "leave it" apart from "clear it").
   * Other groups and the launcher are never touched.
   *
   * Everything requested is staged first: the ids in the request release their
   * current bindings, then the new ones register, so an intra-group swap is not
   * reported as a self-conflict. A rejected id gets its previous accelerator
   * back. Pass `defaultHandler` when entries carry no handler of their own.
   */
  syncGroup(
    prefix: string,
    entries: HotkeySyncEntries,
    defaultHandler?: (id: string) => () => void,
  ): Record<string, HotkeyRegisterResult> {
    const groupPrefix = `${prefix.replace(/:+$/, "")}:`;
    const results: Record<string, HotkeyRegisterResult> = {};
    if (this.disposed) {
      for (const key of Object.keys(entries)) {
        const id = this.groupId(groupPrefix, key);
        results[id] = { ok: false, error: "热键注册表已释放，无法再注册快捷键" };
      }
      return results;
    }

    // 1) Normalise the request into { id -> accelerator ("" = clear) + handler }.
    const requested = new Map<
      string,
      { accelerator: string; handler?: () => void }
    >();
    for (const [key, value] of Object.entries(entries)) {
      const id = this.groupId(groupPrefix, key);
      if (typeof value === "string" || value === null) {
        requested.set(id, { accelerator: typeof value === "string" ? value.trim() : "" });
      } else {
        requested.set(id, {
          accelerator: value.accelerator?.trim() ?? "",
          handler: value.handler,
        });
      }
    }

    // 2) Capture what every requested id holds right now, then release those
    //    bindings so an intra-group swap is not reported as a self-conflict.
    //    Only ids in this request are touched — other modules keep their keys.
    const previous = new Map<string, LiveHotkey>();
    for (const id of requested.keys()) {
      const current = this.live.get(id);
      if (!current) {
        continue;
      }
      previous.set(id, current);
      this.adapter.unregister(current.accelerator);
      this.live.delete(id);
    }

    // 3) Apply the target state. Accelerators already claimed during this batch
    //    are tracked locally; a failure restores that id's previous binding.
    const claimed = new Set<string>();
    const restore = (id: string): void => {
      const prior = previous.get(id);
      if (!prior || this.live.has(id)) {
        return;
      }
      const normalized = normalizeAccelerator(prior.accelerator);
      if (claimed.has(normalized)) {
        return;
      }
      if (this.adapter.register(prior.accelerator, prior.handler)) {
        claimed.add(normalized);
        this.live.set(id, prior);
      }
    };

    for (const [id, spec] of requested) {
      const accelerator = spec.accelerator;
      if (!accelerator) {
        results[id] = { ok: true, id, accelerator: "" };
        continue;
      }
      const handler = spec.handler ?? defaultHandler?.(id);
      if (!handler) {
        results[id] = { ok: false, error: `热键「${id}」缺少回调，无法注册` };
        restore(id);
        continue;
      }
      if (!isValidAccelerator(accelerator)) {
        results[id] = {
          ok: false,
          error: `快捷键格式无效：${accelerator}（需包含修饰键，例如 CommandOrControl+Shift+L）`,
        };
        restore(id);
        continue;
      }
      const normalized = normalizeAccelerator(accelerator);
      if (claimed.has(normalized)) {
        results[id] = {
          ok: false,
          error: `快捷键 ${accelerator} 已被本次同步中的其他热键占用，请换一个组合`,
        };
        restore(id);
        continue;
      }
      const result = this.register(id, accelerator, handler);
      results[id] = result;
      if (result.ok) {
        claimed.add(normalized);
      } else {
        restore(id);
      }
    }

    return results;
  }

  /** Quit-time teardown: the ONLY method that clears every hotkey. */
  dispose(): void {
    if (this.disposed) {
      return;
    }
    for (const entry of this.live.values()) {
      this.adapter.unregister(entry.accelerator);
    }
    this.live.clear();
    this.disposed = true;
  }

  /** `shot` + `region` → `shot:region`; a full id passes through unchanged. */
  private groupId(groupPrefix: string, key: string): string {
    const trimmed = key.trim();
    return trimmed.startsWith(groupPrefix) ? trimmed : `${groupPrefix}${trimmed}`;
  }
}
