/**
 * Desktop Context Chips: one-click `@` chips sitting in the top-left strip of
 * the AI composer (`@剪贴板` / `@最近下载` / `@正在播放`), turning Lunac's
 * desktop ecosystem into zero-friction prompt context.
 *
 * Strictly linear SVG icons, zero Emoji, zero background polling (only queries
 * on explicit click).
 */

import { useCallback, useRef, useState } from "react";

export interface DesktopContextChipsProps {
  /** Append a context snippet into the composer text. */
  onInsertContext: (snippet: string) => void;
  /** Optional: attach a local file path directly (e.g. latest download). */
  onAttachFile?: (filePath: string) => void;
  /** Compact mode hides labels on ultra-narrow side chat. */
  compact?: boolean;
}

async function fetchDaemonJson<T>(path: string): Promise<T | null> {
  try {
    const handshake = await window.lunac?.getDaemon?.();
    if (!handshake || !handshake.port) {
      return null;
    }
    const controller = new AbortController();
    const timer = window.setTimeout(() => controller.abort(), 2500);
    try {
      const response = await fetch(`http://127.0.0.1:${handshake.port}${path}`, {
        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
        signal: controller.signal,
      });
      if (!response.ok) {
        return null;
      }
      return (await response.json()) as T;
    } finally {
      window.clearTimeout(timer);
    }
  } catch {
    return null;
  }
}

export function DesktopContextChips({
  onInsertContext,
  onAttachFile,
  compact = false,
}: DesktopContextChipsProps) {
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const timerRef = useRef<number | null>(null);

  const flash = useCallback((message: string) => {
    setNotice(message);
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
    }
    timerRef.current = window.setTimeout(() => {
      setNotice("");
      timerRef.current = null;
    }, 2200);
  }, []);

  const injectClipboard = useCallback(async () => {
    setBusy("clipboard");
    try {
      let text = "";
      try {
        text = (await navigator.clipboard?.readText?.())?.trim() ?? "";
      } catch {
        // Fallback to daemon clipboard endpoint when DOM clipboard is blocked.
      }
      if (!text) {
        const daemonClip = await fetchDaemonJson<{ text?: string; files?: string[] }>(
          "/api/core/clipboard",
        );
        if (daemonClip?.files && daemonClip.files.length > 0 && onAttachFile) {
          onAttachFile(daemonClip.files[0]);
          flash("已附加剪贴板文件");
          return;
        }
        text = (daemonClip?.text ?? "").trim();
      }
      if (!text) {
        flash("剪贴板为空");
        return;
      }
      const trimmed = text.length > 600 ? `${text.slice(0, 600)}…` : text;
      onInsertContext(`\n[剪贴板内容]\n${trimmed}\n`);
      flash("已注入剪贴板");
    } finally {
      setBusy(null);
    }
  }, [flash, onAttachFile, onInsertContext]);

  const injectLatestDownload = useCallback(async () => {
    setBusy("download");
    try {
      const list = (await window.lunac?.downloads?.list?.()) ?? [];
      const latest = list.find((item) => item.savePath) ?? list[0];
      if (!latest) {
        flash("暂无下载记录");
        return;
      }
      if (latest.savePath && onAttachFile) {
        onAttachFile(latest.savePath);
        flash(`已附加 ${latest.filename}`);
        return;
      }
      const target = latest.savePath || latest.filename || latest.url;
      onInsertContext(`\n[最近下载] ${latest.filename} (${target})\n`);
      flash("已注入最近下载");
    } finally {
      setBusy(null);
    }
  }, [flash, onAttachFile, onInsertContext]);

  const injectActiveWindow = useCallback(async () => {
    setBusy("window");
    try {
      const cap = await fetchDaemonJson<{
        ok?: boolean;
        path?: string;
        title?: string;
        app?: string;
        visionConfigured?: boolean;
      }>("/api/screenshot/active-window");
      if (cap?.path && onAttachFile) {
        onAttachFile(cap.path);
        const label = cap.title || cap.app || "当前活跃窗口";
        onInsertContext(`\n[当前窗口截图] ${label}\n请结合截图内容为我分析：\n`);
        flash(
          cap.visionConfigured === false
            ? "已截取窗口（可在 AI 设置 → 模型路由配置视觉模型）"
            : `已截取 ${label}`,
        );
        return;
      }
      const sessions = await fetchDaemonJson<{ sessions?: Array<{ title?: string; url?: string }> }>(
        "/api/computer-use/sessions",
      );
      const active = sessions?.sessions?.[0];
      if (active) {
        onInsertContext(`\n[当前活跃会话] ${active.title || active.url || "桌面窗口"}\n`);
        flash("已注入当前窗口上下文");
      } else {
        onInsertContext("\n[请查看当前屏幕窗口并结合视觉模型为我分析]\n");
        flash("已插入 @当前窗口 视觉指令");
      }
    } finally {
      setBusy(null);
    }
  }, [flash, onAttachFile, onInsertContext]);

  const injectNowPlaying = useCallback(async () => {
    setBusy("music");
    try {
      const status = await fetchDaemonJson<{
        playing?: boolean;
        track?: { title?: string; artist?: string; album?: string; path?: string };
        title?: string;
        artist?: string;
      }>("/api/music/player-status");
      const title = (status?.track?.title ?? status?.title ?? "").trim();
      const artist = (status?.track?.artist ?? status?.artist ?? "").trim();
      if (!title) {
        flash("当前未在播放音乐");
        return;
      }
      const label = artist ? `${title} - ${artist}` : title;
      onInsertContext(`\n[正在播放] ${label}\n`);
      flash("已注入当前曲目");
    } finally {
      setBusy(null);
    }
  }, [flash, onInsertContext]);

  if (compact) {
    return null;
  }

  return (
    <div className="lunac-desktop-chips" role="group" aria-label="快捷桌面上下文">
      <button
        type="button"
        className="lunac-desktop-chips__btn"
        disabled={busy !== null}
        title="注入系统剪贴板文本或文件"
        onClick={() => void injectClipboard()}
      >
        <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <rect x="8" y="2" width="8" height="4" rx="1" />
          <path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" />
        </svg>
        <span>@剪贴板</span>
      </button>

      <button
        type="button"
        className="lunac-desktop-chips__btn"
        disabled={busy !== null}
        title="注入或附加全局下载中心的最新文件"
        onClick={() => void injectLatestDownload()}
      >
        <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M12 3v12" />
          <path d="M7 10l5 5l5-5" />
          <path d="M5 20h14" />
        </svg>
        <span>@最近下载</span>
      </button>

      <button
        type="button"
        className="lunac-desktop-chips__btn"
        disabled={busy !== null}
        title="截取当前活跃窗口并路由至视觉模型分析（Skydive）"
        onClick={() => void injectActiveWindow()}
      >
        <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <rect x="2" y="3" width="20" height="14" rx="2" />
          <path d="M8 21h8" />
          <path d="M12 17v4" />
        </svg>
        <span>@当前窗口</span>
      </button>

      <button
        type="button"
        className="lunac-desktop-chips__btn"
        disabled={busy !== null}
        title="注入音乐插件当前正在播放的曲目"
        onClick={() => void injectNowPlaying()}
      >
        <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M9 18V5l12-2v13" />
          <circle cx="6" cy="18" r="3" />
          <circle cx="18" cy="16" r="3" />
        </svg>
        <span>@正在播放</span>
      </button>

      {notice ? (
        <span className="lunac-desktop-chips__notice" role="status">
          {notice}
        </span>
      ) : null}
    </div>
  );
}
