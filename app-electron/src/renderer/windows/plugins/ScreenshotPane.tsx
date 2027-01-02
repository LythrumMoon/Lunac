/**
 * 截屏分页（Batch 12）：对标 ShareX 效率，但顶栏只留四个入口。
 *
 * 形态：
 *   · 蓝框极简顶栏（一行）：「搜索历史」·「热键设定」·「保存目录」·「开始截屏」；
 *     热键设定是独立紧凑弹窗，**点一下录一次按键**（监听 `keydown` 捕获
 *     Ctrl/Alt/Shift/Meta + 键，`Esc` 取消），不再用裸文本框手打。
 *   · 橙框换成 Lunac 暗色双栏「截屏历史记录」：左栏紧凑行（时间 · 文件名 ·
 *     尺寸/状态）+ 关键字搜索，右栏暗底圆角预览 + 极简操作条「复制 · 打开位置 ·
 *     直达 OCR · 删除」。工具箱内不再铺一块巨大的「上次截屏画板」——标注在
 *     截屏覆层里完成。
 *
 * 采集链路复用现有后台能力：`POST /api/tools/ocr/capture` 拉起系统截屏浮层，
 * 把新出现的剪贴板图片落盘并返回绝对路径。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { daemonPostJson } from "../../api/daemonBridge";
import { FilePickerModal } from "../chat/FilePickerModal";
import { OCR_CAPTURE_ROUTE } from "./OcrWindow";
import { loadConvertPickerEntries as loadPickerEntries } from "../../utils/pickerEntries";

/**
 * 截屏模式：区域框选 / 全屏 / 延时截屏。
 *
 * Slice 3：「活动窗口」不再单独成模式——它已经并入「区域框选」（覆层里鼠标移到
 * 哪个应用窗口就吸附哪个窗口，单击即截该窗口）。老历史 / 老热键里的 `window`
 * 由 `asShotMode` 自动归一化成 `region`。
 */
export type ShotMode = "fullscreen" | "region" | "delayed";

/** 老配置里可能还留着的历史模式（只读兼容，不再对外提供入口）。 */
export type LegacyShotMode = ShotMode | "window";

/** 延时可选秒数。 */
export type ShotDelay = 3 | 5;

/** 标注工具（标注在截屏覆层内完成，这里的清单保留给覆层与既有调用点）。 */
export type ShotTool = "rect" | "arrow" | "pen" | "text" | "mosaic";

export interface ShotModeDef {
  id: ShotMode;
  label: string;
  hint: string;
}

export const SHOT_MODES: ReadonlyArray<ShotModeDef> = [
  { id: "region", label: "区域框选", hint: "自动吸附应用窗口边界，或拖动自由框选" },
  { id: "fullscreen", label: "全屏", hint: "截取整个主屏幕" },
  { id: "delayed", label: "延时截屏", hint: "等待倒计时结束后再截" },
];

export const SHOT_TOOLS: ReadonlyArray<{ id: ShotTool; label: string }> = [
  { id: "rect", label: "矩形" },
  { id: "arrow", label: "箭头" },
  { id: "pen", label: "画笔" },
  { id: "text", label: "文字" },
  { id: "mosaic", label: "马赛克" },
];

/** 默认保存目录（相对数据根，符合 6+1 规范目录 state/apps/screenshot）。 */
export const DEFAULT_SHOT_DIR = "state/apps/screenshot/";

/** 可用的标注颜色档位（走主题色，不写死 rgb）。 */
export const SHOT_COLORS: ReadonlyArray<{ id: string; label: string }> = [
  { id: "accent", label: "主题色" },
  { id: "ink", label: "正文色" },
];

/** 热键设定弹窗里的三行：区域 / 全屏 / 延时（活动窗口已并入区域截屏）。 */
export const SHOT_HOTKEY_ROWS: ReadonlyArray<{ mode: ShotMode; label: string }> = [
  { mode: "region", label: "区域截屏" },
  { mode: "fullscreen", label: "全屏截屏" },
  { mode: "delayed", label: "延时截屏" },
];

export const DEFAULT_SHOT_HOTKEYS: Readonly<Record<ShotMode, string>> = {
  region: "Ctrl+Alt+A",
  fullscreen: "Ctrl+Alt+F",
  delayed: "Ctrl+Alt+D",
};

const STORAGE_KEYS = {
  hotkeys: "lunac.shot.hotkeys",
  dir: "lunac.shot.dir",
  history: "lunac.shot.history",
} as const;

