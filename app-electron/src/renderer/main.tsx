import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";

import "./styles/tokens.css";
import { themeStore } from "./stores/themeStore";

themeStore.applyToDocument();

function App() {
  const [status, setStatus] = useState("connecting to lunac-daemon...");
  const [visible, setVisible] = useState(true);

  useEffect(() => {
    let cancelled = false;
    const api = window.lunac;
    if (api) {
      void api.getDaemon().then((daemon) => {
        if (cancelled) {
          return;
        }
        setStatus(daemon ? `lunac-daemon :${daemon.port}` : "lunac-daemon unavailable");
      });
    } else {
      setStatus("lunac-daemon unavailable");
    }
    const kind = api?.windowKind ?? "";
    const off = api?.onWindowVisibility((payload) => {
      if (payload.kind === kind) {
        setVisible(payload.visible);
      }
    });
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  return (
    <main style={{ fontFamily: "system-ui, sans-serif", padding: 24, color: "#eceef2", background: "#1a1b1e", minHeight: "100vh" }}>
      <h1 style={{ fontSize: 20, margin: 0 }}>Lunac</h1>
      <p style={{ color: "#9ca0aa" }}>{status}</p>
      <p style={{ color: "#9ca0aa" }}>{visible ? "window visible" : "window hidden"}</p>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
