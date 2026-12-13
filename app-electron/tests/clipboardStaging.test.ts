import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import {
  MAX_STAGED_IMAGE_BYTES,
  clipboardStagingDir,
  decodeImagePayload,
  extensionForImageMime,
  stageClipboardImage,
} from "../src/main/clipboardStaging";

const roots: string[] = [];

function tempRoot(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lunac-staging-"));
  roots.push(dir);
  return dir;
}

afterEach(() => {
  for (const dir of roots.splice(0)) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

/** Minimal PNG header; only the bytes matter for staging. */
const PNG_BYTES = Buffer.from("89504e470d0a1a0a", "hex");
const PNG_DATA_URL = `data:image/png;base64,${PNG_BYTES.toString("base64")}`;

describe("clipboard staging", () => {
  it("maps known image MIME types and refuses everything else", () => {
    expect(extensionForImageMime("image/png")).toBe("png");
    expect(extensionForImageMime("IMAGE/JPEG")).toBe("jpg");
    expect(extensionForImageMime("image/x-ms-bmp")).toBe("bmp");
    expect(extensionForImageMime("text/plain")).toBe("");
    expect(extensionForImageMime("")).toBe("");
  });

  it("decodes a data URL and a bare base64 body, rejecting broken payloads", () => {
    expect(decodeImagePayload(PNG_DATA_URL)?.toString("hex")).toBe(PNG_BYTES.toString("hex"));
    expect(decodeImagePayload(PNG_BYTES.toString("base64"))?.length).toBe(PNG_BYTES.length);
    expect(decodeImagePayload("")).toBeNull();
    expect(decodeImagePayload("data:image/png,plain-text")).toBeNull();
    expect(decodeImagePayload("data:image/png;base64,")).toBeNull();
  });

  it("stages a pasted screenshot under cache/media/clipboard with its real bytes", () => {
    const root = tempRoot();
    const staged = stageClipboardImage(root, PNG_DATA_URL, "image/png");

    expect(staged).toBeTruthy();
    const absolute = staged as string;
    expect(path.isAbsolute(absolute)).toBe(true);
    expect(path.dirname(absolute)).toBe(clipboardStagingDir(root));
    // The agent's read guard exempts exactly this directory (CMD-119B).
    expect(absolute.replace(/\\/g, "/")).toMatch(/\/cache\/media\/clipboard\/[0-9a-f]{16}\.png$/);
    expect(fs.readFileSync(absolute).toString("hex")).toBe(PNG_BYTES.toString("hex"));
  });

  it("is content addressed: the same paste twice reuses one file", () => {
    const root = tempRoot();
    const first = stageClipboardImage(root, PNG_DATA_URL, "image/png");
    const second = stageClipboardImage(root, PNG_DATA_URL, "image/png");

    expect(second).toBe(first);
    expect(fs.readdirSync(clipboardStagingDir(root))).toHaveLength(1);
  });

  it("ignores non-image clipboard payloads instead of guessing an extension", () => {
    const root = tempRoot();
    expect(stageClipboardImage(root, PNG_DATA_URL, "text/plain")).toBeNull();
    expect(fs.existsSync(clipboardStagingDir(root))).toBe(false);
    expect(MAX_STAGED_IMAGE_BYTES).toBeGreaterThan(1024 * 1024);
  });
});
