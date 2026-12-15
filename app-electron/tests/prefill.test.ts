import { describe, expect, it } from "vitest";

import {
  normalizeChatPrefill,
  normalizeToolboxPrefill,
} from "../src/main/prefill";

describe("跨窗口预填载荷（模块 5）", () => {
  it("keeps the trimmed text and drops empty file entries", () => {
    expect(normalizeChatPrefill({ text: " 帮我看下这个 ", files: ["", " D:/a.png ", 3] })).toEqual({
      text: " 帮我看下这个 ",
      files: ["D:/a.png"],
    });
  });

  it("returns null for an empty payload so nothing is queued", () => {
    expect(normalizeChatPrefill({ text: "   ", files: [] })).toBeNull();
    expect(normalizeChatPrefill(null)).toBeNull();
    expect(normalizeChatPrefill("nope")).toBeNull();
  });

  it("accepts an attachment-only payload", () => {
    const payload = normalizeChatPrefill({ text: "", files: ["D:/pics/a.jpg"] });
    expect(payload?.files).toEqual(["D:/pics/a.jpg"]);
  });

  it("normalizes the toolbox payload with the ocr tab as the default", () => {
    expect(normalizeToolboxPrefill({ query: "合同", files: ["D:/a.pdf"] })).toEqual({
      tab: "ocr",
      query: "合同",
      files: ["D:/a.pdf"],
    });
    expect(normalizeToolboxPrefill({ tab: "convert", files: ["D:/a.docx"] })).toEqual({
      tab: "convert",
      query: "",
      files: ["D:/a.docx"],
    });
    expect(normalizeToolboxPrefill({ tab: "convert", query: "  ", files: [] })).toBeNull();
  });
});
