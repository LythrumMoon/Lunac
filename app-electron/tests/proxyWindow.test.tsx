// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ProxyWindow,
  nodeLabel,
  parseProxyLinks,
  type ProxyConfig,
} from "../src/renderer/windows/plugins/ProxyWindow";

afterEach(cleanup);

const config: ProxyConfig = {
  linksText: "ss://a#Hong Kong\ntrojan://b#Tokyo",
  port: 7890,
  mode: "rule",
  ruleMode: "blacklist",
  active: 0,
  tunEnabled: false,
  ruleDomains: ["cn", "baidu.com"],
  extraRules: [],
};

describe("proxy helpers", () => {
  it("dedupes links, skips comments and labels fragments", () => {
    expect(parseProxyLinks("ss://a\n# comment\nss://a\ntrojan://b\n")).toEqual([
      "ss://a",
      "trojan://b",
    ]);
    expect(nodeLabel("ss://a#Hong Kong", 0)).toBe("Hong Kong");
    expect(nodeLabel("trojan://b", 1)).toBe("trojan 2");
  });
});

describe("ProxyWindow", () => {
  it("reads and writes the daemon state in standalone mode", async () => {
    const getJson = vi.fn().mockResolvedValue({
      ok: true,
      state: {
        config: { linksText: "ss://a#Hong Kong", port: 1080, mode: "global" },
        status: { running: true, tunRunning: false, exitCountry: "JP" },
        systemProxy: { enabled: false },
        logs: [{ text: "boot ok" }],
      },
    });
    const postJson = vi.fn().mockResolvedValue({ ok: true });
    (window as unknown as { lunac?: unknown }).lunac = { getJson, postJson };
    try {
      render(<ProxyWindow />);
      await screen.findByText("Hong Kong");
      expect(getJson).toHaveBeenCalledWith("/api/proxy/state");
      expect(screen.getByText("boot ok")).toBeTruthy();
      expect(screen.getByText(/出口 JP/)).toBeTruthy();

      fireEvent.click(screen.getByRole("button", { name: "停止代理" }));
      await vi.waitFor(() => {
        expect(postJson).toHaveBeenCalledWith("/api/proxy/stop", {});
      });
      fireEvent.click(screen.getByRole("button", { name: "规则" }));
      await vi.waitFor(() => {
        expect(postJson).toHaveBeenCalledWith("/api/proxy/config", { mode: "rule" });
      });
    } finally {
      delete (window as unknown as { lunac?: unknown }).lunac;
    }
  });

  it("starts/stops the proxy and switches mode/TUN", () => {
    const onStart = vi.fn();
    const onStop = vi.fn();
    const onConfig = vi.fn();
    render(
      <ProxyWindow
        config={config}
        onStart={onStart}
        onStop={onStop}
        onConfigChange={onConfig}
      />,
    );
    expect(screen.getByText("Hong Kong")).toBeTruthy();
    expect(screen.getByText("Tokyo")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "启动代理" }));
    expect(onStart).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "停止代理" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "全局" }));
    expect(onConfig).toHaveBeenCalledWith({ mode: "global" });
    fireEvent.click(screen.getByLabelText("TUN 模式"));
    expect(onConfig).toHaveBeenCalledWith({ tunEnabled: true });

    fireEvent.click(screen.getByRole("button", { name: "停止代理" }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("toggles the system proxy with backup messaging", () => {
    const onToggle = vi.fn();
    render(<ProxyWindow config={config} onToggleSystemProxy={onToggle} />);
    expect(screen.getByText(/开启前会备份现有系统代理设置/)).toBeTruthy();
    fireEvent.click(screen.getByLabelText("系统代理"));
    expect(onToggle).toHaveBeenCalledWith(true);
    expect(screen.getByText(/原系统代理设置已备份/)).toBeTruthy();
  });

  it("edits rules, imports links and renders logs", () => {
    const onConfig = vi.fn();
    const onImport = vi.fn();
    render(
      <ProxyWindow
        config={config}
        logs={[{ text: "example.com -> direct" }]}
        onConfigChange={onConfig}
        onImportLinks={onImport}
      />,
    );
    fireEvent.change(screen.getByLabelText("规则域名"), {
      target: { value: "cn\nqq.com\nweibo.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存规则" }));
    expect(onConfig).toHaveBeenCalledWith({
      ruleDomains: ["cn", "qq.com", "weibo.com"],
      extraRules: [],
    });

    fireEvent.change(screen.getByLabelText("代理链接"), {
      target: { value: "ss://c#Osaka" },
    });
    fireEvent.click(screen.getByRole("button", { name: "导入链接" }));
    expect(onImport).toHaveBeenCalledWith(["ss://c#Osaka"]);
    expect(screen.getByText("example.com -> direct")).toBeTruthy();
  });
});
