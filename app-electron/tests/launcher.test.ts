import { describe, expect, it } from "vitest";

import {
  buildLauncherResults,
  evaluateCalculator,
} from "../src/renderer/windows/launcher/LauncherWindow";
import {
  buildEmptyQueryResults,
  filterLauncherResults,
  moveSelection,
  pageMove,
  sortByMru,
  type LauncherResult,
} from "../src/renderer/windows/launcher/ResultList";
import { pinyinFuzzyMatch, pinyinTokens } from "../src/renderer/windows/launcher/pinyin";

const results: LauncherResult[] = [
  { id: "app", kind: "app", title: "Visual Studio Code", subtitle: "编辑器", score: 5 },
  { id: "file", kind: "file", title: "notes.md", path: "D:/docs/notes.md", score: 2 },
  { id: "clip", kind: "clipboard", title: "copy text", subtitle: "clipboard" },
  { id: "plugin", kind: "plugin", title: "OCR", subtitle: "plugin" },
];

describe("evaluateCalculator", () => {
  it("evaluates precedence and parentheses", () => {
    expect(evaluateCalculator("2+3*4")).toBe("14");
    expect(evaluateCalculator("(2+3)*4")).toBe("20");
    expect(evaluateCalculator("10 / 4")).toBe("2.5");
    expect(evaluateCalculator("-2 + 5")).toBe("3");
  });

  it("rejects non-arithmetic and invalid expressions", () => {
    expect(evaluateCalculator("hello")).toBeNull();
    expect(evaluateCalculator("1+")).toBeNull();
    expect(evaluateCalculator("1/0")).toBeNull();
    expect(evaluateCalculator("42")).toBeNull();
    expect(evaluateCalculator("alert(1)")).toBeNull();
  });
});

describe("launcher ordering", () => {
  it("orders MRU ids first, then score/title", () => {
    expect(sortByMru(results, ["plugin", "app"]).map((result) => result.id)).toEqual([
      "plugin",
      "app",
      "file",
      "clip",
    ]);
  });

  it("filters by title, subtitle, path and keywords", () => {
    expect(filterLauncherResults(results, "notes").map((result) => result.id)).toEqual(["file"]);
    expect(filterLauncherResults(results, "clipboard").map((result) => result.id)).toEqual([
      "clip",
    ]);
    expect(filterLauncherResults(results, "ocr").map((result) => result.id)).toEqual(["plugin"]);
  });

  it("prepends an inline calculator result", () => {
    const built = buildLauncherResults(results, "2+3*4", []);
    expect(built[0].kind).toBe("calculator");
    expect(built[0].title).toBe("2+3*4 = 14");
  });

  it("wraps single-step selection moves and clamps pages", () => {
    expect(moveSelection(0, 1, 4)).toBe(1);
    expect(moveSelection(3, 1, 4)).toBe(0);
    expect(moveSelection(0, -1, 4)).toBe(3);
    expect(moveSelection(0, 1, 0)).toBe(-1);
    expect(pageMove(0, 1, 10, 5)).toBe(5);
    expect(pageMove(8, 1, 10, 5)).toBe(9);
  });
});

describe("pinyin matching", () => {
  it("builds full pinyin and initials", () => {
    expect(pinyinTokens("助手")[0]).toBe("zhushou");
    expect(pinyinTokens("助手")[1]).toBe("zs");
    expect(pinyinTokens("网易云音乐")[1].startsWith("wyy")).toBe(true);
  });

  it("matches full pinyin, initials and skipped syllables", () => {
    expect(pinyinFuzzyMatch("助手", "zs")).toBe(true);
    expect(pinyinFuzzyMatch("助手", "zhush")).toBe(true);
    expect(pinyinFuzzyMatch("快捷启动", "kjd")).toBe(true);
    expect(pinyinFuzzyMatch("设置", "sz")).toBe(true);
    expect(pinyinFuzzyMatch("音乐", "wx")).toBe(false);
  });

  it("filters launcher rows by pinyin", () => {
    const rows: LauncherResult[] = [
      { id: "ai", kind: "plugin", title: "AI 助手" },
      { id: "music", kind: "app", title: "网易云音乐" },
      { id: "pet", kind: "plugin", title: "桌面宠物", keywords: ["dp"] },
    ];
    expect(filterLauncherResults(rows, "zs").map((row) => row.id)).toEqual(["ai"]);
    expect(filterLauncherResults(rows, "wyy").map((row) => row.id)).toEqual(["music"]);
    expect(filterLauncherResults(rows, "dp").map((row) => row.id)).toEqual(["pet"]);
  });
});

describe("empty query layout", () => {
  it("puts recent opened items first and always ends with AI + web", () => {
    const builtins: LauncherResult[] = [
      { id: "plugin:chat", kind: "plugin", title: "AI 助手" },
      { id: "plugin:music", kind: "plugin", title: "音乐" },
    ];
    const known: LauncherResult[] = [
      { id: "sys:set.sound", kind: "action", title: "声音", path: "ms-settings:sound" },
      { id: "app:C:/apps/Code.exe", kind: "app", title: "Code", path: "C:/apps/Code.exe" },
    ];
    const rows = buildEmptyQueryResults(
      [
        "app:C:/apps/Code.exe",
        "plugin:music",
        "setting:ms-settings:sound",
      ],
      known,
      builtins,
    );
    expect(rows.map((row) => row.title)).toEqual([
      "Code",
      "音乐",
      "声音",
      "AI 助手",
      "网页搜索",
    ]);
    expect(rows[rows.length - 2].id).toBe("plugin:chat");
    expect(rows[rows.length - 1].id).toBe("fixed:web-search");
  });

  it("never fills the top four with untouched system settings", () => {
    const known: LauncherResult[] = [
      { id: "sys:set.bluetooth", kind: "action", title: "蓝牙", path: "ms-settings:bluetooth" },
      { id: "app:C:/apps/A.exe", kind: "app", title: "A", path: "C:/apps/A.exe" },
    ];
    const rows = buildEmptyQueryResults([], known, []);
    expect(rows.map((row) => row.title)).not.toContain("蓝牙");
    expect(rows[0].title).toBe("A");
  });

  it("keeps the empty-query layout stable through the MRU re-sort", () => {
    const known: LauncherResult[] = [
      { id: "app:C:/apps/A.exe", kind: "app", title: "A", path: "C:/apps/A.exe" },
      { id: "app:C:/apps/B.exe", kind: "app", title: "B", path: "C:/apps/B.exe" },
    ];
    const rows = buildEmptyQueryResults(["app:C:/apps/A.exe"], known, []);
    expect(filterLauncherResults(rows, "", ["app:C:/apps/A.exe"]).map((row) => row.title)).toEqual(
      rows.map((row) => row.title),
    );
  });
});
