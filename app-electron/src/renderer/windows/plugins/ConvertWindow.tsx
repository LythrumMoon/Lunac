/**
 * File convert window (EM-20): PDF / video / audio-extract / audio / image tabs,
 * target pills, input/output columns and progress.
 *
 * Item 6: the input column accepts a dropped video / image / audio file and the
 * `点击选择源文件` button opens the custom `FilePickerModal`. Both hand over the
 * real absolute path (zero-copy) instead of copying the file anywhere.
 *
 * Batch 8（Convert-1）：主区改成紧凑三段式——
 *   ① 上：大拖拽投放区（多文件队列 + 清单 / 大小 / 数量）
 *   ② 中：源格式 → 目标格式胶囊单选 + 折叠参数 + 输出目录
 *   ③ 下：全宽操作栏（进度条 + 百分比 + 取消 / 开始 / 打开目录）
 */

import { useEffect, useMemo, useState } from "react";

import { daemonPostJson } from "../../api/daemonBridge";
import { FilePickerModal } from "../chat/FilePickerModal";
import { resolveDroppedFilePath } from "../../utils/attachments";
import { loadConvertPickerEntries } from "../../utils/pickerEntries";

export type ConvertTab = "pdf" | "video" | "extract" | "audio" | "image";

export interface ConvertTabDef {
  id: ConvertTab;
  label: string;
  targets: string[];
}

export const CONVERT_TABS: ReadonlyArray<ConvertTabDef> = [
  { id: "pdf", label: "PDF 转换", targets: ["docx", "pptx", "xlsx", "png"] },
  { id: "video", label: "视频格式转换", targets: ["mp4", "mkv", "webm", "avi", "mov", "gif"] },
  { id: "extract", label: "视频音频提取", targets: ["mp3", "wav", "flac", "m4a", "aac", "ogg"] },
  { id: "audio", label: "音频格式转换", targets: ["mp3", "wav", "flac", "m4a", "aac", "ogg"] },
  { id: "image", label: "图片格式转换", targets: ["png", "jpg", "webp", "bmp", "tiff", "gif"] },
];

export function targetsForTab(tab: ConvertTab): string[] {
  return CONVERT_TABS.find((item) => item.id === tab)?.targets ?? [];
}

/** Directory listing for `FilePickerModal`, served by the daemon fs core. */
export { loadConvertPickerEntries } from "../../utils/pickerEntries";

export interface ConvertPlan {
  kind?: string;
  targets?: string[];
  error?: string;
  engine?: string;
  engineFound?: boolean;
}

export interface ConvertWindowProps {
  initialTab?: ConvertTab;
  inputPath?: string;
  /** Attachments handed over by a launcher smart row (Bug 4). */
  initialFiles?: string[];
  outputPath?: string;
  plan?: ConvertPlan | null;
  target?: string;
  progress?: number;
  status?: string;
  busy?: boolean;
  engineReady?: boolean;
  onTabChange?: (tab: ConvertTab) => void;
  onTargetChange?: (target: string) => void;
  onPickInput?: () => void;
  onPickOutput?: () => void;
  onConvert?: (input: string, target: string) => void;
  onCancel?: () => void;
  onClose?: () => void;
  /** Bug 10: inside the toolbox the shared WindowHeader owns the title bar. */
  showHead?: boolean;
}

export const CONVERT_PLAN_ROUTE = "/api/tools/convert/plan";
export const CONVERT_RUN_ROUTE = "/api/tools/convert/run";

/** One daemon POST through `daemonBridge` (loopback handshake + Bearer token). */
async function postConvertJson<T>(route: string, body: Record<string, unknown>): Promise<T> {
  return daemonPostJson<T>(route, body);
}

/** Best-effort plan probe answering `{ ok, plan: { kind, targets, engine } }`. */
export async function loadConvertPlan(path: string): Promise<ConvertPlan | null> {
  if (!path.trim()) {
    return null;
  }
  try {
    const payload = await postConvertJson<{ plan?: ConvertPlan }>(CONVERT_PLAN_ROUTE, { path });
    return payload?.plan ?? null;
  } catch {
    return null;
  }
}

