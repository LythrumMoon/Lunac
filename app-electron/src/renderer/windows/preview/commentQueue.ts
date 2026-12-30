/**
 * Track C · 预览工作区「区域框选 Comment」统一队列。
 *
 * 图片预览与网页预览共用同一份批注队列：框选（归一化 `0..1` 坐标）→ 裁局部图
 * 落盘 → 批注正文。队列是模块级 store（跨组件共享），配 `useSyncExternalStore`
 * 订阅；输入框顶部的 `N Comments` 胶囊与发送时的自动拼接都读这一份数据，
 * 不另存第二份状态。
 *
 * 局部图落盘复用既有的 `window.lunac.stageClipboardImage` 通道
 * （`lunac:stage-clipboard-image` → `<data root>/cache/media/clipboard/<hash>.png`）。
 * 选它而不是新开 `cache/media/comments/` 的原因有两条：
 *   · `cache/media/clipboard/` 是 `core-agent` 读守卫唯一豁免的缓存目录，批注
 *     裁剪图必须能被模型的 `Read` / `OcrImage` 打开；
 *   · 新增目录需要同时改 preload 桥与主进程 IPC，超出本次改动的文件范围。
 */

import { useSyncExternalStore } from "react";

export interface PreviewComment {
  id: string;
  kind: "image" | "browser";
  sourcePathOrUrl: string;
  normRect: { x: number; y: number; w: number; h: number };
  cropImagePath: string;
  domSummary?: { tag?: string; id?: string; className?: string; text?: string };
  text: string;
  createdAt: number;
}

/** `add()` 的入参：`id` / `createdAt` 缺省由 store 分配。 */
export interface PreviewCommentInput {
  id?: string;
  kind: PreviewComment["kind"];
  sourcePathOrUrl: string;
  normRect: PreviewComment["normRect"];
  cropImagePath?: string;
  domSummary?: PreviewComment["domSummary"];
  text: string;
  createdAt?: number;
}

/** 批注正文上限（太长的粘贴文本只会淹没对话）。 */
export const COMMENT_TEXT_MAX = 400;
/** 网页 DOM 摘要文本上限。 */
export const COMMENT_DOM_TEXT_MAX = 120;

let comments: readonly PreviewComment[] = [];
let focusedId: string | null = null;
const listeners = new Set<() => void>();
let sequence = 0;

function emit(): void {
  for (const listener of [...listeners]) {
    listener();
  }
}

/** 订阅队列变化；返回取消订阅函数。 */
export function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** 当前全部批注（按创建顺序）；快照引用只在真正变化时更新。 */
export function getComments(): readonly PreviewComment[] {
  return comments;
}

export function getCommentCount(): number {
  return comments.length;
}

export function getFocusedCommentId(): string | null {
  return focusedId;
}

function clampText(value: string, max: number): string {
  const flat = (value ?? "").trim();
  return flat.length <= max ? flat : `${flat.slice(0, Math.max(0, max - 3)).trimEnd()}...`;
}

function nextId(): string {
  sequence += 1;
  return `comment-${Date.now()}-${sequence}`;
}

/** 入队一条批注，返回落库后的完整对象。 */
export function add(input: PreviewCommentInput): PreviewComment {
  const comment: PreviewComment = {
    id: input.id ?? nextId(),
    kind: input.kind,
    sourcePathOrUrl: input.sourcePathOrUrl,
    normRect: {
      x: clampUnit(input.normRect?.x ?? 0),
      y: clampUnit(input.normRect?.y ?? 0),
      w: clampUnit(input.normRect?.w ?? 0),
      h: clampUnit(input.normRect?.h ?? 0),
    },
    cropImagePath: (input.cropImagePath ?? "").trim(),
    domSummary: input.domSummary,
    text: clampText(input.text, COMMENT_TEXT_MAX),
    createdAt: input.createdAt ?? Date.now(),
  };
  comments = [...comments, comment];
  emit();
  return comment;
}

export type PreviewCommentPatch = Partial<
  Pick<PreviewComment, "sourcePathOrUrl" | "normRect" | "cropImagePath" | "domSummary" | "text">
>;

/** 改一条批注（正文 / 定位 / 局部图）；找不到返回 `null`。 */
export function update(id: string, patch: PreviewCommentPatch): PreviewComment | null {
  let updated: PreviewComment | null = null;
  comments = comments.map((comment) => {
    if (comment.id !== id) {
      return comment;
    }
    updated = {
      ...comment,
      ...patch,
      normRect: patch.normRect
        ? {
            x: clampUnit(patch.normRect.x),
            y: clampUnit(patch.normRect.y),
            w: clampUnit(patch.normRect.w),
            h: clampUnit(patch.normRect.h),
          }
        : comment.normRect,
      cropImagePath:
        patch.cropImagePath === undefined ? comment.cropImagePath : patch.cropImagePath.trim(),
      text: patch.text === undefined ? comment.text : clampText(patch.text, COMMENT_TEXT_MAX),
    };
    return updated;
  });
  if (updated) {
    emit();
  }
  return updated;
}

/** 删一条批注；返回是否真的删掉了。 */
export function remove(id: string): boolean {
  const next = comments.filter((comment) => comment.id !== id);
  if (next.length === comments.length) {
    return false;
  }
  comments = next;
  if (focusedId === id) {
    focusedId = null;
  }
  emit();
  return true;
}

/** 清空整个队列（发送成功后调用）。 */
export function clear(): void {
  if (comments.length === 0 && focusedId === null) {
    return;
  }
  comments = [];
  focusedId = null;
  emit();
}

