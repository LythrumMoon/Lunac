/**
 * Unified Toolbox plugin combining OCR, File Convert and Memo into one clean
 * 3-tab surface so Launcher & Settings stay focused on 5 flagship modules.
 *
 * Bug 10: the window uses the shared draggable WindowHeader (pin / minimize /
 * close) exactly like the AI assistant, and the inner OcrWindow / ConvertWindow
 * surfaces drop their own duplicate title bars.
 */

import { useCallback, useEffect, useState } from "react";

import { WindowHeader } from "../../components/WindowHeader";
import { ConvertWindow } from "./ConvertWindow";
import { MemoWindow } from "./MemoWindow";
import { OcrWindow } from "./OcrWindow";
import { ScreenshotPane } from "./ScreenshotPane";

export type ToolboxTab = "ocr" | "convert" | "memo" | "screenshot";

const TOOLBOX_TABS: ReadonlyArray<{ id: ToolboxTab; label: string }> = [
  { id: "screenshot", label: "截屏" },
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
  return (
    value === "ocr" || value === "convert" || value === "memo" || value === "screenshot"
  );
}

export function ToolboxWindow({ initialTab = "ocr", initialFiles = [] }: ToolboxWindowProps) {
  const [tab, setTab] = useState<ToolboxTab>(initialTab);
  const [files, setFiles] = useState<string[]>(initialFiles);

  /** 模块 5：只有文件才进附件列表；标签页按 `isToolboxTab` 校验。 */
  const applyPrefill = useCallback(
    (payload: { tab?: unknown; files?: unknown } | null | undefined) => {
      if (!payload) {
        return;
      }
      if (isToolboxTab(payload.tab)) {
        setTab(payload.tab);
      }
      if (Array.isArray(payload.files)) {
        setFiles(payload.files.filter((item): item is string => typeof item === "string"));
      }
    },
    [],
  );

  // The launcher broadcasts `lunac:toolbox` when a smart row is activated; the
  // toolbox window may already be open, so the event drives both tab and files.
  useEffect(() => {
    const onRequest = (event: Event) => {
      applyPrefill((event as CustomEvent<{ tab?: unknown; files?: unknown }>).detail);
    };
    window.addEventListener("lunac:toolbox", onRequest);
    return () => window.removeEventListener("lunac:toolbox", onRequest);
  }, [applyPrefill]);

  // 模块 5：工具箱与 Launcher 是独立窗口，跨窗口交接走主进程直传——
  // 已就绪时直接收到事件，冷启动时这里拉取暂存的那一份并消费一次。
  useEffect(() => {
    let cancelled = false;
    const pending = window.lunac?.consumeToolboxPrefill?.();
    if (pending && typeof pending.then === "function") {
      pending
        .then((payload) => {
          if (!cancelled && payload) {
            applyPrefill(payload);
          }
        })
        .catch(() => {});
    }
    const off = window.lunac?.onToolboxPrefill?.((payload) => applyPrefill(payload));
    return () => {
      cancelled = true;
      off?.();
    };
  }, [applyPrefill]);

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
        {tab === "screenshot" ? (
          <ScreenshotPane
            showHead={false}
            onSendToOcr={(path) => {
              // 直达 OCR：把截屏路径交给 OCR 页并切过去，无需用户再挑一次图。
              setFiles([path]);
              setTab("ocr");
            }}
          />
        ) : null}
        {tab === "ocr" ? <OcrWindow imagePath={files[0]} showHead={false} /> : null}
        {tab === "convert" ? <ConvertWindow initialFiles={files} showHead={false} /> : null}
        {tab === "memo" ? <MemoWindow showHead={false} /> : null}
      </div>
    </section>
  );
}
