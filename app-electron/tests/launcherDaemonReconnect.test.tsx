// @vitest-environment jsdom
/**
 * 根治回归：运行一段时间后或打开应用后搜索栏搜不到任何应用。
 *
 * 三条不变式：
 * 1. 主进程广播新握手（`lunac:daemon-changed`）后，`useDaemonConnection` 立刻换到新 client；
 * 2. `coreSearch` 失败不再被静默吞掉 —— 自动 `getDaemon()` 核对握手并重试出应用；
 * 3. Launcher 被重新唤出且当前一条应用结果都没有时，自动重拉搜索。
 */
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useDaemonConnection } from "../src/renderer/windows/router/hostShared";
import { LauncherHost } from "../src/renderer/windows/router/LauncherHost";

const OLD = { port: 41001, token: "old-token", pid: 1001 };
const NEW = { port: 42002, token: "new-token", pid: 2002 };

interface HarnessOptions {
  /** 每次 `getDaemon()` 依次返回的握手（耗尽后重复最后一个）。 */
  handshakes: Array<{ port: number; token: string; pid: number }>;
  /** 每个握手能否搜索成功（缺省全部成功）。 */
  failPorts?: number[];
  /** `coreSearch` 命中后返回的应用名。 */
  apps?: Array<{ name: string; path: string }>;
}

interface Harness {
  visibility: Array<(payload: { kind: string; visible: boolean }) => void>;
  searchUrls: string[];
  getDaemon: ReturnType<typeof vi.fn>;
  pushDaemonChanged: (handshake: { port: number; token: string; pid: number }) => void;
}

/**
 * 装一套假 `window.lunac` + 假 `fetch`：
 * - `getDaemon()` 按 `handshakes` 逐个吐出握手；
 * - `onDaemonChanged` 收集订阅者，供测试推送新握手；
 * - 指向 `failPorts` 的请求直接网络失败（模拟旧握手打不通），其余返回应用列表。
 */
function installHarness(options: HarnessOptions): Harness {
  const failPorts = new Set(options.failPorts ?? []);
  const apps = options.apps ?? [{ name: "WeChat", path: "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\WeChat.lnk" }];
  const visibility: Array<(payload: { kind: string; visible: boolean }) => void> = [];
  const changedHandlers = new Set<(handshake: { port: number; token: string; pid: number }) => void>();
  const searchUrls: string[] = [];
  let handshakeIndex = 0;

  const getDaemon = vi.fn(async () => {
    const next = options.handshakes[Math.min(handshakeIndex, options.handshakes.length - 1)];
    handshakeIndex += 1;
    return next;
  });

  (window as unknown as { lunac?: unknown }).lunac = {
    getDaemon,
    onDaemonChanged: (callback: (handshake: { port: number; token: string; pid: number }) => void) => {
      changedHandlers.add(callback);
      return () => changedHandlers.delete(callback);
    },
    onWindowVisibility: (callback: (payload: { kind: string; visible: boolean }) => void) => {
      visibility.push(callback);
      return () => {
        const index = visibility.indexOf(callback);
        if (index >= 0) {
          visibility.splice(index, 1);
        }
      };
    },
    closeWindow: vi.fn(async () => true),
    hideLauncher: vi.fn(async () => true),
  };

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: string) => {
      const url = String(input);
      if (url.includes("/api/core/search")) {
        searchUrls.push(url);
      }
      const port = /:(\d+)\//.exec(url)?.[1];
      if (port && failPorts.has(Number(port))) {
        throw new Error(`connect ECONNREFUSED 127.0.0.1:${port}`);
      }
      let body: unknown = { ok: true, entries: {}, apps: [], system: [] };
      if (url.includes("/api/core/search")) {
        const query = decodeURIComponent(/[?&]q=([^&]*)/.exec(url)?.[1] ?? "");
        // 空查询 = 最近使用列表式枚举；有查询 = 按名匹配，行为贴近真实 daemon。
        const matched = query.trim()
          ? apps.filter((app) => app.name.toLowerCase().includes(query.trim().toLowerCase()))
          : apps;
        body = { ok: true, query, apps: matched, system: [] };
      }
      return {
        ok: true,
        status: 200,
        text: async () => JSON.stringify(body),
      } as unknown as Response;
    }),
  );

  return {
    visibility,
    searchUrls,
    getDaemon,
    pushDaemonChanged: (handshake) => {
      for (const handler of [...changedHandlers]) {
        handler(handshake);
      }
    },
  };
}