/** 源文件扩展名（小写、不带点）；没有扩展名时回空串。 */
export function sourceFormatOf(path: string): string {
  const flat = path.trim().replace(/\\/g, "/");
  const name = flat.slice(flat.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

/** 文件名（不含目录）；路径为空时回空串。 */
export function baseNameOf(path: string): string {
  const flat = path.trim().replace(/\\/g, "/");
  return flat.slice(flat.lastIndexOf("/") + 1);
}

/** 人话字节数（1.2 MB）；未知大小回空串。 */
export function formatBytes(size: number | undefined): string {
  if (size === undefined || !Number.isFinite(size) || size <= 0) {
    return "";
  }
  if (size < 1024) {
    return `${size} B`;
  }
  if (size < 1024 * 1024) {
    return `${(size / 1024).toFixed(1)} KB`;
  }
  return `${(size / (1024 * 1024)).toFixed(1)} MB`;
}

/** 按当前分类的文件大小上限，用来判断目标格式是否明显不匹配。 */
export const CONVERT_OPTION_ROWS: ReadonlyArray<{ id: string; label: string; desc: string }> = [
  { id: "quality", label: "高画质优先", desc: "码率更高，转换更慢" },
  { id: "fast", label: "快速模式", desc: "优先速度，质量略降" },
  { id: "keepName", label: "同名覆盖源文件", desc: "关闭时自动追加序号" },
];

export function ConvertWindow({
  initialTab = "pdf",
  inputPath = "",
  outputPath = "",
  plan = null,
  target: initialTarget,
  progress = 0,
  status,
  busy = false,
  engineReady = true,
  onTabChange,
  onTargetChange,
  onPickInput,
  onPickOutput,
  onConvert,
  onCancel,
  onClose,
  showHead = true,
  initialFiles = [],
}: ConvertWindowProps) {
  const [tab, setTab] = useState<ConvertTab>(initialTab);
  const [target, setTarget] = useState(
    initialTarget ?? targetsForTab(initialTab)[0] ?? "",
  );
  // Zero-copy: the picked / dropped absolute paths stay the single source of
  // truth, and the external `inputPath` prop still wins when the host owns it.
  const [queue, setQueue] = useState<string[]>([]);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [outputPickerOpen, setOutputPickerOpen] = useState(false);
  const [pickedOutput, setPickedOutput] = useState("");
  const [dragging, setDragging] = useState(false);
  const [lastDir, setLastDir] = useState("");
  const [localPlan, setLocalPlan] = useState<ConvertPlan | null>(null);
  const [localProgress, setLocalProgress] = useState(0);
  const [localBusy, setLocalBusy] = useState(false);
  const [localStatus, setLocalStatus] = useState("");
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [selectedOption, setSelectedOption] = useState("quality");
  const files = useMemo(() => {
    const merged = [...(inputPath ? [inputPath] : []), ...initialFiles.filter(Boolean), ...queue];
    return merged.filter((item, index) => merged.indexOf(item) === index);
  }, [initialFiles, inputPath, queue]);
  const sourcePath = files[0] ?? "";
  const targetDir = outputPath || pickedOutput;
  const targets = targetsForTab(tab);
  const handedOver = initialFiles.join("|");
  const activePlan = plan ?? localPlan;
  const activeProgress = localBusy ? localProgress : progress || localProgress;
  const activeBusy = busy || localBusy;
  const sourceFormat = sourceFormatOf(sourcePath);

  const chooseSource = () => {
    if (onPickInput) {
      onPickInput();
      return;
    }
    setPickerOpen(true);
  };

  const chooseOutput = () => {
    if (onPickOutput) {
      onPickOutput();
      return;
    }
    setOutputPickerOpen(true);
  };

  const enqueue = (paths: readonly string[]) => {
    const clean = paths.map((item) => item.trim()).filter(Boolean);
    if (clean.length === 0) {
      return;
    }
    setQueue((current) => {
      const merged = [...current, ...clean];
      return merged.filter((item, index) => merged.indexOf(item) === index);
    });
    const first = clean[0];
    setLastDir(first.replace(/[\\/][^\\/]*$/, ""));
  };

  const removeFromQueue = (path: string) => {
    setQueue((current) => current.filter((item) => item !== path));
  };

  const runConvert = async (input: string, next: string) => {
    if (onConvert) {
      onConvert(input, next);
      return;
    }
    setLocalBusy(true);
    setLocalProgress(12);
    setLocalStatus("正在规划转换…");
    try {
      const planned = await loadConvertPlan(input);
      if (planned) {
        setLocalPlan(planned);
        if (planned.error) {
          setLocalProgress(0);
          setLocalStatus(`无法转换: ${planned.error}`);
          return;
        }
      }
      setLocalProgress(45);
      setLocalStatus("正在转换…");
      const payload = await postConvertJson<{ ok?: boolean; output?: string; error?: string }>(
        CONVERT_RUN_ROUTE,
        { path: input, target: next, outDir: targetDir },
      );
      if (payload?.ok === false || payload?.error) {
        setLocalProgress(0);
        setLocalStatus(`转换失败: ${payload?.error ?? "未知错误"}`);
        return;
      }
      setLocalProgress(100);
      setLocalStatus(payload?.output ? `已生成 ${payload.output}` : "转换完成");
    } catch (error) {
      setLocalProgress(0);
      setLocalStatus(`转换失败: ${error instanceof Error ? error.message : String(error)}`);
    } finally {
      setLocalBusy(false);
    }
  };

  const acceptDrop = (event: React.DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    setDragging(false);
    const dropped = Array.from(event.dataTransfer?.files ?? [])
      .map((file) => resolveDroppedFilePath(file))
      .filter((path): path is string => Boolean(path));
    if (dropped.length > 0) {
      enqueue(dropped);
    }
  };

  const chooseTab = (next: ConvertTab) => {
    setTab(next);
    const first = targetsForTab(next)[0] ?? "";
    setTarget(first);
    onTabChange?.(next);
    onTargetChange?.(first);
  };

  const chooseTarget = (value: string) => {
    setTarget(value);
    onTargetChange?.(value);
  };

  // Bug 4: a launcher smart row can hand a file over after the first mount, so
  // the picker is re-opened once per new hand-off list instead of silently
  // dropping the attachment.
  useEffect(() => {
    if (!handedOver || inputPath) {
      return;
    }
    onPickInput?.();
    // Keyed on the hand-off list; re-running per render would loop the picker.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [handedOver]);

  const message =
    status ??
    (localStatus || activePlan?.error || (activeBusy ? "转换中…" : "选择文件与目标格式后开始"));

  return (
    <section className="lunac-convert" aria-label="文件转换">
      {showHead ? (
        <header className="lunac-convert__head">
          <span className="lunac-settings-window__title">文件转换</span>
          <span className="lunac-settings-pane__spacer" />
          <span className="lunac-settings-badge">{engineReady ? "引擎就绪" : "引擎缺失"}</span>
          {onClose ? (
            <button type="button" className="lunac-settings-window__close" aria-label="关闭文件转换" onClick={onClose}>
              ×
            </button>
          ) : null}
        </header>
      ) : null}

      <div className="lunac-convert__body">
        <nav className="lunac-convert__tabs" aria-label="转换类型">
          {CONVERT_TABS.map((item) => (
            <button
              key={item.id}
              type="button"
              className="lunac-convert__tab"
              data-active={tab === item.id ? "true" : "false"}
              onClick={() => chooseTab(item.id)}
            >
              {item.label}
            </button>
          ))}
        </nav>

        <div className="lunac-convert__main">
          <div
            className="lunac-convert__dropzone"
            data-dragging={dragging ? "true" : "false"}
            onDragOver={(event) => {
              event.preventDefault();
              setDragging(true);
            }}
            onDragLeave={() => setDragging(false)}
            onDrop={acceptDrop}
          >
            <div className="lunac-convert__dropzone-head">
              <span className="lunac-convert__dropzone-title">
                {files.length > 0
                  ? `已选 ${files.length} 个文件`
                  : "把文件拖到这里，或点右侧选择"}
              </span>
              <span className="lunac-settings-pane__spacer" />
              <button type="button" className="lunac-settings-button" onClick={chooseSource}>
                选择源文件
              </button>
            </div>
            {files.length === 0 ? (
              <div className="lunac-convert__dropzone-hint">
                支持多文件队列：拖入就会按当前分类排好顺序
              </div>
            ) : (
              <ul className="lunac-convert__queue" aria-label="待转换文件">
                {files.map((path) => (
                  <li key={path} className="lunac-convert__queue-row">
                    <span className="lunac-convert__queue-name">{baseNameOf(path)}</span>
                    <span className="lunac-convert__queue-meta">{path}</span>
                    <button
                      type="button"
                      className="lunac-convert__queue-remove"
                      aria-label={`移除 ${baseNameOf(path)}`}
                      onClick={() => removeFromQueue(path)}
                    >
                      ×
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </div>

          <div className="lunac-convert__middle">
            <div className="lunac-convert__formats">
              <span className="lunac-convert__format lunac-convert__format--source">
                {sourceFormat ? `.${sourceFormat}` : "源格式"}
              </span>
              <span className="lunac-convert__arrow" aria-hidden="true">
                →
              </span>
              <div className="lunac-convert__pills" role="group" aria-label="目标格式">
                {targets.map((value) => (
                  <button
                    key={value}
                    type="button"
                    className="lunac-convert__pill"
                    data-active={target === value ? "true" : "false"}
                    onClick={() => chooseTarget(value)}
                  >
                    .{value}
                  </button>
                ))}
              </div>
            </div>

            <div className="lunac-convert__row">
              <button
                type="button"
                className="lunac-settings-button"
                aria-expanded={optionsOpen}
                onClick={() => setOptionsOpen((value) => !value)}
              >
                {optionsOpen ? "收起参数" : "高级参数"}
              </button>
              <span className="lunac-convert__format">{targetDir || "默认保存到源文件目录"}</span>
              <span className="lunac-settings-pane__spacer" />
              <button type="button" className="lunac-settings-button" onClick={chooseOutput}>
                选择输出目录
              </button>
            </div>

            {optionsOpen ? (
              <div className="lunac-convert__options" role="group" aria-label="转换参数">
                {CONVERT_OPTION_ROWS.map((row) => (
                  <button
                    key={row.id}
                    type="button"
                    className="lunac-convert__option"
                    data-active={selectedOption === row.id ? "true" : "false"}
                    onClick={() => setSelectedOption(row.id)}
                  >
                    <span className="lunac-convert__option-label">{row.label}</span>
                    <span className="lunac-convert__option-desc">{row.desc}</span>
                  </button>
                ))}
              </div>
            ) : null}
          </div>

          <div className="lunac-convert__progress">
            <div className="lunac-convert__bar">
              <span style={{ width: `${Math.max(0, Math.min(100, activeProgress))}%` }} />
            </div>
            <span className="lunac-convert__percent">{Math.round(activeProgress)}%</span>
            {activeBusy ? (
              <button type="button" className="lunac-settings-button" onClick={() => onCancel?.()}>
                取消
              </button>
            ) : (
              <button
                type="button"
                className="lunac-settings-button"
                disabled={!sourcePath || !target || !engineReady || activeBusy}
                onClick={() => void runConvert(sourcePath, target)}
              >
                开始转换
              </button>
            )}
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!(outputPath || pickedOutput)}
              onClick={() => {
                const folder = outputPath || pickedOutput;
                if (!folder) {
                  return;
                }
                void window.lunac?.revealInFolder?.(folder).catch(() => {});
              }}
            >
              打开目录
            </button>
            <span className="lunac-convert__message" role="status">
              {message}
            </span>
          </div>
        </div>
      </div>

      <FilePickerModal
        open={pickerOpen}
        title="选择源文件"
        initialPath={lastDir}
        loadEntries={loadConvertPickerEntries}
        directoryMode={false}
        multiSelect
        allowFolders={false}
        pickMode="file"
        onClose={() => setPickerOpen(false)}
        onAttach={(entries) => {
          const paths = entries.map((entry) => entry.path).filter(Boolean);
          if (paths.length > 0) {
            enqueue(paths);
          }
          setPickerOpen(false);
        }}
      />

      <FilePickerModal
        open={outputPickerOpen}
        title="选择输出目录"
        initialPath={targetDir || lastDir}
        loadEntries={loadConvertPickerEntries}
        directoryMode
        multiSelect={false}
        allowFolders
        pickMode="directory"
        onClose={() => setOutputPickerOpen(false)}
        onAttach={(entries) => {
          const entry = entries[0];
          if (entry?.path) {
            setPickedOutput(entry.path);
          }
          setOutputPickerOpen(false);
        }}
      />
    </section>
  );
}
