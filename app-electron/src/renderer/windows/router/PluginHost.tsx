/**
 * `PluginHost` — resolves a plugin window id to its lazily loaded chunk and
 * wraps the whole switch in a single Suspense boundary. Lifted verbatim out
 * of `WindowRouter.tsx` (Step 5, lossless).
 */

import { lazy, Suspense } from "react";

import { routeWindow } from "../windowRoutes";
import { PreviewPanel } from "./PreviewHost";
import { WindowLoading } from "./hostShared";

const MarketWindow = lazy(() =>
  import("../plugins/MarketWindow").then((m) => ({ default: m.MarketWindow })),
);
const DownloadCenterWindow = lazy(() =>
  import("../plugins/DownloadCenterWindow").then((m) => ({ default: m.DownloadCenterWindow })),
);
const MusicWindow = lazy(() =>
  import("../plugins/MusicWindow").then((m) => ({ default: m.MusicWindow })),
);
const PluginConsoleWindow = lazy(() =>
  import("../plugins/PluginConsoleWindow").then((m) => ({ default: m.PluginConsoleWindow })),
);
const ProxyWindow = lazy(() =>
  import("../plugins/ProxyWindow").then((m) => ({ default: m.ProxyWindow })),
);
const ToolboxWindow = lazy(() =>
  import("../plugins/ToolboxWindow").then((m) => ({ default: m.ToolboxWindow })),
);
const TuningWindow = lazy(() =>
  import("../plugins/TuningWindow").then((m) => ({ default: m.TuningWindow })),
);

export function PluginHost({ id }: { id: string }) {
  if (id === "toolbox") {
    return (
      <Suspense fallback={<WindowLoading />}>
        <ToolboxWindow initialTab="ocr" />
      </Suspense>
    );
  }
  const lazyWindow = pluginWindow(id);
  return <Suspense fallback={<WindowLoading />}>{lazyWindow}</Suspense>;
}

/** Inner plugin switch: wrapped in one Suspense boundary by `PluginHost`. */
function pluginWindow(id: string) {
  switch (routeWindow(`plugin:${id}`)) {
    case "memo":
      return <ToolboxWindow initialTab="memo" />;
    case "ocr":
      return <ToolboxWindow initialTab="ocr" />;
    case "convert":
      return <ToolboxWindow initialTab="convert" />;
    case "proxy":
      return <ProxyWindow />;
    case "tuning":
      return <TuningWindow />;
    case "market":
      return <MarketWindow />;
    case "download-center":
      return <DownloadCenterWindow />;
    case "music":
      return <MusicWindow />;
    case "preview":
      return <PreviewPanel />;
    default:
      return <PluginConsoleWindow pluginId={id} />;
  }
}
