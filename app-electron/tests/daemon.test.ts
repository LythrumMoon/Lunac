import { describe, expect, it } from "vitest";

import { healthUrl, parseHandshake } from "../src/main/daemon";

describe("daemon handshake", () => {
  it("parses the single JSON handshake line", () => {
    const handshake = parseHandshake('{"port":53421,"token":"0123456789abcdef","pid":4242}');
    expect(handshake.port).toBe(53421);
    expect(handshake.token).toBe("0123456789abcdef");
    expect(handshake.pid).toBe(4242);
    expect(healthUrl(handshake)).toBe("http://127.0.0.1:53421/health");
  });

  it("rejects malformed or incomplete handshakes", () => {
    expect(() => parseHandshake("not json")).toThrow();
    expect(() => parseHandshake('{"port":0,"token":"0123456789abcdef","pid":1}')).toThrow();
    expect(() => parseHandshake('{"port":1234,"token":"short","pid":1}')).toThrow();
    expect(() => parseHandshake('{"port":1234,"token":"0123456789abcdef"}')).toThrow();
  });
});
