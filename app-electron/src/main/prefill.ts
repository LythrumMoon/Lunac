/**
 * 模块 5：跨窗口一次性预填载荷。
 *
 * Launcher 与 Chat / Toolbox 是各自独立的 Electron BrowserWindow，渲染层的
 * `window.dispatchEvent(new CustomEvent(...))` 跨不了窗口，只能经主进程直传：
 * 目标窗口已就绪时立即 `webContents.send`，冷启动时留在暂存区由目标窗口挂载后
 * 拉取消费一次。
 *
 * 这里的纯函数只做校验与归一化，不碰 Electron 对象，便于单测覆盖。
 */

export interface ChatPrefillPayload {
  text: string;
  files: string[];
}

export interface ToolboxPrefillPayload {
  tab: string;
  query: string;
  files: string[];
}

function prefillFileList(raw: unknown): string[] {
  return Array.isArray(raw)
    ? raw
        .map((entry) => (typeof entry === "string" ? entry.trim() : ""))
        .filter((entry) => entry.length > 0)
    : [];
}

/** 校验并归一化 AI 预填载荷；空载荷返回 `null`（不投递）。 */
export function normalizeChatPrefill(raw: unknown): ChatPrefillPayload | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const record = raw as Record<string, unknown>;
  const text = typeof record.text === "string" ? record.text : "";
  const files = prefillFileList(record.files);
  if (!text.trim() && files.length === 0) {
    return null;
  }
  return { text, files };
}

/** 工具箱（OCR / 格式转换）的同款一次性载荷。 */
export function normalizeToolboxPrefill(raw: unknown): ToolboxPrefillPayload | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const record = raw as Record<string, unknown>;
  const tab =
    typeof record.tab === "string" && record.tab.trim() ? record.tab.trim() : "ocr";
  const query = typeof record.query === "string" ? record.query : "";
  const files = prefillFileList(record.files);
  if (!query.trim() && files.length === 0) {
    return null;
  }
  return { tab, query, files };
}
