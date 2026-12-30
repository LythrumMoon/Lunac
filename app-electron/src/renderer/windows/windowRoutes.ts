/**
 * Maps a preload window kind to the React surface that owns it. Kept pure so
 * the router can be unit-tested without Electron.
 */

export type RoutedWindow =
  | "launcher"
  | "chat"
  | "settings"
  | "theme-editor"
  | "pet-console"
  | "preview"
  | "preview-detached"
  | "music"
  | "music-queue"
  | "memo"
  | "ocr"
  | "convert"
  | "proxy"
  | "tuning"
  | "market"
  | "download-center"
  | "plugin-console";

const PLUGIN_ROUTES: Record<string, RoutedWindow> = {
  preview: "preview",
  "preview-detached": "preview-detached",
  music: "music",
  memo: "memo",
  ocr: "ocr",
  convert: "convert",
  proxy: "proxy",
  tuning: "tuning",
  market: "market",
  "download-center": "download-center",
  runtime: "plugin-console",
  console: "plugin-console",
};

export function routeWindow(kind: string): RoutedWindow | null {
  switch (kind) {
    case "launcher":
    case "chat":
    case "settings":
    case "theme-editor":
      return kind;
    case "pet":
    case "pet-console":
      return "pet-console";
    case "preview":
    case "preview-detached":
    case "music":
    case "music-queue":
      return kind;
    default:
      break;
  }
  if (PLUGIN_ROUTES[kind]) {
    return PLUGIN_ROUTES[kind];
  }
  if (kind.startsWith("plugin:")) {
    const id = kind.slice("plugin:".length).trim();
    if (!id) {
      return null;
    }
    return PLUGIN_ROUTES[id] ?? "plugin-console";
  }
  return null;
}

export function pluginIdOf(kind: string): string {
  return kind.startsWith("plugin:") ? kind.slice("plugin:".length) : kind;
}
