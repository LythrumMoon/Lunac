/**
 * 截屏分页（Batch 8 / Shot-1）：对标 ShareX 的核心流程——选模式 → 截 → 标注 →
 * 后动作（复制 / 保存 PNG / 直达 OCR）。
 *
 * 采集链路复用现有后台能力，不新增主进程通道：
 *   · 系统截屏浮层走 daemon 的 `POST /api/tools/ocr/capture`（拉起
 *     `ms-screenclip:`，把新出现的剪贴板图片落盘并返回绝对路径）；
 *   · 标注完全基于 `<canvas>` 手写（矩形 / 箭头 / 画笔 / 文字 / 马赛克 / 撤销 /
 *     清空），零重型外部库；
 *   · 后动作：复制合成图到剪贴板、导出 PNG 到配置目录、或把原始路径交回工具箱
 *     切到 OCR 页继续识别。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { daemonPostJson } from "../../api/daemonBridge";
import { FilePickerModal } from "../chat/FilePickerModal";
import { OCR_CAPTURE_ROUTE } from "./OcrWindow";
import { loadConvertPickerEntries as loadPickerEntries } from "../../utils/pickerEntries";

/** 截屏模式：全屏 / 活动窗口 / 区域框选 / 延时截屏。 */
export type ShotMode = "fullscreen" | "window" | "region" | "delayed";

/** 延时可选秒数。 */
export type ShotDelay = 3 | 5;

/** 标注工具。 */
export type ShotTool = "rect" | "arrow" | "pen" | "text" | "mosaic";

export interface ShotModeDef {
  id: ShotMode;
  label: string;
  hint: string;
}

export const SHOT_MODES: ReadonlyArray<ShotModeDef> = [
  { id: "fullscreen", label: "全屏", hint: "截取整个主屏幕" },
  { id: "window", label: "活动窗口", hint: "截取当前活动窗口" },
  { id: "region", label: "区域框选", hint: "拖动鼠标框选一块区域" },
  { id: "delayed", label: "延时截屏", hint: "等待倒计时结束后再截" },
];

export const SHOT_TOOLS: ReadonlyArray<{ id: ShotTool; label: string }> = [
  { id: "rect", label: "矩形" },
  { id: "arrow", label: "箭头" },
  { id: "pen", label: "画笔" },
  { id: "text", label: "文字" },
  { id: "mosaic", label: "马赛克" },
];

/** 默认保存目录（相对数据根）。 */
export const DEFAULT_SHOT_DIR = "ModuleData/screenshot/";

/** 可用的标注颜色档位（走主题色，不写死 rgb）。 */
export const SHOT_COLORS: ReadonlyArray<{ id: string; label: string }> = [
  { id: "accent", label: "主题色" },
  { id: "ink", label: "正文色" },
];

const STORAGE_KEYS = {
  hotkey: "lunac.shot.hotkey",
  dir: "lunac.shot.dir",
} as const;

function readStored(key: string, fallback: string): string {
  try {
    const raw = window.localStorage?.getItem(key);
    return raw && raw.trim() ? raw : fallback;
  } catch {
    return fallback;
  }
}

function writeStored(key: string, value: string): void {
  try {
    window.localStorage?.setItem(key, value);
  } catch {
    // 存储不可用（隐私模式 / 测试环境）时保持内存态即可。
  }
}

interface Annotation {
  tool: ShotTool;
  color: string;
  size: number;
  /** 归一化坐标（0..1），跟随画布尺寸缩放。 */
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  text?: string;
}

export interface ScreenshotPaneProps {
  /** 初始保存目录（宿主可覆盖默认 `ModuleData/screenshot/`）。 */
  initialDir?: string;
  /** 直达 OCR：把截到的原图路径交回工具箱并切页。 */
  onSendToOcr?: (path: string) => void;
  /** 只渲染内部区域，不显示分页自己的小标题。 */
  showHead?: boolean;
}

/** 复制合成图到系统剪贴板；失败时给一句人话，不抛错。 */
async function copyBlobToClipboard(blob: Blob | null): Promise<boolean> {
  if (!blob || typeof navigator === "undefined" || !navigator.clipboard?.write) {
    return false;
  }
  try {
    await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
    return true;
  } catch {
    return false;
  }
}

function toPngBlob(canvas: HTMLCanvasElement | null): Promise<Blob | null> {
  if (!canvas || typeof canvas.toBlob !== "function") {
    return Promise.resolve(null);
  }
  return new Promise((resolve) => {
    canvas.toBlob((blob) => resolve(blob), "image/png");
  });
}

