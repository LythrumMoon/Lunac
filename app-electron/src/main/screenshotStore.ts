/**
 * 截屏 PNG 落盘（Batch 8 / Shot-1）。
 *
 * 标注合成的画布在渲染层是 data URL，写回磁盘必须过主进程：这里把 PNG 字节写到
 * 用户配置的目录（默认 `<data root>/ModuleData/screenshot/`），文件名带时间戳，
 * 撞名时追加序号。任何失败都返回一句人话，绝不抛到界面上。
 */

import fs from "node:fs";
import path from "node:path";

/** 默认目录（相对数据根，符合 6+1 规范路径 state/apps/screenshot）。 */
export const SCREENSHOT_DIR = path.join("state", "apps", "screenshot");

/** 单张截屏 PNG 的体量上限；超过就拒绝写入而不是塞满磁盘。 */
export const MAX_SCREENSHOT_BYTES = 64 * 1024 * 1024;

/** 目录归一化：绝对路径照用，相对路径挂到数据根下，空串回默认目录。 */
export function resolveScreenshotDir(root: string, dir?: string): string {
  const raw = (dir ?? "").trim();
  if (!raw) {
    return path.join(root, SCREENSHOT_DIR);
  }
  const resolved = path.isAbsolute(raw) ? raw : path.join(root, raw);
  // 盘符根 / 文件系统根不接受：那是误传，不能往根目录写字。
  const parsed = path.parse(resolved);
  return resolved === parsed.root ? path.join(root, SCREENSHOT_DIR) : resolved;
}

/** data URL / 裸 base64 → PNG 字节；坏包返回 `null`。 */
export function decodePngPayload(data: string): Buffer | null {
  const raw = (data ?? "").trim();
  if (!raw) {
    return null;
  }
  let body = raw;
  if (raw.startsWith("data:")) {
    const comma = raw.indexOf(",");
    if (comma < 0 || !raw.slice(0, comma).toLowerCase().includes(";base64")) {
      return null;
    }
    body = raw.slice(comma + 1);
  }
  if (!body) {
    return null;
  }
  let bytes: Buffer;
  try {
    bytes = Buffer.from(body, "base64");
  } catch {
    return null;
  }
  if (bytes.length === 0 || bytes.length > MAX_SCREENSHOT_BYTES) {
    return null;
  }
  return bytes;
}

/** 时间戳文件名：`shot-YYYYMMDD-HHMMSS.png`。 */
export function screenshotFileName(now: Date = new Date()): string {
  const stamp = [
    now.getFullYear(),
    String(now.getMonth() + 1).padStart(2, "0"),
    String(now.getDate()).padStart(2, "0"),
  ].join("");
  const time = [
    String(now.getHours()).padStart(2, "0"),
    String(now.getMinutes()).padStart(2, "0"),
    String(now.getSeconds()).padStart(2, "0"),
  ].join("");
  return `shot-${stamp}-${time}.png`;
}

export interface ScreenshotSaveResult {
  ok: boolean;
  path?: string;
  error?: string;
}

/**
 * Write one processed screenshot into `dir` and return its absolute path.
 * Collisions get a `-2`, `-3`, … suffix instead of overwriting an older shot.
 */
export function saveScreenshot(
  root: string,
  data: string,
  dir?: string,
  now: Date = new Date(),
): ScreenshotSaveResult {
  const bytes = decodePngPayload(data);
  if (!bytes) {
    return { ok: false, error: "截屏数据无效，没能保存" };
  }
  const target = resolveScreenshotDir(root, dir);
  try {
    fs.mkdirSync(target, { recursive: true });
  } catch {
    return { ok: false, error: "保存目录不可写；请在截屏页换一个目录" };
  }
  const base = screenshotFileName(now);
  const stem = base.replace(/\.png$/, "");
  let destination = path.join(target, base);
  for (let index = 2; index < 1000 && fs.existsSync(destination); index += 1) {
    destination = path.join(target, `${stem}-${index}.png`);
  }
  try {
    const tmp = `${destination}.tmp`;
    fs.writeFileSync(tmp, bytes);
    fs.renameSync(tmp, destination);
  } catch {
    return { ok: false, error: "写入失败；请检查保存目录是否存在且可写" };
  }
  return { ok: true, path: destination };
}