/**
 * 定位一条批注：预览侧订阅后高亮对应标记。
 *
 * 同时抛一个 `lunac:comment-focus` 事件，宿主（预览面板 / 独立预览窗）如需
 * 切换到来源标签页可以监听它，不必与队列直接耦合。
 */
export function focus(id: string | null): void {
  const target = id ? comments.find((comment) => comment.id === id) ?? null : null;
  focusedId = target ? target.id : null;
  emit();
  if (target && typeof window !== "undefined" && typeof CustomEvent === "function") {
    window.dispatchEvent(new CustomEvent("lunac:comment-focus", { detail: { ...target } }));
  }
}

/** 归一化坐标钳到 `0..1`。 */
export function clampUnit(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }
  return Math.min(1, Math.max(0, value));
}

/** `x=12.3% y=45.6% w=10.0% h=20.0%` —— 归一化区域的稳定文本形式。 */
export function formatNormRect(rect: PreviewComment["normRect"]): string {
  const pct = (value: number) => `${(clampUnit(value) * 100).toFixed(1)}%`;
  return `x=${pct(rect.x)} y=${pct(rect.y)} w=${pct(rect.w)} h=${pct(rect.h)}`;
}

/** `img#hero.cover "按钮文字"` —— 网页选区中心的元素摘要。 */
export function formatDomSummary(dom?: PreviewComment["domSummary"]): string {
  if (!dom) {
    return "";
  }
  const tag = (dom.tag ?? "").trim().toLowerCase();
  const id = (dom.id ?? "").trim();
  const classes = (dom.className ?? "")
    .trim()
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 3)
    .join(".");
  const text = clampText(dom.text ?? "", COMMENT_DOM_TEXT_MAX);
  let selector = tag;
  if (id) {
    selector += `#${id}`;
  }
  if (classes) {
    selector += `.${classes}`;
  }
  return [selector, text ? `"${text}"` : ""].filter(Boolean).join(" ");
}

export function commentKindLabel(kind: PreviewComment["kind"]): string {
  return kind === "image" ? "图片" : "网页";
}

/** 单条批注的消息块（`index` 为 1 基序号，与预览里的序号标记一致）。 */
export function formatCommentBlock(comment: PreviewComment, index: number): string {
  const lines = [
    `[批注 ${index} · ${commentKindLabel(comment.kind)} · ${comment.sourcePathOrUrl}]`,
    `区域: ${formatNormRect(comment.normRect)}`,
    `局部图: ${comment.cropImagePath || "未落盘"}`,
  ];
  const dom = formatDomSummary(comment.domSummary);
  if (dom) {
    lines.push(`DOM: ${dom}`);
  }
  lines.push(`内容: ${comment.text || "（无正文）"}`);
  return lines.join("\n");
}

export interface ComposedComments {
  /** 待并入本轮真实图片附件的局部图路径（去重、保序）。 */
  imagePaths: string[];
  /** 待拼入发送内容的结构化位置 / DOM / 批注正文块。 */
  text: string;
}

/** 把整条队列格式化成「图片路径数组 + 结构化消息块」。 */
export function composeCommentsPrompt(
  list: readonly PreviewComment[] = comments,
): ComposedComments {
  if (list.length === 0) {
    return { imagePaths: [], text: "" };
  }
  const imagePaths: string[] = [];
  for (const comment of list) {
    const path = comment.cropImagePath.trim();
    if (path && !imagePaths.includes(path)) {
      imagePaths.push(path);
    }
  }
  const blocks = list.map((comment, index) => formatCommentBlock(comment, index + 1));
  return {
    imagePaths,
    text: ["[预览区域批注]", ...blocks].join("\n"),
  };
}

/** 队列里的局部图路径（等价于 `composeCommentsPrompt().imagePaths`）。 */
export function commentImagePaths(list: readonly PreviewComment[] = comments): string[] {
  return composeCommentsPrompt(list).imagePaths;
}

/**
 * 把裁切出的 PNG data URL 落盘，返回绝对路径；桥不可用 / 落盘失败返回 `""`。
 *
 * 走既有 `stageClipboardImage`（`cache/media/clipboard/<hash>.png`）：内容寻址
 * 天然去重，且是 agent 读守卫豁免的目录。
 */
export async function stageCommentCrop(dataUrl: string, mime = "image/png"): Promise<string> {
  if (!dataUrl || !mime) {
    return "";
  }
  if (typeof window === "undefined") {
    return "";
  }
  const bridge = (
    window as unknown as {
      lunac?: {
        stageClipboardImage?: (payload: { data: string; mime: string }) => Promise<string | null>;
      };
    }
  ).lunac?.stageClipboardImage;
  if (typeof bridge !== "function") {
    return "";
  }
  try {
    const staged = await bridge({ data: dataUrl, mime });
    return typeof staged === "string" ? staged.trim() : "";
  } catch (error) {
    console.warn("[preview] 批注局部图落盘失败", error);
    return "";
  }
}

/** 队列对象形式（便于一次性注入 / 单测）。 */
export const commentQueue = {
  add,
  update,
  remove,
  clear,
  focus,
  subscribe,
  list: getComments,
  count: getCommentCount,
  focusedId: getFocusedCommentId,
  compose: composeCommentsPrompt,
};

/** React 订阅：批注队列快照（`useSyncExternalStore` 单源）。 */
export function useCommentQueue(): readonly PreviewComment[] {
  return useSyncExternalStore(subscribe, getComments, getComments);
}

/** React 订阅：当前被聚焦的批注 id（跳过预览定位 / 高亮用）。 */
export function useFocusedCommentId(): string | null {
  return useSyncExternalStore(subscribe, getFocusedCommentId, getFocusedCommentId);
}
