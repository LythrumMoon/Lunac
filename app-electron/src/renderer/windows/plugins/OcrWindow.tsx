/**
 * Dual-track OCR window (EM-20): local WinRT / cloud AI Vision, image preview,
 * track segmented control, engine receipt and copy result.
 *
 * P0: every action has a built-in `lunac-daemon` fallback, so the window works
 * standalone while the optional props still win when a host passes them (tests,
 * launcher hand-offs). Daemon routes live in `lunac-daemon/src/routes/tools_misc.rs`:
 * `GET /api/tools/ocr/status`, `POST /api/tools/ocr/recognize`.
 */

import { useEffect, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";
import type { FilePickerModal as FilePickerComponent } from "../chat/FilePickerModal";
import type { loadConvertPickerEntries as LoadPickerEntries } from "./ConvertWindow";

export type OcrTrack = "winrt" | "vision";

export interface OcrResult {
  text?: string;
  lines?: string[];
  engine?: string;
  elapsedMs?: number;
  error?: string;
}

export const OCR_TRACK_LABEL: Record<OcrTrack, string> = {
  winrt: "本地极速 (WinRT)",
  vision: "高精度云端 (AI Vision)",
};

export function ocrEngineLabel(engine: string | undefined): string {
  switch ((engine ?? "").trim().toLowerCase()) {
    case "winrt":
      return "WinRT";
    case "vision":
    case "cloud":
      return "AI Vision";
    default:
      return (engine ?? "").trim();
  }
}

export function formatOcrElapsed(ms: number | undefined): string {
  if (!ms || ms <= 0) {
    return "";
  }
  return ms < 1000 ? `${ms}ms` : `${(ms / 1000).toFixed(1)}s`;
}

export function ocrReceipt(track: OcrTrack, result: OcrResult): string {
  const engine = ocrEngineLabel(result.engine) || ocrEngineLabel(track);
  const elapsed = formatOcrElapsed(result.elapsedMs);
  return elapsed ? `${engine} · ${elapsed}` : engine;
}

/** `GET /api/tools/ocr/status` payload, flattened to the fields we render. */
export interface OcrEngineStatus {
  installed?: boolean;
  engine?: string;
  version?: string;
  languages?: string[];
  [key: string]: unknown;
}

export const OCR_STATUS_ROUTE = "/api/tools/ocr/status";
export const OCR_RECOGNIZE_ROUTE = "/api/tools/ocr/recognize";

type OcrHost = {
  getJson?: <T>(route: string) => Promise<T>;
  postJson?: <T>(route: string, body: unknown) => Promise<T>;
  invoke?: <T>(channel: string, ...args: unknown[]) => Promise<T>;
};

function lunacHost(): OcrHost | undefined {
  return window.lunac as OcrHost | undefined;
}

/** One daemon GET; `daemonBridge` resolves the loopback handshake + Bearer. */
export async function getDaemonJson<T>(route: string): Promise<T> {
  return daemonGetJson<T>(route);
}

/** One daemon POST; `daemonBridge` resolves the loopback handshake + Bearer. */
export async function postDaemonJson<T>(
  route: string,
  body: Record<string, unknown>,
): Promise<T> {
  return daemonPostJson<T>(route, body);
}

/** Reads the engine status, tolerating a missing daemon (returns `null`). */
export async function loadOcrStatus(): Promise<OcrEngineStatus | null> {
  try {
    const payload = await getDaemonJson<{ status?: OcrEngineStatus }>(OCR_STATUS_ROUTE);
    const status = payload?.status;
    return status && typeof status === "object" ? status : null;
  } catch {
    return null;
  }
}

/** Compact one-line engine status for the result header. */
export function ocrStatusLabel(status: OcrEngineStatus | null | undefined): string {
  if (!status) {
    return "本地极速 (WinRT) · 零下载 · 中/英/日/韩/俄";
  }
  const languages = (status.languages ?? []).filter(Boolean).slice(0, 4).join("/");
  const engine = ocrEngineLabel(typeof status.engine === "string" ? status.engine : "winrt");
  const suffix = languages ? ` · ${languages}` : "";
  return status.installed === false
    ? `${engine} 未安装${suffix} · 可切换到云端轨道`
    : `${engine} 已就绪${suffix}`;
}

type PickModule = {
  FilePickerModal: typeof FilePickerComponent;
  loadConvertPickerEntries: typeof LoadPickerEntries;
};

/** Loaded lazily so a headless test render never needs the daemon fs bridge. */
async function loadPickerModule(): Promise<PickModule> {
  const [picker, convert] = await Promise.all([
    import("../chat/FilePickerModal"),
    import("./ConvertWindow"),
  ]);
  return {
    FilePickerModal: picker.FilePickerModal,
    loadConvertPickerEntries: convert.loadConvertPickerEntries,
  };
}

/** Splits a path into `[dir, leaf]`, keeping the separator style of the input. */
function splitDir(path: string): [string, string] {
  const clean = path.replace(/[\\/]+$/, "");
  const index = Math.max(clean.lastIndexOf("\\"), clean.lastIndexOf("/"));
  if (index < 0) {
    return ["", clean];
  }
  return [clean.slice(0, index), clean.slice(index + 1)];
}

const IMAGE_PATH_RE = /\.(png|jpe?g|bmp|webp|gif|tiff?)$/i;

export interface OcrWindowProps {
  imagePath?: string;
  result?: OcrResult;
  track?: OcrTrack;
  status?: string;
  busy?: boolean;
  onTrackChange?: (track: OcrTrack) => void;
  onPickFile?: () => void;
  onScreenshot?: () => void;
  onClipboard?: () => void;
  onRecognize?: () => void;
  onCopy?: (text: string) => void;
  onClose?: () => void;
  /** Bug 10: inside the toolbox the shared WindowHeader owns the title bar. */
  showHead?: boolean;
}

export function OcrWindow({
  imagePath = "",
  result = {},
  track: initialTrack = "winrt",
  status,
  busy = false,
  onTrackChange,
  onPickFile,
  onScreenshot,
  onClipboard,
  onRecognize,
  onCopy,
  onClose,
  showHead = true,
}: OcrWindowProps) {
  const [track, setTrack] = useState<OcrTrack>(initialTrack);
  const [pickedPath, setPickedPath] = useState("");
  const [localResult, setLocalResult] = useState<OcrResult | null>(null);
  const [engineStatus, setEngineStatus] = useState<OcrEngineStatus | null>(null);
  const [notice, setNotice] = useState("");
  const [working, setWorking] = useState(false);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [filePicker, setFilePicker] = useState<PickModule | null>(null);
  const [lastDir, setLastDir] = useState("");

  // Zero-copy: an external `imagePath` prop always wins when a host supplies it.
  const sourcePath = imagePath || pickedPath;
  const activeResult = localResult ?? result;
  const text = activeResult.text ?? activeResult.lines?.join("\n") ?? "";
  const isBusy = busy || working;
  const receipt = activeResult.error
    ? `失败: ${activeResult.error}`
    : ocrReceipt(track, activeResult);
  const statusLabel = status ?? ocrStatusLabel(engineStatus);

  useEffect(() => {
    let cancelled = false;
    void loadOcrStatus().then((next) => {
      if (!cancelled) {
        setEngineStatus(next);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const chooseTrack = (next: OcrTrack) => {
    setTrack(next);
    onTrackChange?.(next);
  };

  const applyPayload = (payload: OcrResult) => {
    setLocalResult({
      text: payload.text ?? "",
      lines: payload.lines ?? [],
      engine: payload.engine,
      elapsedMs: payload.elapsedMs,
      error: payload.error,
    });
  };

  const recognize = async (path: string, mode: OcrTrack) => {
    if (!path) {
      return;
    }
    setWorking(true);
    setNotice("");
    try {
      applyPayload(await postDaemonJson<OcrResult>(OCR_RECOGNIZE_ROUTE, { path, mode }));
    } catch (error) {
      applyPayload({
        text: "",
        lines: [],
        error: error instanceof Error ? error.message : "识别失败",
      });
    } finally {
      setWorking(false);
    }
  };

  const pickFile = () => {
    if (onPickFile) {
      onPickFile();
      return;
    }
    if (!filePicker) {
      void loadPickerModule()
        .then((module) => {
          setFilePicker(module);
          setPickerOpen(true);
        })
        .catch(() => setNotice("文件选择器加载失败"));
      return;
    }
    setPickerOpen(true);
  };

  const screenshot = async () => {
    if (onScreenshot) {
      onScreenshot();
      return;
    }
    // The daemon has no screen-capture route yet; the main process does, so the
    // bridge is asked first and anything unsupported degrades to a notice.
    const host = lunacHost();
    if (!host?.invoke) {
      setNotice("当前环境不支持截屏识别，请先截屏再使用识别剪贴板");
      return;
    }
    setWorking(true);
    try {
      const saved = await host.invoke<string | undefined>("lunac:screenshot:capture");
      if (saved) {
        setPickedPath(saved);
        await recognize(saved, track);
      } else {
        setNotice("截屏已取消");
      }
    } catch (error) {
      setNotice(error instanceof Error ? error.message : "截屏失败");
    } finally {
      setWorking(false);
    }
  };

  const useClipboard = async () => {
    if (onClipboard) {
      onClipboard();
      return;
    }
    setNotice("");
    let blob: Blob | null = null;
    try {
      const items = await navigator.clipboard?.read?.();
      for (const item of items ?? []) {
        const image = item.types.find((type) => type.startsWith("image/"));
        if (image) {
          blob = await item.getType(image);
          break;
        }
      }
    } catch {
      blob = null;
    }
    if (!blob) {
      // A file copied in Explorer puts its absolute path in the text clipboard.
      try {
        const copied = await navigator.clipboard?.readText?.();
        const path = (copied ?? "").trim().replace(/^"|"$/g, "");
        if (path && IMAGE_PATH_RE.test(path)) {
          setPickedPath(path);
          setLastDir(splitDir(path)[0]);
          await recognize(path, track);
          return;
        }
      } catch {
        // Clipboard access can be refused outright.
      }
      setNotice("剪贴板里没有图片");
      return;
    }
    const dataUrl = await new Promise<FileReader>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader);
      reader.onerror = () => reject(new Error("读取剪贴板图片失败"));
      reader.readAsDataURL(blob as Blob);
    }).then(
      (reader) => String(reader.result ?? ""),
      () => "",
    );
    if (!dataUrl) {
      setNotice("剪贴板图片读取失败");
      return;
    }
    setWorking(true);
    try {
      const payload = await postDaemonJson<OcrResult & { path?: string }>(OCR_RECOGNIZE_ROUTE, {
        dataUrl,
        mode: track,
      });
      if (payload.path) {
        setPickedPath(payload.path);
      }
      applyPayload(payload);
    } catch (error) {
      applyPayload({
        text: "",
        lines: [],
        error: error instanceof Error ? error.message : "识别失败",
      });
    } finally {
      setWorking(false);
    }
  };

  const startRecognize = async () => {
    if (onRecognize) {
      onRecognize();
      return;
    }
    await recognize(sourcePath, track);
  };

  const copyResult = async () => {
    if (onCopy) {
      onCopy(text);
      return;
    }
    try {
      await navigator.clipboard?.writeText?.(text);
      setNotice("已复制");
    } catch {
      setNotice("复制失败");
    }
  };

  const Picker = filePicker?.FilePickerModal;
  const loadEntries = filePicker?.loadConvertPickerEntries;

  return (
    <section className="lunac-ocr" aria-label="OCR 识别">
      {showHead ? (
        <header className="lunac-ocr__head">
          <span className="lunac-settings-window__title">OCR 识别</span>
          <span className="lunac-settings-pane__spacer" />
          {onClose ? (
            <button type="button" className="lunac-settings-window__close" aria-label="关闭 OCR" onClick={onClose}>
              ×
            </button>
          ) : null}
        </header>
      ) : null}
      <div className="lunac-ocr__body">
        <div className="lunac-ocr__left">
          <div className="lunac-ocr__preview">
            {sourcePath ? (
              <img src={sourcePath.startsWith("file:") ? sourcePath : `file:///${sourcePath.replace(/\\/g, "/")}`} alt="待识别图片" />
            ) : (
              <span>暂无图片</span>
            )}
          </div>
          <div className="lunac-ocr__actions">
            <button type="button" className="lunac-settings-button" onClick={() => void screenshot()}>
              截屏识别
            </button>
            <button type="button" className="lunac-settings-button" onClick={() => void useClipboard()}>
              识别剪贴板
            </button>
            <button type="button" className="lunac-settings-button" onClick={pickFile}>
              选择文件
            </button>
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!sourcePath || isBusy}
              onClick={() => void startRecognize()}
            >
              {isBusy ? "识别中…" : "开始识别"}
            </button>
          </div>
        </div>

        <div className="lunac-ocr__right">
          <div className="lunac-ocr__tracks" role="group" aria-label="识别轨道">
            {(["winrt", "vision"] as OcrTrack[]).map((item) => (
              <button
                key={item}
                type="button"
                className="lunac-settings-button"
                data-active={track === item ? "true" : "false"}
                aria-pressed={track === item}
                onClick={() => chooseTrack(item)}
              >
                {OCR_TRACK_LABEL[item]}
              </button>
            ))}
          </div>
          <div className="lunac-ocr__status" role="status">
            {notice ? `${receipt} · ${notice}` : receipt}
          </div>
          <div className="lunac-ocr__result-head">
            <span>{statusLabel}</span>
            <span className="lunac-settings-pane__spacer" />
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!text}
              onClick={() => void copyResult()}
            >
              复制结果
            </button>
          </div>
          <textarea
            className="lunac-ocr__text"
            aria-label="识别结果"
            readOnly
            placeholder="识别结果显示在这里…"
            value={text}
          />
        </div>
      </div>

      {Picker && loadEntries ? (
        <Picker
          open={pickerOpen}
          title="选择图片"
          initialPath={lastDir}
          loadEntries={loadEntries}
          directoryMode={false}
          multiSelect={false}
          allowFolders={false}
          pickMode="file"
          onClose={() => setPickerOpen(false)}
          onAttach={(entries) => {
            const entry = entries[0];
            if (entry?.path) {
              setPickedPath(entry.path);
              setLastDir(splitDir(entry.path)[0]);
              setNotice("");
            }
            setPickerOpen(false);
          }}
        />
      ) : null}
    </section>
  );
}
