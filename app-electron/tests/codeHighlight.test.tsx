// @vitest-environment jsdom
import { describe, expect, it } from "vitest";

import {
  formatActionIntent,
  parseNumberedCodeLines,
  tokenizeCodeLine,
} from "../src/renderer/windows/chat/stream/codeHighlight";

describe("parseNumberedCodeLines", () => {
  it("splits a tab gutter from a Read payload", () => {
    const rows = parseNumberedCodeLines("318\tconst x = 1;\n319\t// 中文注释");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toEqual({ lineNo: "318", text: "const x = 1;" });
    expect(rows[1]).toEqual({ lineNo: "319", text: "// 中文注释" });
  });

  it("splits a colon gutter and keeps CJK content intact", () => {
    const rows = parseNumberedCodeLines("1460: 请把这段中文原样保留\n1461: done");
    expect(rows[0]).toEqual({ lineNo: "1460", text: "请把这段中文原样保留" });
    expect(rows[1]).toEqual({ lineNo: "1461", text: "done" });
  });

  it("leaves plain command output untouched", () => {
    const rows = parseNumberedCodeLines("npm test\nPASS 42 tests");
    expect(rows).toEqual([
      { lineNo: null, text: "npm test" },
      { lineNo: null, text: "PASS 42 tests" },
    ]);
  });

  it("does not mistake a lone timestamp for a gutter", () => {
    const rows = parseNumberedCodeLines("12: 启动完成\nafter");
    expect(rows[0].lineNo).toBeNull();
    expect(rows[0].text).toBe("12: 启动完成");
  });
});

describe("tokenizeCodeLine", () => {
  it("marks keywords, functions, variables and numbers in TypeScript", () => {
    const tokens = tokenizeCodeLine("const readFile = (path: string) => 42;", "ts");
    const byText = (text: string) => tokens.filter((token) => token.text === text).map((t) => t.kind);
    expect(byText("const")).toContain("keyword");
    expect(byText("readFile")).toContain("variable");
    expect(byText("42")).toContain("number");
  });

  it("marks a call name as a function and a named type as a type", () => {
    const tokens = tokenizeCodeLine('await loadConfig("a.json")', "ts");
    expect(tokens.find((token) => token.text === "await")?.kind).toBe("keyword");
    expect(tokens.find((token) => token.text === "loadConfig")?.kind).toBe("function");
    expect(tokens.find((token) => token.text === '"a.json"')?.kind).toBe("string");
  });

  it("treats a word after `class`/`let` as a type reference", () => {
    const tokens = tokenizeCodeLine("interface PetWindow {}", "ts");
    expect(tokens.find((token) => token.text === "interface")?.kind).toBe("keyword");
    expect(tokens.find((token) => token.text === "PetWindow")?.kind).toBe("type");
  });

  it("keeps Chinese comments and strings byte-for-byte", () => {
    const tokens = tokenizeCodeLine('// 中文注释：读取 petWindow.ts', "ts");
    expect(tokens).toHaveLength(1);
    expect(tokens[0]).toEqual({ kind: "comment", text: "// 中文注释：读取 petWindow.ts" });

    const stringTokens = tokenizeCodeLine('const s = "中文测试";', "ts");
    expect(stringTokens.find((token) => token.kind === "string")?.text).toBe('"中文测试"');
    expect(stringTokens.map((token) => token.text).join("")).toBe('const s = "中文测试";');
  });

  it("supports Python, Rust, PowerShell and shell comments", () => {
    expect(tokenizeCodeLine("def main():", "py").find((t) => t.text === "def")?.kind).toBe("keyword");
    expect(tokenizeCodeLine("fn run() {}", "rs").find((t) => t.text === "fn")?.kind).toBe("keyword");
    expect(
      tokenizeCodeLine("# 检查日志", "powershell").every((token) => token.kind === "comment"),
    ).toBe(true);
    expect(tokenizeCodeLine("# note", "bash")).toEqual([{ kind: "comment", text: "# note" }]);
  });

  it("never splits a surrogate pair apart", () => {
    const tokens = tokenizeCodeLine('const e = "😀";', "ts");
    expect(tokens.map((token) => token.text).join("")).toBe('const e = "😀";');
  });

  it("round-trips every line back to its source text", () => {
    const sample = [
      'const a = 1; // 说明',
      '{"path": "C:\\\\work\\\\a.ts", "ok": true}',
      "impl Display for Pet { fn fmt(&self) {} }",
      "Get-Content -Path d:\\cc\\lunac-master\\a.ps1",
    ];
    for (const line of sample) {
      expect(tokenizeCodeLine(line, "ts").map((token) => token.text).join("")).toBe(line);
    }
  });
});

describe("formatActionIntent", () => {
  it("reads a file with a line range", () => {
    expect(formatActionIntent({ kind: "analyze", tool: "Read", target: "petWindow.ts:300-509" })).toBe(
      "读取 petWindow.ts · 第 300–509 行",
    );
  });

  it("reads a single line without a range", () => {
    expect(formatActionIntent({ kind: "analyze", tool: "Read", target: "src/app.ts:37" })).toBe(
      "读取 app.ts · 第 37 行",
    );
  });

  it("describes commands and searches as intents", () => {
    expect(formatActionIntent({ kind: "run", tool: "PowerShell", target: "检查日志" })).toBe(
      "执行命令 · 检查日志",
    );
    expect(formatActionIntent({ tool: "Grep", target: "formatActionIntent" })).toBe(
      "搜索代码 · formatActionIntent",
    );
  });

  it("prefers an explicit summary when provided", () => {
    expect(formatActionIntent({ tool: "Read", target: "a.ts", summary: "读取 a.ts" })).toBe(
      "读取 a.ts",
    );
  });
});
