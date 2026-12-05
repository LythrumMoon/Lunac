/**
 * Renderer-side window router: the single entry that mounts the surface for a
 * preload `windowKind`. The benchmark harness also feeds a synthetic token
 * stream into the real chat surface through this router.
 */

import { useEffect, useState } from "react";

import { ChatWindow } from "./chat/ChatWindow";
import type { ChatTurn } from "./chat/ChatStream";
import { LauncherWindow } from "./launcher/LauncherWindow";
import { PetConsole } from "./pet/PetConsole";
import { ConvertWindow } from "./plugins/ConvertWindow";
import { MarketWindow } from "./plugins/MarketWindow";
import { MemoWindow } from "./plugins/MemoWindow";
import { MusicWindow } from "./plugins/MusicWindow";
import { OcrWindow } from "./plugins/OcrWindow";
import { PluginConsoleWindow } from "./plugins/PluginConsoleWindow";
import { ProxyWindow } from "./plugins/ProxyWindow";
import { TuningWindow } from "./plugins/TuningWindow";
import { PreviewPanel } from "./preview/PreviewPanel";
import { SettingsWindow } from "./settings/SettingsWindow";
import { pluginIdOf, routeWindow } from "./windowRoutes";

function LauncherHost() {
  return <LauncherWindow results={[]} />;
}

function ChatHost() {
  const [turns, setTurns] = useState<ChatTurn[]>([]);
  const [value, setValue] = useState("");

  useEffect(() => {
    let buffer = "";
    let timer: number | null = null;
    const flush = () => {
      const delta = buffer;
      buffer = "";
      timer = null;
      if (!delta) {
        return;
      }
      setTurns((current) => {
        const last = current[current.length - 1];
        if (last && last.id === "benchmark" && !last.completed) {
          return [
            ...current.slice(0, -1),
            { ...last, revision: last.revision + 1, answer: last.answer + delta },
          ];
        }
        return [...current, { id: "benchmark", revision: 0, answer: delta }];
      });
    };
    // Coalesce incoming deltas to the 60ms tail cadence instead of repainting
    // once per transport packet.
    const off = window.lunac?.onBenchmarkStream((delta) => {
      buffer += delta;
      if (timer === null) {
        timer = window.setTimeout(flush, 60);
      }
    });
    return () => {
      off?.();
      if (timer !== null) {
        window.clearTimeout(timer);
      }
    };
  }, []);

  const send = (text: string) => {
    const prompt = text.trim();
    if (!prompt) {
      return;
    }
    setTurns((current) => [
      ...current,
      { id: `user-${Date.now()}`, revision: 0, user: prompt, answer: "" },
    ]);
    setValue("");
  };

  return (
    <ChatWindow
      sessionId="main"
      turns={turns}
      value={value}
      onChange={setValue}
      onSend={send}
    />
  );
}

function PetHost() {
  return <PetConsole />;
}

function PreviewHost() {
  return <PreviewPanel />;
}

function SettingsHost() {
  return <SettingsWindow />;
}

function PluginHost({ id }: { id: string }) {
  switch (routeWindow(`plugin:${id}`)) {
    case "memo":
      return <MemoWindow />;
    case "ocr":
      return <OcrWindow />;
    case "convert":
      return <ConvertWindow />;
    case "proxy":
      return <ProxyWindow />;
    case "tuning":
      return <TuningWindow />;
    case "market":
      return <MarketWindow />;
    case "music":
      return <MusicWindow />;
    case "preview":
      return <PreviewPanel />;
    default:
      return <PluginConsoleWindow pluginId={id} />;
  }
}

export function WindowRouter({ kind, pluginId }: { kind: string; pluginId?: string }) {
  const route = routeWindow(kind);
  switch (route) {
    case "launcher":
      return <LauncherHost />;
    case "chat":
      return <ChatHost />;
    case "settings":
      return <SettingsHost />;
    case "pet-console":
      return <PetHost />;
    case "preview":
      return <PreviewHost />;
    case "music":
      return <MusicWindow />;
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