/** 截屏完成后的历史条目（主进程 `lunac:screenshot-saved` 推过来）。 */
export interface ShotSavedEvent {
  path: string;
  at: number;
  width?: number;
  height?: number;
  /** Batch 15：这张图是哪种模式截的（老主进程不带时按 `region` 归一化）。 */
  mode?: ShotMode;
}

/**
 * 主进程截屏桥（Batch 14）：`preload` 在 `window.lunac` 上暴露。
 *
 * 只有 Electron 环境才有它；浏览器 / 单测里是 `undefined`，`capture()` 会自动
 * 回退到旧的 `POST /api/tools/ocr/capture`。
 */
export interface LunacScreenshotBridge {
  startScreenshot?: (payload: {
    mode: ShotMode;
    saveDir?: string;
  }) => Promise<{ ok: boolean; error?: string }>;
  lastSavedScreenshot?: () => Promise<ShotSavedEvent | null>;
  onScreenshotSaved?: (callback: (payload: ShotSavedEvent) => void) => () => void;
  syncShotHotkeys?: (
    payload: Record<ShotMode, string>,
  ) => Promise<{ ok: boolean; errors: Record<string, string> }>;
}

/** 取主进程截屏桥（没有就返回 `null`，不抛错）。 */
function screenshotBridge(): LunacScreenshotBridge | null {
  if (typeof window === "undefined") {
    return null;
  }
  const bridge = (window as unknown as { lunac?: LunacScreenshotBridge }).lunac;
  return bridge && typeof bridge === "object" ? bridge : null;
}

/** 把四组热键同步给主进程；返回逐项错误（无桥时返回 `null`）。 */
export async function syncShotHotkeysToMain(
  next: Record<ShotMode, string>,
): Promise<Record<string, string> | null> {
  const bridge = screenshotBridge();
  if (!bridge?.syncShotHotkeys) {
    return null;
  }
  try {
    const result = await bridge.syncShotHotkeys(next);
    return result?.errors ?? {};
  } catch {
    return null;
  }
}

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

/** 把一次 `keydown` 收敛成 `Ctrl+Alt+S` 这样的组合键；只按修饰键不算一次录入。 */
export function keyComboFromEvent(event: {
  key: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
}): string {
  const key = event.key ?? "";
  if (!key || ["Control", "Alt", "Shift", "Meta", "OS", "AltGraph"].includes(key)) {
    return "";
  }
  const mods: string[] = [];
  if (event.ctrlKey) {
    mods.push("Ctrl");
  }
  if (event.altKey) {
    mods.push("Alt");
  }
  if (event.shiftKey) {
    mods.push("Shift");
  }
  if (event.metaKey) {
    mods.push("Meta");
  }
  if (mods.length === 0) {
    return "";
  }
  let main = key;
  if (key === " ") {
    main = "Space";
  } else if (key.length === 1) {
    main = key.toUpperCase();
  }
  return [...mods, main].join("+");
}

function readHotkeys(): Record<ShotMode, string> {
  const raw = readStored(STORAGE_KEYS.hotkeys, "");
  if (!raw) {
    return { ...DEFAULT_SHOT_HOTKEYS };
  }
  try {
    const parsed = JSON.parse(raw) as Partial<Record<ShotMode, string>>;
    const merged: Record<ShotMode, string> = { ...DEFAULT_SHOT_HOTKEYS };
    for (const row of SHOT_HOTKEY_ROWS) {
      const value = parsed?.[row.mode];
      if (typeof value === "string" && value.trim()) {
        merged[row.mode] = value.trim();
      }
    }
    return merged;
  } catch {
    return { ...DEFAULT_SHOT_HOTKEYS };
  }
}

export interface ShotHistoryEntry {
  path: string;
  /** 毫秒时间戳（列表里显示成 HH:MM:SS）。 */
  at: number;
  /** 图片像素尺寸；还没载入过预览时留空。 */
  width?: number;
  height?: number;
  /** Batch 15：这张历史属于哪种截屏模式（老数据缺省按 `region`）。 */
  mode: ShotMode;
}

/**
 * 把未知值收敛成合法 `ShotMode`：老历史缺 `mode`、或是旧的 `window` 模式，
 * 一律按区域框选归一（活动窗口已经并入区域框选的自动吸附）。
 */
function asShotMode(value: unknown): ShotMode {
  return value === "fullscreen" || value === "delayed" ? value : "region";
}

