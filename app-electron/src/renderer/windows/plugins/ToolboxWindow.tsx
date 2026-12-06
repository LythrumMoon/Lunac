/**
 * Unified Toolbox plugin combining OCR, File Convert and Memo into one clean
 * 3-tab surface so Launcher & Settings stay focused on 5 flagship modules.
 */

import { useState } from "react";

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
}

export function ToolboxWindow({ initialTab = "ocr" }: ToolboxWindowProps) {
  const [tab, setTab] = useState<ToolboxTab>(initialTab);

  return (
    <section className="lunac-toolbox" aria-label="效率工具箱">
      <header className="lunac-toolbox__head">
        <span className="lunac-toolbox__title">效率工具箱</span>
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
        {tab === "ocr" ? <OcrWindow /> : null}
        {tab === "convert" ? <ConvertWindow /> : null}
        {tab === "memo" ? <MemoWindow /> : null}
      </div>
    </section>
  );
}
