import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import { FILE_TEXT_LIMIT_BYTES, readFileTextSync } from "../src/main/filePreview";

const root = mkdtempSync(join(tmpdir(), "lunac-filetext-"));

afterAll(() => rmSync(root, { recursive: true, force: true }));

function sample(name: string, body: string | Buffer): string {
  const path = join(root, name);
  writeFileSync(path, body);
  return path;
}

describe("readFileTextSync", () => {
  it("reads the whole text body and strips a UTF-8 BOM", () => {
    const path = sample("a.ts", "\uFEFFexport const a = 1;\n");
    const result = readFileTextSync(path);
    expect(result.kind).toBe("text");
    expect(result.content).toBe("export const a = 1;\n");
    expect(result.truncated).toBe(false);
    expect(result.size).toBe(Buffer.byteLength("\uFEFFexport const a = 1;\n", "utf8"));
  });

  it("truncates at the ceiling and says so", () => {
    const path = sample("big.log", "x".repeat(2048));
    const result = readFileTextSync(path, 1024);
    expect(result.kind).toBe("text");
    expect(result.content).toHaveLength(1024);
    expect(result.truncated).toBe(true);
  });

  it("reports a NUL byte as binary instead of dumping noise", () => {
    const path = sample("a.bin", Buffer.from([0x4d, 0x5a, 0x00, 0x01, 0x02]));
    const result = readFileTextSync(path);
    expect(result.kind).toBe("binary");
    expect(result.content).toContain("二进制文件");
  });

  it("reports a missing path and a directory", () => {
    expect(readFileTextSync(join(root, "nope.txt")).kind).toBe("missing");
    expect(readFileTextSync(root).kind).toBe("directory");
    expect(readFileTextSync("").kind).toBe("missing");
  });

  it("defaults to a 1 MB ceiling", () => {
    expect(FILE_TEXT_LIMIT_BYTES).toBe(1024 * 1024);
  });
});