afterEach(() => {
  cleanup();
  delete (window as unknown as { lunac?: unknown }).lunac;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** 只暴露 `useDaemonConnection` 的探针组件：把握手 / client 端口打到 DOM 上。 */
function ConnectionProbe(): React.ReactElement {
  const { handshake, client } = useDaemonConnection();
  return (
    <div>
      <span data-testid="probe-port">{handshake?.port ?? "none"}</span>
      <span data-testid="probe-client">{client ? client.handshake.port : "none"}</span>
    </div>
  );
}

describe("useDaemonConnection 热切后端自动换握手", () => {
  it("收到 onDaemonChanged 推送的新 { port, token, pid } 后立刻切到新 client", async () => {
    const harness = installHarness({ handshakes: [OLD] });
    const { getByTestId } = render(<ConnectionProbe />);

    await waitFor(() => expect(getByTestId("probe-client").textContent).toBe(String(OLD.port)));

    await act(async () => {
      harness.pushDaemonChanged(NEW);
    });

    expect(getByTestId("probe-port").textContent).toBe(String(NEW.port));
    expect(getByTestId("probe-client").textContent).toBe(String(NEW.port));
  });

  it("相同握手重复推送不会重建 client", async () => {
    const harness = installHarness({ handshakes: [OLD] });
    const { getByTestId } = render(<ConnectionProbe />);
    await waitFor(() => expect(getByTestId("probe-client").textContent).toBe(String(OLD.port)));

    await act(async () => {
      harness.pushDaemonChanged({ ...OLD });
    });

    expect(getByTestId("probe-client").textContent).toBe(String(OLD.port));
    expect(harness.getDaemon).toHaveBeenCalledTimes(1);
  });
});

describe("LauncherHost 搜索失败自愈", () => {
  it("旧 client 的 coreSearch 失败后自动 getDaemon() 刷新握手并搜出应用", async () => {
    // 旧 port 打不通，`getDaemon()` 第二次起返回新握手。
    const harness = installHarness({
      handshakes: [OLD, NEW],
      failPorts: [OLD.port],
      apps: [{ name: "WeChat", path: "C:\\Start Menu\\WeChat.lnk" }],
    });
    vi.spyOn(console, "error").mockImplementation(() => {});
    const { queryByText } = render(<LauncherHost />);

    await waitFor(
      () => {
        expect(harness.getDaemon.mock.calls.length).toBeGreaterThanOrEqual(2);
        expect(harness.searchUrls.some((url) => url.includes(`:${NEW.port}/`))).toBe(true);
      },
      { timeout: 3000 },
    );

    // 新握手上的搜索成功：应用真出现在列表里。
    await waitFor(() => expect(queryByText("WeChat")).toBeTruthy(), { timeout: 3000 });
  });
});

describe("LauncherHost 唤出复核", () => {
  it("onWindowVisibility({ kind: launcher, visible: true }) 且无应用结果时自动重拉搜索", async () => {
    // 第一次 `getDaemon()` 返回「端口还没起来」的无效握手 ⇒ 首次搜不出任何应用。
    const harness = installHarness({
      handshakes: [{ port: 0, token: "", pid: 0 }, NEW],
      apps: [{ name: "WeChat", path: "C:\\Start Menu\\WeChat.lnk" }],
    });
    const { queryByText } = render(<LauncherHost />);

    // 首次拿到无效握手：一条应用都没有，也没有搜索请求打到新端口。
    await waitFor(() => expect(harness.getDaemon).toHaveBeenCalled());
    expect(harness.searchUrls.some((url) => url.includes(`:${NEW.port}/`))).toBe(false);

    await act(async () => {
      for (const listener of [...harness.visibility]) {
        listener({ kind: "launcher", visible: true });
      }
    });

    await waitFor(() => expect(harness.getDaemon.mock.calls.length).toBeGreaterThanOrEqual(2), {
      timeout: 3000,
    });
    await waitFor(() => expect(queryByText("WeChat")).toBeTruthy(), { timeout: 3000 });
  });
});
