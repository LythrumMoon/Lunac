/**
 * P1.1: 轻量 URL 浏览标签页。
 *
 * 只放行 `http:` / `https:`：其余协议（`file:` / `javascript:` / `data:` …）
 * 一律拒载并给一句短提示。真 Electron 里用 `<webview>`（与 Computer Use
 * 网页通道同一条安全路径：主进程 `will-attach-webview` 已关掉 Node 注入）；
 * jsdom / 浏览器预览没有 webview 标签，退化成「在系统浏览器打开」提示。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { Webview, hasElectronHost, normalizeAddress } from "./ComputerUsePanel";
import { isExternalBrowserUrl, openUrlInSystemBrowser } from "../../utils/systemBrowser";
import { RegionCommentOverlay } from "./RegionCommentOverlay";
import {
  COMMENT_DOM_TEXT_MAX,
  add as addComment,
  focus as focusComment,
  remove as removeComment,
  stageCommentCrop,
  update as updateComment,
  useCommentQueue,
  useFocusedCommentId,
  type PreviewComment,
} from "./commentQueue";

/** `webview.capturePage(rect)` 返回的 NativeImage 子集。 */
type CapturedNativeImage = { toDataURL?: () => string };

/** webview 宿主上用到的导航方法（Electron WebviewTag 的子集）。 */
type UrlWebviewElement = HTMLElement & {
  loadURL?: (url: string) => void;
  reload?: () => void;
  goBack?: () => void;
  goForward?: () => void;
  canGoBack?: () => boolean;
  canGoForward?: () => boolean;
  getURL?: () => string;
  /** 按客页视口 CSS 像素截局部图（原生 `capturePage`）。 */
  capturePage?: (rect?: {
    x: number;
    y: number;
    width: number;
    height: number;
  }) => Promise<CapturedNativeImage | null>;
  /** 只读执行客页脚本（读取框选中心的元素摘要）。 */
  executeJavaScript?: (code: string) => Promise<unknown>;
};

/**
 * 框选中心元素摘要的**纯只读**探针：只读 `elementFromPoint` + `textContent`，
 * 不写 DOM、不改样式。坐标先夹到整数再拼入，不传任何宿主数据给客页。
 */
export function buildRegionProbeScript(cx: number, cy: number): string {
  const x = Math.round(Number.isFinite(cx) ? cx : 0);
  const y = Math.round(Number.isFinite(cy) ? cy : 0);
  return (
    "(function(){try{" +
    `var el=document.elementFromPoint(${x},${y});` +
    "if(!el)return null;" +
    'var t=String(el.textContent||"").replace(/\\s+/g," ").trim().slice(0,120);' +
    "return{" +
    'tag:el.tagName?String(el.tagName).toLowerCase():"",' +
    'id:el.id?String(el.id):"",' +
    'className:typeof el.className==="string"?el.className.slice(0,120):"",' +
    "text:t};" +
    "}catch(e){return null;}})()"
  );
}

/** 客页返回值 -> 结构化 DOM 摘要；形状不对或全空时返回 `undefined`。 */
export function normalizeDomSummary(raw: unknown): PreviewComment["domSummary"] | undefined {
  if (!raw || typeof raw !== "object") {
    return undefined;
  }
  const source = raw as { tag?: unknown; id?: unknown; className?: unknown; text?: unknown };
  const text = (value: unknown, max: number) =>
    typeof value === "string" ? value.trim().slice(0, max) : "";
  const summary = {
    tag: text(source.tag, 40).toLowerCase(),
    id: text(source.id, 80),
    className: text(source.className, 120),
    text: text(source.text, COMMENT_DOM_TEXT_MAX),
  };
  return summary.tag || summary.id || summary.className || summary.text ? summary : undefined;
}

/** 只读读取框选中心的元素摘要；页面未就绪 / 被限制时静默降级为 `undefined`。 */
async function readRegionElementSummary(
  view: UrlWebviewElement,
  cx: number,
  cy: number,
): Promise<PreviewComment["domSummary"] | undefined> {
  if (typeof view.executeJavaScript !== "function") {
    return undefined;
  }
  try {
    return normalizeDomSummary(await view.executeJavaScript(buildRegionProbeScript(cx, cy)));
  } catch {
    return undefined;
  }
}

/** 截取 `pixelRect` 对应的局部画面；没有原生 `capturePage` 时返回 `""`。 */
async function captureRegionDataUrl(
  view: UrlWebviewElement,
  pixelRect: { x: number; y: number; w: number; h: number },
): Promise<string> {
  if (typeof view.capturePage !== "function") {
    return "";
  }
  try {
    const image = await view.capturePage({
      x: Math.max(0, Math.round(pixelRect.x)),
      y: Math.max(0, Math.round(pixelRect.y)),
      width: Math.max(1, Math.round(pixelRect.w)),
      height: Math.max(1, Math.round(pixelRect.h)),
    });
    const dataUrl = image && typeof image.toDataURL === "function" ? image.toDataURL() : "";
    return dataUrl.startsWith("data:image/") ? dataUrl : "";
  } catch (error) {
    console.warn("[preview] 网页局部截图失败", error);
    return "";
  }
}