function readHistory(): ShotHistoryEntry[] {
  const raw = readStored(STORAGE_KEYS.history, "");
  if (!raw) {
    return [];
  }
  try {
    const parsed = JSON.parse(raw) as ShotHistoryEntry[];
    if (!Array.isArray(parsed)) {
      return [];
    }
    return parsed
      .filter((item) => item && typeof item.path === "string" && item.path.length > 0)
      .map((item) => ({
        path: item.path,
        at: typeof item.at === "number" ? item.at : Date.now(),
        width: typeof item.width === "number" ? item.width : undefined,
        height: typeof item.height === "number" ? item.height : undefined,
        mode: asShotMode(item.mode),
      }))
      .slice(0, 60);
  } catch {
    return [];
  }
}

/** `D:/shots/a.png` → `a.png`（只是给人看的标签，不承担安全判断）。 */
export function shotFileName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : path;
}

function shotTimeLabel(at: number): string {
  const date = new Date(at);
  if (Number.isNaN(date.getTime())) {
    return "";
  }
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function shotFileUrl(path: string): string {
  return path.startsWith("file:") ? path : `file:///${path.replace(/\\/g, "/")}`;
}

export interface ScreenshotPaneProps {
  /** 初始保存目录（宿主可覆盖默认 `ModuleData/screenshot/`）。 */
  initialDir?: string;
  /** 直达 OCR：把截到的原图路径交回工具箱并切页。 */
  onSendToOcr?: (path: string) => void;
  /** 只渲染内部区域，不显示分页自己的小标题。 */
  showHead?: boolean;
}

/** 复制 PNG 到系统剪贴板；失败时给一句人话，不抛错。 */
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

/** 把载入好的图片原样重绘到一张离屏画布再取 PNG（复制走剪贴板）。 */
async function imageToPngBlob(image: HTMLImageElement | null): Promise<Blob | null> {
  if (!image) {
    return null;
  }
  const canvas = document.createElement("canvas");
  canvas.width = image.naturalWidth || 0;
  canvas.height = image.naturalHeight || 0;
  if (canvas.width <= 0 || canvas.height <= 0) {
    return null;
  }
  const ctx = canvas.getContext("2d");
  if (!ctx) {
    return null;
  }
  ctx.drawImage(image, 0, 0, canvas.width, canvas.height);
  return toPngBlob(canvas);
}

export function ScreenshotPane({
  initialDir = DEFAULT_SHOT_DIR,
  onSendToOcr,
  showHead = true,
}: ScreenshotPaneProps) {
  const [mode, setMode] = useState<ShotMode>("fullscreen");
  const [delay, setDelay] = useState<ShotDelay>(3);
  const [hotkeys, setHotkeys] = useState<Record<ShotMode, string>>(() => readHotkeys());
  const [saveDir, setSaveDir] = useState(() => readStored(STORAGE_KEYS.dir, initialDir));
  const [entries, setEntries] = useState<ShotHistoryEntry[]>(() => readHistory());
  const [shotPath, setShotPath] = useState("");
  const [query, setQuery] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const [hotkeyOpen, setHotkeyOpen] = useState(false);
  const [recording, setRecording] = useState<ShotMode | null>(null);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [countdown, setCountdown] = useState(0);
  const [dirPickerOpen, setDirPickerOpen] = useState(false);
  const [image, setImage] = useState<HTMLImageElement | null>(null);
  const [previewFailed, setPreviewFailed] = useState(false);

  const mounted = useRef(true);
  const captureRef = useRef<() => void>(() => {});

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  /** 历史记录变化就落盘：重开窗口仍能看到上次的截屏列表。 */
  useEffect(() => {
    writeStored(STORAGE_KEYS.history, JSON.stringify(entries.slice(0, 60)));
  }, [entries]);

  /**
   * Batch 14：挂载时把本地热键同步给主进程（即使工具箱刚打开、热键是上次
   * 启动时恢复的，也保证主进程记的与界面一致）。
   */
  useEffect(() => {
    void syncShotHotkeysToMain(readHotkeys());
  }, []);

  /**
   * Batch 14：主进程截屏完成后推历史条目（覆层确认 / 全屏直接落盘 / 全局热键
   * 触发）。挂载后先把「上一次落盘」对齐，避免错过窗口未打开时的截屏条目。
   */
  useEffect(() => {
    const bridge = screenshotBridge();
    if (!bridge) {
      return;
    }
    const mergeEntry = (payload: ShotSavedEvent) => {
      if (!payload?.path) {
        return;
      }
      setEntries((current) => [
        {
          path: payload.path,
          at: typeof payload.at === "number" ? payload.at : Date.now(),
          width: payload.width,
          height: payload.height,
          mode: asShotMode(payload.mode),
        },
        ...current.filter((item) => item.path !== payload.path),
      ]);
      setShotPath(payload.path);
      setNotice("截屏已保存，可在右侧查看或直达 OCR");
    };
    bridge
      .lastSavedScreenshot?.()
      .then((payload) => {
        if (payload) {
          mergeEntry(payload);
        }
      })
      .catch(() => {});
    return bridge.onScreenshotSaved?.(mergeEntry) ?? undefined;
  }, []);

  /**
   * Batch 14：截屏优先走自研 Electron 覆层（`window.lunac.startScreenshot`）：
   * 有 Lunac 的标注工具栏（矩形 / 箭头 / 画笔 / 文字 / 马赛克）与保存目录，
   * 不再拉起 Windows 系统截屏。没有 Electron 桥（浏览器 / 单测环境）才平滑
   * 回退到旧的 `POST /api/tools/ocr/capture`。
   */
  const capture = useCallback(async () => {
    setNotice("");
    setBusy(true);
    try {
      const bridge = screenshotBridge();
      if (bridge?.startScreenshot) {
        const result = await bridge.startScreenshot({
          mode,
          saveDir: saveDir.trim() || DEFAULT_SHOT_DIR,
        });
        if (!result?.ok) {
          setNotice(result?.error?.trim() || "没能打开截屏覆层，请重试");
        }
        return;
      }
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
      setPreviewFailed(false);
      setEntries((current) => [
        { path, at: Date.now(), mode },
        ...current.filter((item) => item.path !== path),
      ]);
      setNotice("截屏已保存，可在右侧查看或直达 OCR");
    } catch (error) {
      console.error("[screenshot] 截屏接口不可用", error);
      setNotice("截屏接口暂时不可用；请稍后重试");
    } finally {
      if (mounted.current) {
        setBusy(false);
      }
    }
  }, [delay, mode, saveDir]);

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

  // 选中的那张图：载入成 `<img>`，顺手把像素尺寸写回历史行（「尺寸/状态」那一栏）。
  useEffect(() => {
    if (!shotPath) {
      setImage(null);
      setPreviewFailed(false);
      return;
    }
    let cancelled = false;
    const element = new Image();
    element.onload = () => {
      if (cancelled) {
        return;
      }
      setImage(element);
      setPreviewFailed(false);
      const width = element.naturalWidth;
      const height = element.naturalHeight;
      setEntries((current) =>
        current.map((item) =>
          item.path === shotPath && (item.width !== width || item.height !== height)
            ? { ...item, width, height }
            : item,
        ),
      );
    };
    element.onerror = () => {
      if (cancelled) {
        return;
      }
      setImage(null);
      setPreviewFailed(true);
    };
    element.src = shotFileUrl(shotPath);
    return () => {
      cancelled = true;
    };
  }, [shotPath]);

  // 第一次进分页时默认选中历史里的第一条，右栏不至于空着。
  useEffect(() => {
    if (shotPath || entries.length === 0) {
      return;
    }
    setShotPath(entries[0].path);
  }, [entries, shotPath]);

  /** 录入热键：全局 `keydown` 捕获，`Esc` 取消本次录入。 */
  useEffect(() => {
    if (!recording) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") {
        setRecording(null);
        setNotice("已取消热键录入");
        return;
      }
      const combo = keyComboFromEvent(event);
      if (!combo) {
        return;
      }
      const target = recording;
      const next = { ...hotkeys, [target]: combo } as Record<ShotMode, string>;
      writeStored(STORAGE_KEYS.hotkeys, JSON.stringify(next));
      setHotkeys(next);
      // Batch 14：热键不只是存 `localStorage`——立刻同步到主进程的全局热键。
      void syncShotHotkeysToMain(next).then((errors) => {
        if (errors && Object.keys(errors).length > 0) {
          setNotice(errors[target] ?? Object.values(errors)[0] ?? "热键注册失败");
        }
      });
      setRecording(null);
      setNotice(`已记录 ${combo}`);
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [recording]);

  const saveDirLabel = saveDir.trim() || DEFAULT_SHOT_DIR;

  // Batch 15：历史列表同时按「当前选中的截屏模式」+「搜索关键词」过滤——
  // 切到「全屏 / 活动窗口 / 区域框选 / 延时」时只列对应模式截出来的图。
  const visible = useMemo(() => {
    const keyword = query.trim().toLowerCase();
    return entries.filter((item) => {
      if (asShotMode(item.mode) !== mode) {
        return false;
      }
      if (!keyword) {
        return true;
      }
      const name = shotFileName(item.path).toLowerCase();
      return name.includes(keyword) || item.path.toLowerCase().includes(keyword);
    });
  }, [entries, mode, query]);

  const selected = entries.find((item) => item.path === shotPath) ?? null;

  const copy = async () => {
    if (!shotPath) {
      return;
    }
    const ok = await copyBlobToClipboard(await imageToPngBlob(image));
    setNotice(ok ? "这张截屏已复制到剪贴板" : "没能写入剪贴板；可用「打开位置」自行处理");
  };

  const reveal = () => {
    if (!shotPath) {
      return;
    }
    const host = (
      window as unknown as { lunac?: { revealInFolder?: (path: string) => Promise<boolean> } }
    ).lunac;
    if (typeof host?.revealInFolder !== "function") {
      setNotice("当前环境不能打开文件位置");
      return;
    }
    void host
      .revealInFolder(shotPath)
      .then((ok) => {
        if (mounted.current && ok === false) {
          setNotice("没能打开文件位置");
        }
      })
      .catch(() => {
        if (mounted.current) {
          setNotice("没能打开文件位置");
        }
      });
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

  const remove = async (path: string) => {
    if (!path) {
      return;
    }
    try {
      await daemonPostJson("/api/core/fs/delete", { path, paths: [path] });
    } catch (error) {
      console.error("[screenshot] 删除截屏失败", error);
      if (mounted.current) {
        setNotice("没能删除这张截屏，请检查文件是否正被占用");
      }
      return;
    }
    if (!mounted.current) {
      return;
    }
    const remaining = entries.filter((item) => item.path !== path);
    setEntries(remaining);
    if (shotPath === path) {
      // 删掉当前这一条：右栏顺位选中下一条（没有就回到空态）。
      setShotPath(remaining.length > 0 ? remaining[0].path : "");
    }
    setNotice("已删除这张截屏");
  };

  const commitDir = (value: string) => {
    const next = value.trim() || DEFAULT_SHOT_DIR;
    setSaveDir(next);
    writeStored(STORAGE_KEYS.dir, next);
    setNotice(`保存目录已设为 ${next}`);
  };

  return (
    <section className="lunac-shot" aria-label="截屏">
      <header className="lunac-shot__bar">
        {showHead ? <span className="lunac-settings-window__title">截屏</span> : null}
        <button
          type="button"
          className="lunac-settings-button"
          data-active={searchOpen ? "true" : "false"}
          aria-expanded={searchOpen}
          onClick={() => {
            setSearchOpen((open) => !open);
            if (searchOpen) {
              setQuery("");
            }
          }}
        >
          搜索历史
        </button>
        <button
          type="button"
          className="lunac-settings-button"
          data-active={hotkeyOpen ? "true" : "false"}
          aria-expanded={hotkeyOpen}
          onClick={() => setHotkeyOpen((open) => !open)}
        >
          热键设定
        </button>
        <button
          type="button"
          className="lunac-settings-button"
          title={saveDirLabel}
          onClick={() => setDirPickerOpen(true)}
        >
          保存目录
        </button>
        <span className="lunac-settings-pane__spacer" />
        <button
          type="button"
          className="lunac-settings-button lunac-shot__go"
          disabled={busy || countdown > 0}
          onClick={startCapture}
        >
          {busy ? "截屏中…" : countdown > 0 ? `${countdown} 秒后截屏` : "开始截屏"}
        </button>
      </header>

      <div className="lunac-shot__cols">
        <aside className="lunac-shot__history" aria-label="截屏历史记录">
          <div className="lunac-shot__modes" role="group" aria-label="截屏模式">
            {SHOT_MODES.map((item) => (
              <button
                key={item.id}
                type="button"
                className="lunac-shot__mode"
                title={`${item.hint}（${hotkeys[item.id]}）`}
                data-active={mode === item.id ? "true" : "false"}
                aria-pressed={mode === item.id}
                onClick={() => setMode(item.id)}
              >
                {item.label}
              </button>
            ))}
            {mode === "delayed" ? (
              <span className="lunac-shot__delays" role="group" aria-label="延时时长">
                {([3, 5] as const).map((seconds) => (
                  <button
                    key={seconds}
                    type="button"
                    className="lunac-shot__mode"
                    data-active={delay === seconds ? "true" : "false"}
                    onClick={() => setDelay(seconds)}
                  >
                    {seconds}s
                  </button>
                ))}
              </span>
            ) : null}
          </div>

          {searchOpen ? (
            <input
              className="lunac-shot__search"
              aria-label="搜索历史"
              placeholder="按文件名筛选…"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
          ) : null}

          {visible.length === 0 ? (
            <p className="lunac-shot__empty">
              {entries.length === 0 ? "还没有截屏，点「开始截屏」" : "没有匹配的历史记录"}
            </p>
          ) : (
            <ul className="lunac-shot__list">
              {visible.map((item) => {
                const meta = item.width && item.height ? `${item.width}×${item.height}` : "已保存";
                return (
                  <li key={item.path}>
                    <button
                      type="button"
                      className="lunac-shot__item"
                      data-active={item.path === shotPath ? "true" : "false"}
                      title={item.path}
                      onClick={() => {
                        setShotPath(item.path);
                        setNotice("");
                      }}
                    >
                      <span className="lunac-shot__item-time">{shotTimeLabel(item.at)}</span>
                      <span className="lunac-shot__item-name">{shotFileName(item.path)}</span>
                      <span className="lunac-shot__item-meta">{meta}</span>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </aside>

        <div className="lunac-shot__preview" aria-label="预览与操作" role="region">
          <div className="lunac-shot__frame">
            {shotPath && !previewFailed ? (
              <img className="lunac-shot__image" src={shotFileUrl(shotPath)} alt="截屏预览" />
            ) : (
              <p className="lunac-shot__empty">
                {previewFailed
                  ? "这张图没能载入预览；仍可直达 OCR 或打开位置"
                  : "选中左侧一条记录即可预览"}
              </p>
            )}
          </div>

          <div className="lunac-shot__actions">
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!shotPath}
              onClick={() => void copy()}
            >
              复制
            </button>
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!shotPath}
              onClick={reveal}
            >
              打开位置
            </button>
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!shotPath}
              onClick={sendToOcr}
            >
              直达 OCR
            </button>
            <button
              type="button"
              className="lunac-settings-button lunac-settings-button--danger"
              disabled={!shotPath}
              onClick={() => void remove(shotPath)}
            >
              删除
            </button>
            <span className="lunac-settings-pane__spacer" />
            <span className="lunac-shot__notice" role="status">
              {notice}
            </span>
          </div>

          {selected && selected.width && selected.height ? (
            <p className="lunac-shot__hint">
              {shotFileName(selected.path)} · {selected.width}×{selected.height}
            </p>
          ) : null}
        </div>
      </div>

      {hotkeyOpen ? (
        <section className="lunac-shot__modal" role="dialog" aria-label="热键设定">
          <header className="lunac-shot__modal-head">
            <span className="lunac-shot__modal-title">热键设定</span>
            <span className="lunac-settings-pane__spacer" />
            <button
              type="button"
              className="lunac-settings-button"
              onClick={() => {
                setRecording(null);
                setHotkeyOpen(false);
              }}
            >
              关闭
            </button>
          </header>
          <p className="lunac-shot__hint">
            点一下按钮，然后按下组合键（需含 Ctrl / Alt / Shift / Meta）；Esc 取消本次录入。
          </p>
          <p className="lunac-shot__hint">{recording ? "请按下组合键…" : notice}</p>
          <div className="lunac-shot__modal-rows">
            {SHOT_HOTKEY_ROWS.map((row) => (
              <div key={row.mode} className="lunac-shot__modal-row">
                <span className="lunac-shot__label">{row.label}</span>
                <span className="lunac-settings-pane__spacer" />
                <button
                  type="button"
                  className="lunac-shot__keycap"
                  aria-label={`${row.label} 热键`}
                  data-recording={recording === row.mode ? "true" : "false"}
                  onClick={() => {
                    setRecording(row.mode);
                    setNotice(`请按下「${row.label}」的组合键`);
                  }}
                >
                  {recording === row.mode ? "按下组合键…" : hotkeys[row.mode]}
                </button>
              </div>
            ))}
          </div>
        </section>
      ) : null}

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
        onAttach={(items) => {
          const entry = items[0];
          if (entry?.path) {
            commitDir(entry.path);
          }
          setDirPickerOpen(false);
        }}
      />
    </section>
  );
}
