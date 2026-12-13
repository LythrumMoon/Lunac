// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  DaemonBridgeError,
  daemonGetJson,
  daemonPostJson,
  loadDaemonPickerEntries,
} from "../src/renderer/api/daemonBridge";

type FetchMock = ReturnType<typeof vi.fn>;

function setLunac(value: unknown): void {
  (window as unknown as { lunac?: unknown }).lunac = value;
}

function response(body: unknown, init: { status?: number } = {}): Response {
  const status = init.status ?? 200;
  return {
    ok: status >= 200 && status < 300,
    status,
    text: async () => (body === undefined ? "" : JSON.stringify(body)),
  } as unknown as Response;
}

function installFetch(mock: FetchMock): void {
  vi.stubGlobal("fetch", mock);
}

afterEach(() => {
  delete (window as unknown as { lunac?: unknown }).lunac;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("daemonBridge in packaged Electron (getDaemon only)", () => {
  const handshake = { port: 41890, token: "tok-abc", pid: 4242 };

  it("GETs the loopback daemon with the Bearer token", async () => {
    setLunac({ getDaemon: vi.fn().mockResolvedValue(handshake) });
    const fetchMock = vi.fn().mockResolvedValue(response({ ok: true, entries: [] }));
    installFetch(fetchMock);

    await daemonGetJson("/api/core/fs/list?path=D%3A%5C");

    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, init] = fetchMock.mock.calls[0] as [string, { headers: Record<string, string> }];
    expect(url).toBe("http://127.0.0.1:41890/api/core/fs/list?path=D%3A%5C");
    expect(init.headers.Authorization).toBe("Bearer tok-abc");
    expect(init.headers.Accept).toBe("application/json");
  });

  it("POSTs to the loopback daemon with the Bearer token and JSON body", async () => {
    setLunac({ getDaemon: vi.fn().mockResolvedValue(handshake) });
    const fetchMock = vi.fn().mockResolvedValue(response({ ok: true }));
    installFetch(fetchMock);

    await daemonPostJson("/api/music/library", { roots: ["D:\\music"] });

    const [url, init] = fetchMock.mock.calls[0] as [
      string,
      { method: string; headers: Record<string, string>; body: string },
    ];
    expect(url).toBe("http://127.0.0.1:41890/api/music/library");
    expect(init.method).toBe("POST");
    expect(init.headers.Authorization).toBe("Bearer tok-abc");
    expect(init.headers["Content-Type"]).toBe("application/json");
    expect(JSON.parse(init.body)).toEqual({ roots: ["D:\\music"] });
  });

  it("prefers the handshake url when the daemon reports one", async () => {
    setLunac({
      getDaemon: vi.fn().mockResolvedValue({ ...handshake, url: "http://127.0.0.1:5000/" }),
    });
    const fetchMock = vi.fn().mockResolvedValue(response({ ok: true }));
    installFetch(fetchMock);

    await daemonGetJson("/api/tools/memo");

    expect((fetchMock.mock.calls[0] as [string])[0]).toBe("http://127.0.0.1:5000/api/tools/memo");
  });
});

describe("daemonBridge error handling", () => {
  it("preserves PERMISSION_DENIED with HTTP 403 for FilePickerModal", async () => {
    setLunac({ getDaemon: vi.fn().mockResolvedValue({ port: 1, token: "t", pid: 1 }) });
    installFetch(
      vi.fn().mockResolvedValue(
        response({ ok: false, error: "拒绝访问", code: "PERMISSION_DENIED" }, { status: 403 }),
      ),
    );

    const failure = await loadDaemonPickerEntries("C:\\System Volume Information").catch(
      (cause: unknown) => cause,
    );

    expect(failure).toBeInstanceOf(DaemonBridgeError);
    expect((failure as DaemonBridgeError).status).toBe(403);
    expect((failure as DaemonBridgeError).code).toBe("PERMISSION_DENIED");
    expect((failure as DaemonBridgeError).message).toBe("拒绝访问");
  });
});

describe("daemonBridge with an injected client (test mocks)", () => {
  it("delegates to window.lunac.getJson / postJson without fetching", async () => {
    const getJson = vi.fn().mockResolvedValue({ ok: true, entries: [] });
    const postJson = vi.fn().mockResolvedValue({ ok: true });
    setLunac({ getJson, postJson });
    const fetchMock = vi.fn();
    installFetch(fetchMock);

    await expect(daemonGetJson("/api/core/fs/list?path=x")).resolves.toEqual({
      ok: true,
      entries: [],
    });
    await expect(daemonPostJson("/api/pet/config", { clickThrough: true })).resolves.toEqual({
      ok: true,
    });

    expect(getJson).toHaveBeenCalledWith("/api/core/fs/list?path=x");
    expect(postJson).toHaveBeenCalledWith("/api/pet/config", { clickThrough: true });
    expect(fetchMock).not.toHaveBeenCalled();
  });
});

describe("daemonBridge without Electron preload", () => {
  it("falls back to a plain relative fetch", async () => {
    delete (window as unknown as { lunac?: unknown }).lunac;
    const fetchMock = vi.fn().mockResolvedValue(response({ ok: true }));
    installFetch(fetchMock);

    await daemonGetJson("/api/tools/memo");

    const [url, init] = fetchMock.mock.calls[0] as [string, { headers: Record<string, string> }];
    expect(url).toBe("/api/tools/memo");
    expect(init.headers.Authorization).toBeUndefined();
  });
});