/** 把主题 CSS 变量读成 canvas 能用的实色；空值回落到当前文字色。 */
function themeColor(token: string): string {
  if (typeof window === "undefined" || typeof window.getComputedStyle !== "function") {
    return "";
  }
  const rootStyle = window.getComputedStyle(document.documentElement);
  const value = rootStyle.getPropertyValue(token).trim();
  if (value) {
    return value;
  }
  return rootStyle.getPropertyValue("--lunac-text").trim();
}

export function ScreenshotPane({
  initialDir = DEFAULT_SHOT_DIR,
  onSendToOcr,
  showHead = true,
}: ScreenshotPaneProps) {
  const [mode, setMode] = useState<ShotMode>("fullscreen");
  const [delay, setDelay] = useState<ShotDelay>(3);
  const [hotkey, setHotkey] = useState(() => readStored(STORAGE_KEYS.hotkey, "Ctrl+Alt+S"));
  const [saveDir, setSaveDir] = useState(() => readStored(STORAGE_KEYS.dir, initialDir));
  const [tool, setTool] = useState<ShotTool>("rect");
  const [colorId, setColorId] = useState("accent");
  const [annotations, setAnnotations] = useState<Annotation[]>([]);
  const [palette, setPalette] = useState("");
  const [shotPath, setShotPath] = useState("");
  const [recent, setRecent] = useState<string[]>([]);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [countdown, setCountdown] = useState(0);
  const [dirPickerOpen, setDirPickerOpen] = useState(false);
  const [image, setImage] = useState<HTMLImageElement | null>(null);
  const [drafting, setDrafting] = useState<Annotation | null>(null);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const captureRef = useRef<() => void>(() => {});

  // canvas 只吃实色：每次渲染把主题变量解成具体颜色，换主题后标注跟着走。
  useEffect(() => {
    setPalette(
      themeColor(colorId === "ink" ? "--lunac-text" : "--lunac-accent") || themeColor("--lunac-text"),
    );
  }, [colorId]);

  /** 截屏：统一走 daemon 的 `POST /api/tools/ocr/capture`。 */
  const capture = useCallback(async () => {
    setNotice("");
    setBusy(true);
    try {
      const timeoutMs = mode === "delayed" ? Math.max(20000, delay * 1000 + 18000) : 20000;
      const payload = await daemonPostJson<{ ok?: boolean; path?: string; error?: string }>(
        OCR_CAPTURE_ROUTE,
        { timeoutMs },
      );
      const path = typeof payload?.path === "string" ? payload.path.trim() : "";
      if (!path) {
        setNotice(
          (typeof payload?.error === "string" && payload.error.trim()) ||
            "没有截到图片，请重试或先手动截屏",
        );
        return;
      }
      setShotPath(path);
      setAnnotations([]);
      setDrafting(null);
      setRecent((current) => [path, ...current.filter((item) => item !== path)].slice(0, 8));
      setNotice("截屏已就绪，可在下方标注");
    } catch (error) {
      console.error("[screenshot] 截屏接口不可用", error);
      setNotice("截屏接口暂时不可用；可手动截屏后把图片拖进来");
      setBusy(false);
      return;
    }
    setBusy(false);
  }, [delay, mode]);

  captureRef.current = () => {
    void capture();
  };

  /** 延时模式下先走倒计时，再拉起截屏。 */
  const startCapture = () => {
    if (busy || countdown > 0) {
      return;
    }
    if (mode !== "delayed") {
      void capture();
      return;
    }
    setCountdown(delay);
  };

  useEffect(() => {
    if (countdown <= 0) {
      return;
    }
    const timer = window.setTimeout(() => {
      if (countdown <= 1) {
        setCountdown(0);
        captureRef.current();
        return;
      }
      setCountdown(countdown - 1);
    }, 1000);
    return () => window.clearTimeout(timer);
  }, [countdown]);

  // 截到的原图：加载成 `<img>` 以便画布按真实像素绘制。
  useEffect(() => {
    if (!shotPath) {
      setImage(null);
      return;
    }
    let cancelled = false;
    const element = new Image();
    element.onload = () => {
      if (!cancelled) {
        setImage(element);
      }
    };
    element.onerror = () => {
      if (!cancelled) {
        setImage(null);
        setNotice("这张图没能载入预览；仍可复制路径或直达 OCR");
      }
    };
    element.src = shotPath.startsWith("file:")
      ? shotPath
      : `file:///${shotPath.replace(/\\/g, "/")}`;
    return () => {
      cancelled = true;
    };
  }, [shotPath]);

  // 没有解析出主题实色时留空，让 canvas 用它自己的默认前景色，绝不写死颜色。
  const toolColor = palette;

  /** 重绘：原图 + 全部标注 + 正在拖拽的那一条。 */
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const width = image?.naturalWidth || 640;
    const height = image?.naturalHeight || 360;
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      return;
    }
    ctx.clearRect(0, 0, width, height);
    if (image) {
      ctx.drawImage(image, 0, 0, width, height);
    }
    const pending = drafting ? [...annotations, drafting] : annotations;
    for (const item of pending) {
      drawAnnotation(ctx, item, width, height);
    }
  }, [annotations, drafting, image]);

  const pointToNormalized = (event: React.PointerEvent<HTMLCanvasElement>) => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return { x: 0, y: 0 };
    }
    const rect = canvas.getBoundingClientRect();
    const x = rect.width > 0 ? (event.clientX - rect.left) / rect.width : 0;
    const y = rect.height > 0 ? (event.clientY - rect.top) / rect.height : 0;
    return { x: Math.max(0, Math.min(1, x)), y: Math.max(0, Math.min(1, y)) };
  };

  const onPointerDown = (event: React.PointerEvent<HTMLCanvasElement>) => {
    if (!image) {
      return;
    }
    const point = pointToNormalized(event);
    if (tool === "text") {
      const text = window.prompt("输入要标注的文字")?.trim();
      if (text) {
        setAnnotations((current) => [
          ...current,
          {
            tool: "text",
            color: toolColor,
            size: 16,
            x1: point.x,
            y1: point.y,
            x2: point.x,
            y2: point.y,
            text,
          },
        ]);
      }
      return;
    }
    event.currentTarget.setPointerCapture?.(event.pointerId);
    setDrafting({
      tool,
      color: toolColor,
      size: tool === "mosaic" ? 14 : 3,
      x1: point.x,
      y1: point.y,
      x2: point.x,
      y2: point.y,
    });
  };

  const onPointerMove = (event: React.PointerEvent<HTMLCanvasElement>) => {
    if (!drafting) {
      return;
    }
    const point = pointToNormalized(event);
    setDrafting((current) => (current ? { ...current, x2: point.x, y2: point.y } : current));
  };

  const onPointerUp = (event: React.PointerEvent<HTMLCanvasElement>) => {
    if (!drafting) {
      return;
    }
    event.currentTarget.releasePointerCapture?.(event.pointerId);
    const point = pointToNormalized(event);
    const finished = { ...drafting, x2: point.x, y2: point.y };
    setAnnotations((current) => [...current, finished]);
    setDrafting(null);
  };

  const undo = () => setAnnotations((current) => current.slice(0, -1));
  const clearAnnotations = () => {
    setAnnotations([]);
    setDrafting(null);
  };

  const copyComposite = async () => {
    const blob = await toPngBlob(canvasRef.current);
    const ok = await copyBlobToClipboard(blob);
    setNotice(ok ? "合成图已复制到剪贴板" : "没能写入剪贴板；可改用「保存 PNG」");
  };

  const savePng = async () => {
    const blob = await toPngBlob(canvasRef.current);
    const save = (
      window.lunac as
        | {
            saveScreenshot?: (payload: {
              data: string;
              dir?: string;
            }) => Promise<{ ok: boolean; path?: string; error?: string }>;
          }
        | undefined
    )?.saveScreenshot;
    if (!blob || typeof save !== "function") {
      setNotice("当前环境不能直接落盘；请用「复制」后自行粘贴保存");
      return;
    }
    try {
      const dataUrl = await new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(String(reader.result ?? ""));
        reader.onerror = () => reject(new Error("read-failed"));
        reader.readAsDataURL(blob);
      });
      const dir = saveDir.trim() || DEFAULT_SHOT_DIR;
      const saved = await save({ data: dataUrl, dir });
      if (!saved?.ok) {
        setNotice(saved?.error?.trim() || "没能保存 PNG；可改用「复制」后自行粘贴保存");
        return;
      }
      const target = saved.path ?? "";
      setNotice(target ? `已保存到 ${target}` : "已保存");
      if (target) {
        setRecent((current) => [target, ...current.filter((item) => item !== target)].slice(0, 8));
      }
    } catch {
      setNotice("没能保存 PNG；可改用「复制」后自行粘贴保存");
    }
  };

  const sendToOcr = () => {
    if (!shotPath) {
      return;
    }
    if (onSendToOcr) {
      onSendToOcr(shotPath);
      return;
    }
    setNotice("请切换到「文字识别 OCR」页，并选择这张图片");
  };

  const recentItems = useMemo(() => recent.filter(Boolean), [recent]);

  const commitHotkey = (value: string) => {
    setHotkey(value);
    writeStored(STORAGE_KEYS.hotkey, value);
    setNotice(`截屏热键已记录为 ${value}（在设置里统一生效）`);
  };

  const commitDir = (value: string) => {
    const next = value.trim() || DEFAULT_SHOT_DIR;
    setSaveDir(next);
    writeStored(STORAGE_KEYS.dir, next);
  };

  return (
    <section className="lunac-shot" aria-label="截屏">
      {showHead ? (
        <header className="lunac-shot__head">
          <span className="lunac-settings-window__title">截屏</span>
          <span className="lunac-settings-pane__spacer" />
          <button
            type="button"
            className="lunac-settings-button"
            disabled={busy || countdown > 0}
            onClick={startCapture}
          >
            {busy ? "截屏中…" : countdown > 0 ? `${countdown} 秒后截屏` : "开始截屏"}
          </button>
        </header>
      ) : null}

      <div className="lunac-shot__body">
        <div className="lunac-shot__row">
          <span className="lunac-shot__label">截屏模式</span>
          <div className="lunac-shot__pills" role="group" aria-label="截屏模式">
            {SHOT_MODES.map((item) => (
              <button
                key={item.id}
                type="button"
                className="lunac-settings-button"
                title={item.hint}
                data-active={mode === item.id ? "true" : "false"}
                onClick={() => setMode(item.id)}
              >
                {item.label}
              </button>
            ))}
          </div>
          {mode === "delayed" ? (
            <div className="lunac-shot__pills" role="group" aria-label="延时时长">
              {([3, 5] as const).map((seconds) => (
                <button
                  key={seconds}
                  type="button"
                  className="lunac-settings-button"
                  data-active={delay === seconds ? "true" : "false"}
                  onClick={() => setDelay(seconds)}
                >
                  {seconds}s
                </button>
              ))}
            </div>
          ) : null}
          <span className="lunac-settings-pane__spacer" />
          <button
            type="button"
            className="lunac-settings-button"
            disabled={busy || countdown > 0}
            onClick={startCapture}
          >
            {busy ? "截屏中…" : countdown > 0 ? `${countdown} 秒后截屏` : "开始截屏"}
          </button>
        </div>

        <div className="lunac-shot__row">
          <span className="lunac-shot__label">独立热键</span>
          <input
            className="lunac-shot__input"
            aria-label="截屏热键"
            placeholder="Ctrl+Alt+S"
            value={hotkey}
            onChange={(event) => setHotkey(event.target.value)}
            onBlur={(event) => commitHotkey(event.target.value.trim() || "Ctrl+Alt+S")}
          />
          <span className="lunac-shot__label">保存目录</span>
          <input
            className="lunac-shot__input lunac-shot__input--wide"
            aria-label="保存目录"
            placeholder={DEFAULT_SHOT_DIR}
            value={saveDir}
            onChange={(event) => setSaveDir(event.target.value)}
            onBlur={(event) => commitDir(event.target.value)}
          />
          <button
            type="button"
            className="lunac-settings-button"
            onClick={() => setDirPickerOpen(true)}
          >
            选择目录
          </button>
        </div>

        <div className="lunac-shot__row">
          <span className="lunac-shot__label">标注工具</span>
          <div className="lunac-shot__pills" role="group" aria-label="标注工具">
            {SHOT_TOOLS.map((item) => (
              <button
                key={item.id}
                type="button"
                className="lunac-settings-button"
                data-active={tool === item.id ? "true" : "false"}
                onClick={() => setTool(item.id)}
              >
                {item.label}
              </button>
            ))}
          </div>
          <div className="lunac-shot__pills" role="group" aria-label="标注颜色">
            {SHOT_COLORS.map((item) => (
              <button
                key={item.id}
                type="button"
                className="lunac-settings-button"
                data-active={colorId === item.id ? "true" : "false"}
                onClick={() => setColorId(item.id)}
              >
                {item.label}
              </button>
            ))}
          </div>
          <button type="button" className="lunac-settings-button" onClick={undo}>
            撤销
          </button>
          <button type="button" className="lunac-settings-button" onClick={clearAnnotations}>
            清空标注
          </button>
        </div>

        <div className="lunac-shot__stage">
          {image ? (
            <canvas
              ref={canvasRef}
              className="lunac-shot__canvas"
              aria-label="截屏标注画布"
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={onPointerUp}
              onPointerCancel={onPointerUp}
            />
          ) : (
            <div className="lunac-shot__empty">
              {shotPath ? "图片预览不可用，仍可复制路径或直达 OCR" : "还没有截屏，点「开始截屏」"}
            </div>
          )}
        </div>

        <div className="lunac-shot__row">
          <button
            type="button"
            className="lunac-settings-button"
            disabled={!shotPath}
            onClick={() => void copyComposite()}
          >
            复制
          </button>
          <button
            type="button"
            className="lunac-settings-button"
            disabled={!shotPath}
            onClick={() => void savePng()}
          >
            保存 PNG
          </button>
          <button
            type="button"
            className="lunac-settings-button"
            disabled={!shotPath}
            onClick={sendToOcr}
          >
            直达 OCR 识别
          </button>
          <span className="lunac-settings-pane__spacer" />
          <span className="lunac-shot__notice" role="status">
            {notice}
          </span>
        </div>

        <div className="lunac-shot__recent" aria-label="最近截屏">
          {recentItems.length === 0 ? (
            <span className="lunac-shot__hint">最近截屏会出现在这里</span>
          ) : (
            recentItems.map((item) => (
              <button
                key={item}
                type="button"
                className="lunac-shot__thumb"
                title={item}
                data-active={item === shotPath ? "true" : "false"}
                onClick={() => {
                  setShotPath(item);
                  setAnnotations([]);
                }}
              >
                <img
                  src={item.startsWith("file:") ? item : `file:///${item.replace(/\\/g, "/")}`}
                  alt="最近截屏缩略图"
                  className="lunac-shot__thumb-img"
                />
              </button>
            ))
          )}
        </div>
      </div>

      <FilePickerModal
        open={dirPickerOpen}
        title="选择截屏保存目录"
        initialPath={saveDir || DEFAULT_SHOT_DIR}
        loadEntries={loadPickerEntries}
        directoryMode
        multiSelect={false}
        allowFolders
        pickMode="directory"
        onClose={() => setDirPickerOpen(false)}
        onAttach={(entries) => {
          const entry = entries[0];
          if (entry?.path) {
            commitDir(entry.path);
          }
          setDirPickerOpen(false);
        }}
      />
    </section>
  );
}

