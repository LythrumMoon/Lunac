import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";

import "./styles/tokens.css";
import "./styles/chat-wave-a1.css";
import "./styles/review-diff-context.css";
import "./styles/settings-ai-module4.css";
import "./styles/detached-preview.css";
import { themeStore } from "./stores/themeStore";
import { WindowRouter } from "./windows/WindowRouter";

themeStore.applyToDocument();

function readQueryParam(name: string): string | null {
  try {
    return new URLSearchParams(window.location.search).get(name);
  } catch {
    return null;
  }
}

function installBrowserQaBridgeIfNeeded(onNavigate: (kind: string) => void): void {
  if (window.lunac) {
    return;
  }
  const portRaw = readQueryParam("daemonPort");
  const token = readQueryParam("daemonToken") ?? "";
  const port = portRaw ? Number(portRaw) : 0;
  const handshake = Number.isFinite(port) && port > 0 && token ? { port, token, pid: 0 } : null;
  const initialKind = readQueryParam("window") ?? "launcher";

  (window as unknown as { lunac: unknown }).lunac = {
    getDaemon: async () => handshake,
    onWindowVisibility: () => () => {},
    openWindow: async (kind: string) => {
      onNavigate(kind);
      return true;
    },
    closeWindow: async () => {
      onNavigate("launcher");
      return true;
    },
    toggleWindow: async (kind: string) => {
      onNavigate(kind);
      return true;
    },
    onBenchmarkStream: () => () => {},
    platform: "win32",
    windowKind: initialKind,
  };
}

function App() {
  const [kind, setKind] = useState<string>(
    () => window.lunac?.windowKind ?? readQueryParam("window") ?? "launcher",
  );

  useEffect(() => {
    installBrowserQaBridgeIfNeeded((nextKind) => {
      setKind(nextKind);
    });
  }, []);

  installBrowserQaBridgeIfNeeded((nextKind) => {
    setKind(nextKind);
  });

  return (
    <div className="lunac-shell" data-window-kind={kind}>
      <WindowRouter kind={kind} />
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
