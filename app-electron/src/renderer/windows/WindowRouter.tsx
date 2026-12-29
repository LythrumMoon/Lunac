/**
 * Renderer-side window router: mounts each surface and wires it to the live
 * `lunac-daemon` HTTP/WS client (VP-01).
 *
 * Slice B6: the chat surface is composed in `./router/ChatHost.tsx` out of the
 * `useChat*` hooks, and every helper / host module that used to live in this
 * file now sits under `./router/`. This file is the route table plus the lazy
 * window chunks; everything it exported before the split is re-exported below,
 * so existing importers and tests keep working unchanged.
 */

import { lazy, Suspense } from "react";

import { ChatHost } from "./router/ChatHost";
import { WindowLoading } from "./router/hostShared";
import { LauncherHost } from "./router/LauncherHost";
import { PetHost } from "./router/PetHost";
import { PluginHost } from "./router/PluginHost";
import { PreviewHost } from "./router/PreviewHost";
import { SettingsHost } from "./router/SettingsHost";
import { pluginIdOf, routeWindow } from "./windowRoutes";

/*
 * Compatibility re-exports: the pure helpers, the hosts and the chat hooks are
 * all public surface of the router module (tests and other windows import them
 * from here), so each `./router/*` module is star-exported through this entry.
 */
export * from "./router/agentEventHelpers";
export * from "./router/ChatHost";
export * from "./router/hostShared";
export * from "./router/LauncherHost";
export * from "./router/PetHost";
export * from "./router/PluginHost";
export * from "./router/PreviewHost";
export * from "./router/sessionHelpers";
export * from "./router/SettingsHost";
export * from "./router/useChatAgentStream";
export * from "./router/useChatCoreState";
export * from "./router/useChatPreviewBridge";
export * from "./router/useChatSessionLibrary";
export * from "./router/useChatSettingsBridge";
export * from "./router/useChatTelemetry";
export * from "./router/useChatTurnActions";

/*
 * Code splitting (module 1): the entry chunk keeps only the launcher / chat
 * shells. Every heavy plugin window, settings surface and preview pane below is
 * a `lazy()` component, so each one ships as its own chunk and is requested the
 * first time the router (or the chat window) actually mounts it. Business code
 * is NOT split further than this: one chunk per window surface.
 */
const MusicWindow = lazy(() =>
  import("./plugins/MusicWindow").then((m) => ({ default: m.MusicWindow })),
);
const MusicQueueWindow = lazy(() =>
  import("./plugins/MusicQueueWindow").then((m) => ({ default: m.MusicQueueWindow })),
);
const ThemeEditorWindow = lazy(() =>
  import("./settings/ThemeEditorWindow").then((m) => ({ default: m.ThemeEditorWindow })),
);
const DetachedPreviewWindow = lazy(() =>
  import("./preview/DetachedPreviewWindow").then((m) => ({ default: m.DetachedPreviewWindow })),
);

/*
 * Warm-up: the chat shell toggles its preview panel and terminal host on a
 * click. Pulling those two chunks in parallel with the chat shell keeps the
 * first click instant; separate windows (music / market / tuning ...) stay
 * strictly on demand. Failures are irrelevant: the route loads on demand.
 */
void import("./preview/PreviewPanel").catch(() => undefined);
void import("./preview/TerminalView").catch(() => undefined);

export function WindowRouter({ kind, pluginId }: { kind: string; pluginId?: string }) {
  const route = routeWindow(kind);
  switch (route) {
    case "launcher":
      return <LauncherHost />;
    case "chat":
      return <ChatHost />;
    case "settings":
      return <SettingsHost />;
    case "theme-editor":
      return (
        <Suspense fallback={<WindowLoading />}>
          <ThemeEditorWindow />
        </Suspense>
      );
    case "pet-console":
      return <PetHost />;
    case "preview":
      return <PreviewHost />;
    case "preview-detached":
      return (
        <Suspense fallback={<WindowLoading />}>
          <DetachedPreviewWindow />
        </Suspense>
      );
    case "music":
      return (
        <Suspense fallback={<WindowLoading />}>
          <MusicWindow />
        </Suspense>
      );
    case "music-queue":
      return (
        <Suspense fallback={<WindowLoading />}>
          <MusicQueueWindow />
        </Suspense>
      );
    case "plugin-console":
      return <PluginHost id={pluginId ?? pluginIdOf(kind)} />;
    case "memo":
    case "ocr":
    case "convert":
    case "proxy":
    case "tuning":
    case "market":
      return <PluginHost id={route} />;
    default:
      return <LauncherHost />;
  }
}
