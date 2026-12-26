/**
 * One-click multi-format answer export (`.md` / `.html` / Print PDF).
 * Pure browser-side Blob download + clean print-friendly HTML formatting.
 */

export function exportAnswerMarkdown(title: string, question: string, answer: string): void {
  const safeName = (title || "lunac-answer").replace(/[\\/:*?"<>|]/g, "_").slice(0, 48);
  const md = `# ${title || "Lunac AI 回答"}\n\n> 问题：${question || "（无）"}\n\n${answer}\n`;
  triggerBlobDownload(md, `${safeName}.md`, "text/markdown;charset=utf-8");
}

export function exportAnswerHtml(title: string, question: string, answer: string): void {
  const safeName = (title || "lunac-answer").replace(/[\\/:*?"<>|]/g, "_").slice(0, 48);
  const esc = (s: string) =>
    s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  const html = `<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<title>${esc(title || "Lunac AI 回答")}</title>
<style>
  body { font-family: "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif; max-width: 820px; margin: 32px auto; padding: 0 20px; line-height: 1.72; color: #1d2129; }
  h1 { font-size: 20px; border-bottom: 1px solid #e5e6eb; padding-bottom: 10px; }
  blockquote { margin: 14px 0; padding: 10px 14px; background: #f7f8fa; border-left: 3px solid #3370ff; color: #4e5969; }
  pre { white-space: pre-wrap; word-break: break-word; font-family: inherit; font-size: 14.5px; }
</style>
</head>
<body>
  <h1>${esc(title || "Lunac AI 回答")}</h1>
  <blockquote>${esc(question || "")}</blockquote>
  <pre>${esc(answer)}</pre>
</body>
</html>`;
  triggerBlobDownload(html, `${safeName}.html`, "text/html;charset=utf-8");
}

function triggerBlobDownload(content: string, filename: string, mime: string): void {
  try {
    const blob = new Blob([content], { type: mime });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  } catch {
    // Ignore in headless test environments.
  }
}
