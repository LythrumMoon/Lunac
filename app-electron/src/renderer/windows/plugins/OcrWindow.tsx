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
import { MarketDownloadRing, useMarketInstallProgress } from "../../components/MarketDownloadRing";
import { FilePickerModal } from "../chat/FilePickerModal";
import { loadConvertPickerEntries } from "./ConvertWindow";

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

/**
 * Whether the optional offline engine pack is present. WinRT stays usable with
 * zero downloads, so a missing daemon reads as “already installed” and leaves
 * the enhanced-engine entry out of the way.
 */
export async function isOfflineOcrEngineInstalled(): Promise<boolean> {
  const payload = await daemonGetJson<{ entries?: Array<{ id?: string; installed?: boolean }> }>(
    "/api/market/installed",
  );
  const entries = Array.isArray(payload.entries) ? payload.entries : [];
  return entries.some((entry) => entry.id === OCR_ENGINE_PLUGIN_ID && entry.installed !== false);
}

export const OCR_STATUS_ROUTE = "/api/tools/ocr/status";
export const OCR_RECOGNIZE_ROUTE = "/api/tools/ocr/recognize";
/** Batch 6（OCR-1）：系统截屏浮层 → 剪贴板新图落盘 → 返回绝对路径。 */
export const OCR_CAPTURE_ROUTE = "/api/tools/ocr/capture";
/** The optional offline engine pack (`PaddleOCR-json`) lives in the market. */
export const OCR_ENGINE_PLUGIN_ID = "ocr";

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
  const [lastDir, setLastDir] = useState("");
  // `null` = still checking, so the download entry never flashes in.
  const [offlineEngine, setOfflineEngine] = useState<boolean | null>(null);
  const [engineNotice, setEngineNotice] = useState("");
  const live = useMarketInstallProgress(true);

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
    isOfflineOcrEngineInstalled()
      .then((installed) => {
        if (!cancelled) {
          setOfflineEngine(installed);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setOfflineEngine(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  /** One-click install of the enhanced offline engine (`PaddleOCR-json`). */
  const installOfflineEngine = () => {
    setEngineNotice("");
    void postDaemonJson<{ ok?: boolean; error?: string }>("/api/market/install", {
      id: OCR_ENGINE_PLUGIN_ID,
    })
      .then(async (payload) => {
        if (payload.ok === false) {
          throw new Error(payload.error || "安装未完成");
        }
        const installed = await isOfflineOcrEngineInstalled();
        setOfflineEngine(installed);
        if (!installed) {
          setEngineNotice("安装已结束，但引擎仍未就绪；可再试一次");
        }
      })
      .catch((error: unknown) => {
        console.error("[ocr] 安装增强离线引擎", error);
        setEngineNotice("这次没能装上；请检查网络后重试");
      });
  };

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
      // Batch 6（OCR-1）：空 `path` 送到后端只会换回 `400 path is required`，
      // 在本地就拦住并给出人话提示。
      setNotice("还没有可识别的图片，请先截屏、识别剪贴板或选择文件");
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
    setPickerOpen(true);
  };

  const screenshot = async () => {
    if (onScreenshot) {
      onScreenshot();
      return;
    }
    // Batch 6（OCR-1）：主进程**没有** `lunac:screenshot:capture` 这个通道，旧代码
    // `invoke` 它只会抛异常、按钮点了没反应。真实实现是 daemon 的
    // `POST /api/tools/ocr/capture`（拉起系统截屏浮层，等剪贴板出现新图片后落盘
    // 返回绝对路径）。拿不到路径 / 渠道不可用时给一句人话提示，绝不静默失败。
    setNotice("");
    setWorking(true);
    try {
      const payload = await postDaemonJson<{ ok?: boolean; path?: string; error?: string }>(
        OCR_CAPTURE_ROUTE,
        { timeoutMs: 20000 },
      );
      const path = typeof payload.path === "string" ? payload.path.trim() : "";
      if (path) {
        setPickedPath(path);
        setLastDir(splitDir(path)[0]);
        await recognize(path, track);
      } else {
        setNotice(
          (typeof payload.error === "string" && payload.error.trim()) ||
            "没有截到图片，请重试或先系统截屏再点「识别剪贴板」",
        );
      }
    } catch (error) {
      console.error("[ocr] 截屏识别", error);
      setNotice("没能拉起截屏识别；可先系统截屏，再点「识别剪贴板」");
    } finally {
      setWorking(false);
    }
  };

  /** Batch 6（OCR-1）：不带磁盘路径的剪贴板图片先经宿主落盘拿到绝对路径。 */
  const stageImageDataUrl = async (
    dataUrl: string,
    mime: string,
  ): Promise<string> => {
    const stage = (
      window.lunac as
        | {
            stageClipboardImage?: (payload: {
              data: string;
              mime: string;
            }) => Promise<string | null>;
          }
        | undefined
    )?.stageClipboardImage;
    if (typeof stage !== "function") {
      return "";
    }
    try {
      const staged = await stage({ data: dataUrl, mime });
      return typeof staged === "string" ? staged.trim() : "";
    } catch {
      return "";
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
      // Batch 6（OCR-1）：浏览器剪贴板读不到图（Chromium 拒绝读截图 DIB 时会
      // 走到这里），回退到 daemon 的原生剪贴板：它会把 CF_DIB / CF_BITMAP
      // 直接落盘成 `<cache>/media/clipboard/<hash>.bmp` 并给出绝对路径。
      setWorking(true);
      try {
        const native = await getDaemonJson<{
          images?: string[];
          files?: string[];
        }>("/api/core/clipboard").catch(() => null);
        const candidates = [...(native?.images ?? []), ...(native?.files ?? [])]
          .map((item) => (typeof item === "string" ? item.trim() : ""))
          .filter((item) => item && IMAGE_PATH_RE.test(item));
        const discovered = candidates[0] ?? "";
        if (discovered) {
          setPickedPath(discovered);
          setLastDir(splitDir(discovered)[0]);
          await recognize(discovered, track);
          return;
        }
      } catch {
        // Fall through to the plain notice below.
      } finally {
        setWorking(false);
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
    // Batch 6（OCR-1）：OCR 后端只认绝对路径（空 `path` 会得到
    // `400 path is required`）。截图 DIB / `.bmp` 剪贴板内容先在宿主侧落盘
    // 成真文件，拿到绝对路径后再送 OCR。
    const mime = (blob.type || "image/png").trim().toLowerCase();
    setWorking(true);
    try {
      const staged = await stageImageDataUrl(dataUrl, mime);
      if (!staged) {
        applyPayload({
          text: "",
          lines: [],
          error: "剪贴板图片没能写入临时文件，无法识别",
        });
        setNotice("剪贴板图片没能写入临时文件");
        return;
      }
      setPickedPath(staged);
      setLastDir(splitDir(staged)[0]);
      await recognize(staged, track);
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
          {offlineEngine === false ? (
            <section className="lunac-dependency-card" aria-label="增强离线引擎安装">
              <div className="lunac-dependency-card__meta">
                <div className="lunac-dependency-card__title">增强离线引擎未安装</div>
                <div className="lunac-dependency-card__desc">
                  本地 WinRT 零下载照常用；装上 PaddleOCR-json 后离线也能跑高精度轨道。
                </div>
                {engineNotice ? (
                  <div className="lunac-dependency-card__note" role="alert">
                    {engineNotice}
                  </div>
                ) : null}
              </div>
              <span className="lunac-settings-pane__spacer" />
              {live.progress?.active === true && live.progress.id === OCR_ENGINE_PLUGIN_ID ? (
                <MarketDownloadRing
                  label="增强离线引擎"
                  downloaded={live.progress.downloaded}
                  total={live.progress.total}
                  paused={live.progress.paused}
                  speed={live.speed}
                  onPauseChange={(next) => void live.setPaused(next)}
                  onCancel={() => void live.cancel()}
                />
              ) : (
                <button
                  type="button"
                  className="lunac-settings-button"
                  onClick={() => installOfflineEngine()}
                >
                  下载增强离线引擎
                </button>
              )}
            </section>
          ) : null}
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

      <FilePickerModal
        open={pickerOpen}
          title="选择图片"
        initialPath={lastDir}
        loadEntries={loadConvertPickerEntries}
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
    </section>
  );
}
