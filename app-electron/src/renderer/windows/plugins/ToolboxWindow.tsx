/**
 * Unified Toolbox plugin combining OCR, File Convert and Memo into one clean
 * 3-tab surface so Launcher & Settings stay focused on 5 flagship modules.
 *
 * Bug 10: the window uses the shared draggable WindowHeader (pin / minimize /
 * close) exactly like the AI assistant, and the inner OcrWindow / ConvertWindow
 * surfaces drop their own duplicate title bars.
 */

import { useEffect, useState } from "react";

import { WindowHeader } from "../../components/WindowHeader";
import { ConvertWindow } from "./ConvertWindow";
import { MemoWindow } from "./MemoWindow";
import { OcrWindow } from "./OcrWindow";

export type ToolboxTab = "ocr" | "convert" | "memo";

const TOOLBOX_TABS: ReadonlyArray<{ id: ToolboxTab; label: string }> = [
  { id: "ocr", label: "文字识别 OCR" },
  { id: "convert", label: "格式转换" },
  { id: "memo", label: "随手便签" },
];

export interface ToolboxWindowProps {
  initialTab?: ToolboxTab;
  /** Attachment handed over from the launcher smart rows (Bug 4 / Bug 8). */
  initialFiles?: string[];
}

function isToolboxTab(value: unknown): value is ToolboxTab {
  return value === "ocr" || value === "convert" || value === "memo";
}

export function ToolboxWindow({ initialTab = "ocr", initialFiles = [] }: ToolboxWindowProps) {
  const [tab, setTab] = useState<ToolboxTab>(initialTab);
  const [files, setFiles] = useState<string[]>(initialFiles);

  // The launcher broadcasts `lunac:toolbox` when a smart row is activated; the
  // toolbox window may already be open, so the event drives both tab and files.
  useEffect(() => {
    const onRequest = (event: Event) => {
      const detail = (event as CustomEvent<{ tab?: unknown; files?: unknown }>).detail;
      if (!detail) {
        return;
      }
      if (isToolboxTab(detail.tab)) {
        setTab(detail.tab);
      }
      if (Array.isArray(detail.files)) {
        setFiles(detail.files.filter((item): item is string => typeof item === "string"));
      }
    };
    window.addEventListener("lunac:toolbox", onRequest);
    return () => window.removeEventListener("lunac:toolbox", onRequest);
  }, []);

  return (
    <section className="lunac-toolbox" aria-label="效率工具箱">
      <WindowHeader title="效率工具箱" />
      <header className="lunac-toolbox__head">
        <nav className="lunac-toolbox__tabs" role="tablist" aria-label="工具箱标签">
          {TOOLBOX_TABS.map((item) => (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={tab === item.id}
              className="lunac-toolbox__tab"
              data-active={tab === item.id ? "true" : "false"}
              onClick={() => setTab(item.id)}
            >
              {item.label}
            </button>
          ))}
        </nav>
      </header>
      <div className="lunac-toolbox__body">
        {tab === "ocr" ? <OcrWindow imagePath={files[0]} showHead={false} /> : null}
        {tab === "convert" ? <ConvertWindow initialFiles={files} showHead={false} /> : null}
        {tab === "memo" ? <MemoWindow showHead={false} /> : null}
      </div>
    </section>
  );
}
