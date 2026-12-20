/**
 * P1.1: 唯一出口 —— 把 `http:` / `https:` 链接交给系统默认浏览器。
 *
 * 渲染层自己 `window.open()` 会被主进程的 `setWindowOpenHandler` 一律拒绝，
 * 所以这里走 preload 暴露的 `window.lunac.openExternalUrl`（主进程校验协议后
 * 调 `shell.openExternal`）。非安全协议在这里就被挡住，绝不外发。
 */

interface ExternalBrowserHost {
  openExternalUrl?: (url: string) => Promise<boolean>;
}

/** 只有 http / https 允许外发；`file:` / `javascript:` / `data:` 一律拒绝。 */
export function isExternalBrowserUrl(raw: string): boolean {
  try {
    const parsed = new URL((raw ?? "").trim());
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch {
    return false;
  }
}

export function openUrlInSystemBrowser(url: string): void {
  const value = (url ?? "").trim();
  if (!isExternalBrowserUrl(value) || typeof window === "undefined") {
    return;
  }
  const host = (window as unknown as { lunac?: ExternalBrowserHost }).lunac;
  void host?.openExternalUrl?.(value)?.catch?.(() => {});
}
