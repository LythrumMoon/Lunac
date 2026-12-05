import { describe, expect, it } from "vitest";

import {
  canonicalPath,
  detectPathPlatform,
  displayRelativePath,
  isAbsoluteFilePath,
  isBuildOrCachePath,
} from "../src/renderer/api/canonicalPath";

describe("canonicalPath on Windows", () => {
  it("lowercases and converts every separator to a backslash", () => {
    expect(canonicalPath("C:/Users/Lunac/Src/File.TS")).toBe(
      "c:\\users\\lunac\\src\\file.ts",
    );
    expect(canonicalPath("C:\\Work\\Proj\\")).toBe("c:\\work\\proj");
  });

  it("joins relative paths onto the workspace", () => {
    expect(canonicalPath("src/A.TS", { workspace: "D:/Work/Proj/" })).toBe(
      "d:\\work\\proj\\src\\a.ts",
    );
  });

  it("keeps UNC prefixes and drive roots intact", () => {
    expect(canonicalPath("\\\\Server\\Share\\A.TXT")).toBe(
      "\\\\server\\share\\a.txt",
    );
    expect(canonicalPath("C:\\")).toBe("c:\\");
  });
});

describe("canonicalPath on POSIX", () => {
  it("preserves case and uses forward slashes", () => {
    expect(canonicalPath("/Home/User/File.TXT", { platform: "posix" })).toBe(
      "/Home/User/File.TXT",
    );
    expect(canonicalPath("/Home\\User\\A.TXT", { platform: "posix" })).toBe(
      "/Home/User/A.TXT",
    );
    expect(canonicalPath("/home/user/", { platform: "posix" })).toBe("/home/user");
  });

  it("joins relative paths onto a POSIX workspace", () => {
    expect(
      canonicalPath("src/A.TS", {
        platform: "posix",
        workspace: "/home/user/proj/",
      }),
    ).toBe("/home/user/proj/src/A.TS");
  });
});

describe("path helpers", () => {
  it("detects Windows, POSIX and relative defaults", () => {
    expect(detectPathPlatform("C:\\x")).toBe("win32");
    expect(detectPathPlatform("\\\\server\\share")).toBe("win32");
    expect(detectPathPlatform("/home/x")).toBe("posix");
    expect(detectPathPlatform("src/x")).toBe("win32");
  });

  it("recognises absolute paths", () => {
    expect(isAbsoluteFilePath("C:/x")).toBe(true);
    expect(isAbsoluteFilePath("\\\\server\\share")).toBe(true);
    expect(isAbsoluteFilePath("/x")).toBe(true);
    expect(isAbsoluteFilePath("src/x")).toBe(false);
  });

  it("returns the display path relative to the workspace", () => {
    expect(displayRelativePath("D:/Work/Proj/src/A.TS", "d:\\work\\proj")).toBe(
      "src\\A.TS",
    );
    expect(displayRelativePath("D:/Other/A.TS", "D:/Work/Proj")).toBe(
      "D:/Other/A.TS",
    );
  });

  it("flags build and cache directories", () => {
    expect(isBuildOrCachePath("D:/p/node_modules/x.js")).toBe(true);
    expect(isBuildOrCachePath("D:/p/target/debug/a.exe")).toBe(true);
    expect(isBuildOrCachePath("D:/p/src/a.ts")).toBe(false);
  });
});