/** 只有 http / https 能进内嵌浏览；解析失败的输入也算不安全。 */
export function isBrowsableUrl(raw: string): boolean {
  return isExternalBrowserUrl(raw);
}

/** 地址栏输入 -> 可浏览 URL；空串表示「这不是一个能打开的网址」。 */
export function toBrowsableUrl(input: string): string {
  const candidate = normalizeAddress(input);
  return isBrowsableUrl(candidate) ? candidate : "";
}

/** 标签页标题：用域名而不是路径末段（`预览 example.com`）。 */
export function urlTabTitle(url: string): string {
  try {
    const parsed = new URL((url ?? "").trim());
    return parsed.host || parsed.protocol.replace(":", "");
  } catch {
    return "网页";
  }
}

export interface UrlPreviewProps {
  url: string;
  /** 用户在地址栏跳转后回写标签页，刷新 / 重开都还是这个地址。 */
  onNavigate?: (url: string) => void;
  className?: string;
}

export function UrlPreview({ url, onNavigate, className }: UrlPreviewProps) {
  const nativeHost = useMemo(() => hasElectronHost(), []);
  const viewRef = useRef<UrlWebviewElement | null>(null);
  const [address, setAddress] = useState(url);
  /** 喂给 `<webview src>` 的地址：只在显式跳转（外部传入 / 地址栏回车）时变。 */
  const [src, setSrc] = useState(url);
  /** webview 当前实际所在的地址：用于「在系统浏览器打开」。 */
  const [live, setLive] = useState(url);
  const [rejected, setRejected] = useState("");
  const [canBack, setCanBack] = useState(false);
  const [canForward, setCanForward] = useState(false);
  const [commentMode, setCommentMode] = useState(false);
  const comments = useCommentQueue();
  const focusedCommentId = useFocusedCommentId();

  useEffect(() => {
    setAddress(url);
    setSrc(url);
    setLive(url);
    setRejected("");
  }, [url]);

  const safe = isBrowsableUrl(live);
  const shown = safe ? (nativeHost ? src : "") : "";

  const syncHistory = useCallback(() => {
    const view = viewRef.current;
    if (!view) {
      return;
    }
    const current = view.getURL?.() ?? "";
    // 页内跳转只更新「当前地址」，不回写标签页 —— 回写会让 `src` 变化，
    // webview 就会把刚跳到的页面再加载一遍。
    if (isBrowsableUrl(current) && current !== live) {
      setLive(current);
      setAddress(current);
    }
    setCanBack(Boolean(view.canGoBack?.()));
    setCanForward(Boolean(view.canGoForward?.()));
  }, [live]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view || !shown) {
      return;
    }
    const onDidNavigate = () => syncHistory();
    view.addEventListener("did-navigate", onDidNavigate);
    view.addEventListener("did-navigate-in-page", onDidNavigate);
    view.addEventListener("dom-ready", onDidNavigate);
    return () => {
      view.removeEventListener("did-navigate", onDidNavigate);
      view.removeEventListener("did-navigate-in-page", onDidNavigate);
      view.removeEventListener("dom-ready", onDidNavigate);
    };
  }, [shown, syncHistory]);

  const go = (input: string) => {
    const target = toBrowsableUrl(input);
    if (!target) {
      setRejected("只能打开 http:// 或 https:// 地址");
      return;
    }
    setRejected("");
    setSrc(target);
    setLive(target);
    setAddress(target);
    onNavigate?.(target);
  };

  const run = (action: "back" | "forward" | "reload") => {
    const view = viewRef.current;
    if (!view) {
      return;
    }
    if (action === "back") {
      view.goBack?.();
    } else if (action === "forward") {
      view.goForward?.();
    } else {
      view.reload?.();
    }
    syncHistory();
  };

  /** 批注归属的地址：跟当前实际页面走，而不是只认原始 `src`。 */
  const commentSource = live || url;

  const pageComments = useMemo(
    () =>
      comments
        .map((comment, index) => ({ comment, index: index + 1 }))
        .filter(
          (item): item is { comment: PreviewComment; index: number } =>
            item.comment.kind === "browser" && item.comment.sourcePathOrUrl === commentSource,
        ),
    [commentSource, comments],
  );

  const handleCreateComment = useCallback(
    async ({
      normRect,
      pixelRect,
      text,
    }: {
      normRect: { x: number; y: number; w: number; h: number };
      pixelRect: { x: number; y: number; w: number; h: number };
      text: string;
    }) => {
      const view = viewRef.current;
      const dataUrl = view ? await captureRegionDataUrl(view, pixelRect) : "";
      const cropImagePath = dataUrl ? await stageCommentCrop(dataUrl) : "";
      const domSummary = view
        ? await readRegionElementSummary(
            view,
            pixelRect.x + pixelRect.w / 2,
            pixelRect.y + pixelRect.h / 2,
          )
        : undefined;
      addComment({
        kind: "browser",
        sourcePathOrUrl: commentSource,
        normRect,
        cropImagePath,
        domSummary,
        text,
      });
    },
    [commentSource],
  );

  return (
    <section
      className={className ? `lunac-url-preview ${className}` : "lunac-url-preview"}
      data-testid="url-preview"
      aria-label="网页预览"
    >
      <div className="lunac-url-preview__nav" role="toolbar" aria-label="网页导航">
        <button
          type="button"
          className="lunac-url-preview__nav-button"
          title="后退"
          aria-label="后退"
          data-testid="url-preview-back"
          disabled={!shown || !canBack}
          onClick={() => run("back")}
        >
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M15 5l-7 7 7 7" />
          </svg>
        </button>
        <button
          type="button"
          className="lunac-url-preview__nav-button"
          title="前进"
          aria-label="前进"
          data-testid="url-preview-forward"
          disabled={!shown || !canForward}
          onClick={() => run("forward")}
        >
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M9 5l7 7-7 7" />
          </svg>
        </button>
        <button
          type="button"
          className="lunac-url-preview__nav-button"
          title="刷新"
          aria-label="刷新"
          data-testid="url-preview-reload"
          disabled={!shown}
          onClick={() => run("reload")}
        >
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M20 11a8 8 0 1 0-2.3 6.3" />
            <path d="M20 5v6h-6" />
          </svg>
        </button>
        <input
          type="text"
          className="lunac-url-preview__address"
          data-testid="url-preview-address"
          aria-label="网址"
          value={address}
          spellCheck={false}
          placeholder="输入 http(s) 地址后回车"
          onChange={(event) => setAddress(event.target.value)}
          onKeyDown={(event) => {
            if (event.key !== "Enter") {
              return;
            }
            go(address);
            (event.currentTarget as HTMLInputElement).blur();
          }}
        />
        <button
          type="button"
          className="lunac-url-preview__nav-button"
          title="框选批注"
          aria-label="框选批注"
          aria-pressed={commentMode}
          data-active={commentMode ? "true" : "false"}
          data-testid="url-preview-comment-toggle"
          disabled={!shown}
          onClick={() => setCommentMode((open) => !open)}
        >
          框选批注
        </button>
        <button
          type="button"
          className="lunac-url-preview__nav-button"
          title="在系统浏览器打开"
          aria-label="在系统浏览器打开"
          data-testid="url-preview-external"
          disabled={!safe}
          onClick={() => openUrlInSystemBrowser(live)}
        >
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M14 4h6v6" />
            <path d="M20 4l-8.5 8.5" />
            <path d="M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4" />
          </svg>
        </button>
      </div>

      {rejected ? (
        <div className="lunac-url-preview__notice" data-testid="url-preview-rejected" role="status">
          {rejected}
        </div>
      ) : null}

      <div className="lunac-url-preview__body">
        {!safe ? (
          <div className="lunac-url-preview__notice" data-testid="url-preview-blocked" role="status">
            这个地址不是 http(s) 网页，已拒绝加载
          </div>
        ) : shown ? (
          <div
            className="lunac-url-preview__stage"
            data-testid="url-preview-stage"
            style={{
              position: "relative",
              display: "flex",
              flex: "1 1 auto",
              minHeight: 0,
              alignSelf: "stretch",
            }}
          >
            <Webview
              ref={viewRef}
              className="lunac-url-preview__webview"
              src={shown}
              partition="persist:lunac-url-preview"
            />
            {commentMode ? (
              <RegionCommentOverlay
                data-testid="url-comment-overlay"
                hint="拖拽框选网页区域以添加批注"
                markers={pageComments.map(({ comment, index }) => ({
                  id: comment.id,
                  index,
                  normRect: comment.normRect,
                  text: comment.text,
                  focused: focusedCommentId === comment.id,
                }))}
                onCreate={handleCreateComment}
                onEdit={(id, text) => updateComment(id, { text })}
                onRemove={(id) => removeComment(id)}
                onSelectMarker={(id) => focusComment(id)}
              />
            ) : null}
          </div>
        ) : (
          <div className="lunac-url-preview__notice" data-testid="url-preview-fallback">
            <span>当前环境无法内嵌网页，可在系统浏览器打开。</span>
            <button
              type="button"
              className="lunac-url-preview__action"
              onClick={() => openUrlInSystemBrowser(live)}
            >
              在系统浏览器打开
            </button>
          </div>
        )}
      </div>
    </section>
  );
}
