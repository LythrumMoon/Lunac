import { describe, expect, it } from "vitest";

import {
  classifyChatError,
  isFatalChatError,
  isFatalChatErrorCategory,
} from "../src/renderer/windows/chat/errorClassification";

describe("classifyChatError", () => {
  it("classifies network / DNS failures first", () => {
    const error = classifyChatError("getaddrinfo ENOTFOUND api.example.com (DNS lookup failed)");
    expect(error.category).toBe("network");
    expect(error.title).toBe("网络/DNS 连接异常");
    expect(error.explanation).toContain("网络");
    expect(error.suggestion).toContain("代理");
    expect(error.technical).toContain("ENOTFOUND");
  });

  it("classifies auth, quota and rate limits together", () => {
    for (const raw of [
      "HTTP 401 Unauthorized: invalid api key",
      "HTTP 403 forbidden",
      "HTTP 429 rate limit exceeded",
      "quota exhausted",
    ]) {
      expect(classifyChatError(raw).category).toBe("model");
    }
  });

  it("classifies tool, permission and path failures", () => {
    const error = classifyChatError("Bash failed: exit code 1, permission denied (EACCES)");
    expect(error.category).toBe("tool");
    expect(error.title).toBe("工具执行/权限/路径异常");
    expect(error.technical).toContain("EACCES");
    expect(isFatalChatError(error)).toBe(false);
  });

  it("only treats system-level failures as fatal retry-card errors", () => {
    for (const raw of [
      "getaddrinfo ENOTFOUND api.example.com",
      "HTTP 429 rate limit exceeded",
      "agent process exited unexpectedly (crash)",
    ]) {
      const error = classifyChatError(raw);
      expect(isFatalChatError(error)).toBe(true);
      expect(isFatalChatErrorCategory(error.category)).toBe(true);
    }
    expect(classifyChatError("agent process crashed: panic").category).toBe("process");
    expect(isFatalChatError(classifyChatError("Bash failed: exit code 1"))).toBe(false);
  });

  it("falls back to a neutral card without losing the raw text", () => {
    const error = classifyChatError("something odd happened");
    expect(error.category).toBe("unknown");
    expect(error.title).toBe("请求未完成");
    expect(error.technical).toBe("something odd happened");
  });
});