/** 把一条标注画到画布上（归一化坐标 → 真实像素）。 */
function drawAnnotation(
  ctx: CanvasRenderingContext2D,
  item: Annotation,
  width: number,
  height: number,
): void {
  const x1 = item.x1 * width;
  const y1 = item.y1 * height;
  const x2 = item.x2 * width;
  const y2 = item.y2 * height;
  ctx.save();
  ctx.strokeStyle = item.color;
  ctx.fillStyle = item.color;
  ctx.lineWidth = item.size;
  ctx.lineCap = "round";
  switch (item.tool) {
    case "rect":
      ctx.strokeRect(Math.min(x1, x2), Math.min(y1, y2), Math.abs(x2 - x1), Math.abs(y2 - y1));
      break;
    case "arrow": {
      ctx.beginPath();
      ctx.moveTo(x1, y1);
      ctx.lineTo(x2, y2);
      ctx.stroke();
      const angle = Math.atan2(y2 - y1, x2 - x1);
      const head = Math.max(8, item.size * 3);
      ctx.beginPath();
      ctx.moveTo(x2, y2);
      ctx.lineTo(x2 - head * Math.cos(angle - Math.PI / 6), y2 - head * Math.sin(angle - Math.PI / 6));
      ctx.lineTo(x2 - head * Math.cos(angle + Math.PI / 6), y2 - head * Math.sin(angle + Math.PI / 6));
      ctx.closePath();
      ctx.fill();
      break;
    }
    case "pen":
      ctx.beginPath();
      ctx.moveTo(x1, y1);
      ctx.lineTo(x2, y2);
      ctx.stroke();
      break;
    case "text":
      ctx.font = `${item.size}px sans-serif`;
      ctx.fillText(item.text ?? "", x1, y1);
      break;
    case "mosaic": {
      // 轻量马赛克：沿拖拽线段铺一层半透明格块，零外部像素处理库。
      const step = Math.max(6, item.size);
      const left = Math.min(x1, x2);
      const top = Math.min(y1, y2);
      const right = Math.max(x1, x2);
      const bottom = Math.max(y1, y2);
      ctx.globalAlpha = 0.55;
      for (let x = left; x < right + step; x += step) {
        for (let y = top; y < bottom + step; y += step) {
          ctx.fillRect(x, y, step, step);
        }
      }
      ctx.globalAlpha = 1;
      break;
    }
    default:
      break;
  }
  ctx.restore();
}
