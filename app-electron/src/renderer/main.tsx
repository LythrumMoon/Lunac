import { createRoot } from "react-dom/client";

import "./styles/tokens.css";
import { themeStore } from "./stores/themeStore";
import { WindowRouter } from "./windows/WindowRouter";

themeStore.applyToDocument();

function App() {
  const kind = window.lunac?.windowKind ?? "launcher";
  return (
    <div className="lunac-shell" data-window-kind={kind}>
      <WindowRouter kind={kind} />
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
