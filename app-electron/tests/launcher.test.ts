import { describe, expect, it } from "vitest";

import {
  buildLauncherResults,
  evaluateCalculator,
} from "../src/renderer/windows/launcher/LauncherWindow";
import {
  filterLauncherResults,
  moveSelection,
  pageMove,
  sortByMru,
  type LauncherResult,
} from "../src/renderer/windows/launcher/ResultList";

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

  it("clamps selection moves and pages", () => {
    expect(moveSelection(0, 1, 4)).toBe(1);
    expect(moveSelection(3, 1, 4)).toBe(3);
    expect(moveSelection(0, -1, 4)).toBe(0);
    expect(moveSelection(0, 1, 0)).toBe(-1);
    expect(pageMove(0, 1, 10, 5)).toBe(5);
    expect(pageMove(8, 1, 10, 5)).toBe(9);
  });
});
