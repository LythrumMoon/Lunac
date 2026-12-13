/**
 * R3 (2026-12-09): window / process → plugin scope attribution.
 *
 * The daemon (Rust) already owns `logs/plugins/<plugin_id>/` and the unified
 * `logs/crashes/crash-<ts>-<plugin_id>.json` ledger. Electron's crash handlers
 * use exactly the same ids so a renderer exception, a `render-process-gone`
 * event and a Rust panic can all be traced back to the same plugin.
 */

/** Stable plugin ids shared with `crates/lunac-core/src/log.rs` (`PLUGIN_SCOPES`). */
export const PLUGIN_SCOPES = [
  "app",
  "ai",
  "music",
  "tuning",
  "pet",
  "proxy",
  "market",
] as const;

/** Normalize an arbitrary id to a safe `logs/plugins/<id>/` directory name. */
export function normalizePluginId(raw: unknown): string {
  const text = typeof raw === "string" ? raw.trim().toLowerCase() : "";
  if ((PLUGIN_SCOPES as readonly string[]).includes(text)) {
    return text;
  }
  const cleaned = text.replace(/[^a-z0-9_-]/g, "").slice(0, 64);
  return cleaned || "app";
}

/**
 * Attribute a window kind to a plugin.
 *
 * `chat` belongs to the AI plugin, `music` / `music-queue` to music,
 * `pet` / `pet-console` to pet. Explicit plugin windows carry `plugin:<id>`;
 * the launcher / settings / preview and unknown kinds are the app shell.
 */
export function pluginScopeForWindowKind(kind: string | undefined | null): string {
  const value = (kind ?? "").trim();
  if (!value) {
    return "app";
  }
  switch (value) {
    case "chat":
      return "ai";
    case "music":
    case "music-queue":
      return "music";
    case "pet":
    case "pet-console":
      return "pet";
    case "proxy":
      return "proxy";
    case "market":
      return "market";
    default:
      if (value.startsWith("plugin:")) {
        return normalizePluginId(value.slice("plugin:".length));
      }
      return "app";
  }
}
