// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ProxyWindow,
  formatRate,
  groupProxyNodes,
  linkEndpoint,
  nodeLabel,
  parseProxyLinks,
  proxyProtocol,
  type ProxyConfig,
  type TunStatus,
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

const TUN_WITH_DRIVER: TunStatus = {
  supported: true,
  running: false,
  installed: true,
  elevated: true,
  needsElevation: false,
  needsDriver: false,
};

const TUN_MISSING_DRIVER: TunStatus = {
  supported: true,
  running: false,
  installed: false,
  elevated: true,
  needsDriver: true,
};

function mockDaemon(state: Record<string, unknown>, tun: Partial<TunStatus> = TUN_WITH_DRIVER) {
  const getJson = vi.fn().mockResolvedValue({ ok: true, state, tun });
  const postJson = vi.fn().mockResolvedValue({ ok: true });
  (window as unknown as { lunac?: unknown }).lunac = { getJson, postJson };
  return { getJson, postJson };
}

function clearDaemon() {
  delete (window as unknown as { lunac?: unknown }).lunac;
}

describe("proxy helpers", () => {
  it("dedupes links, skips comments and labels fragments", () => {
    expect(parseProxyLinks("ss://a\n# comment\nss://a\ntrojan://b\n")).toEqual([
      "ss://a",
      "trojan://b",
    ]);
    expect(nodeLabel("ss://a#Hong Kong", 0)).toBe("Hong Kong");
    expect(nodeLabel("trojan://b", 1)).toBe("trojan 2");
  });

  it("reads protocol tag and endpoint without echoing credentials", () => {
    expect(proxyProtocol("trojan://pw@example.com:443#JP")).toBe("trojan");
    expect(proxyProtocol("not-a-link")).toBe("node");
    expect(linkEndpoint("trojan://pw@example.com:443#JP")).toEqual({
      host: "example.com",
      port: 443,
    });
    // 遗留的全 base64 `ss://` 里没有可展示的 host，不得把密文当地址回显。
    expect(linkEndpoint("ss://YWVzLTI1Ni1nY206cHc=")).toEqual({ host: "", port: 0 });
  });

  it("splits subscription urls from share links", () => {
    const groups = groupProxyNodes(["https://sub.example/a", "ss://a#HK", "http://sub/b"]);
    expect(groups.map((group) => group.label)).toEqual(["订阅地址", "分享链接"]);
    expect(groups[0].items.map((item) => item.index)).toEqual([0, 2]);
    expect(groups[1].items.map((item) => item.index)).toEqual([1]);
  });

  it("formats transfer rates", () => {
    expect(formatRate(undefined)).toBe("0 B/s");
    expect(formatRate(512)).toBe("512 B/s");
    expect(formatRate(2048)).toBe("2.0 KB/s");
    expect(formatRate(3 * 1024 * 1024)).toBe("3.0 MB/s");
  });
});

describe("ProxyWindow", () => {
  it("reads and writes the daemon state in standalone mode", async () => {
    const { getJson, postJson } = mockDaemon({
      config: { linksText: "ss://a#Hong Kong", port: 1080, mode: "global" },
      status: { running: true, tunRunning: false, exitCountry: "JP" },
      systemProxy: { enabled: false },
      logs: [{ text: "boot ok" }],
    });
    try {
      render(<ProxyWindow />);
      await screen.findByRole("button", { name: /Hong Kong/ });
      expect(getJson).toHaveBeenCalledWith("/api/proxy/state");
      expect(screen.getByText(/出口 JP/)).toBeTruthy();

      // 日志默认收起为右侧抽屉。
      expect(screen.queryByText("boot ok")).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "日志" }));
      expect(screen.getByText("boot ok")).toBeTruthy();

      fireEvent.click(screen.getByRole("button", { name: "停止代理" }));
      await vi.waitFor(() => {
        expect(postJson).toHaveBeenCalledWith("/api/proxy/stop", {});
      });
      fireEvent.click(screen.getByRole("button", { name: "规则" }));
      await vi.waitFor(() => {
        expect(postJson).toHaveBeenCalledWith("/api/proxy/config", { mode: "rule" });
      });
    } finally {
      clearDaemon();
    }
  });

  it("starts/stops the proxy and switches mode/TUN", () => {
    const onStart = vi.fn();
    const onStop = vi.fn();
    const onConfig = vi.fn();
    render(
      <ProxyWindow
        config={config}
        tun={TUN_WITH_DRIVER}
        onStart={onStart}
        onStop={onStop}
        onConfigChange={onConfig}
      />,
    );
    expect(screen.getByText("Tokyo")).toBeTruthy();
    expect(screen.getAllByText("Hong Kong").length).toBeGreaterThan(0);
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

  it("shows the Wintun badge and offers installation when the driver is missing", async () => {
    const { postJson } = mockDaemon({ config: config, status: { running: false } }, TUN_MISSING_DRIVER);
    postJson.mockResolvedValue({
      ok: true,
      result: { ok: true, error: "" },
      tun: TUN_WITH_DRIVER,
    });
    try {
      render(<ProxyWindow />);
      expect(await screen.findByText("Wintun 缺失")).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: "安装 Wintun" }));
      await vi.waitFor(() => {
        expect(postJson).toHaveBeenCalledWith("/api/proxy/tun", { action: "install" });
      });
      // 真装好后按钮消失，徽标换成已就绪。
      await screen.findByText("Wintun 已就绪");
      expect(screen.queryByRole("button", { name: "安装 Wintun" })).toBeNull();
    } finally {
      clearDaemon();
    }
  });

  it("toggles the system proxy with backup messaging", () => {
    const onToggle = vi.fn();
    render(<ProxyWindow config={config} onToggleSystemProxy={onToggle} />);
    fireEvent.click(screen.getByRole("tab", { name: "连接与设置" }));
    expect(screen.getByText(/开启前会备份现有系统代理设置/)).toBeTruthy();
    fireEvent.click(screen.getByLabelText("系统代理"));
    expect(onToggle).toHaveBeenCalledWith(true);
    expect(screen.getByText(/原系统代理设置已备份/)).toBeTruthy();
  });

  it("edits rules, imports links and toggles the log drawer", () => {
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

    fireEvent.click(screen.getByRole("tab", { name: "分流规则" }));
    expect(screen.getByText("cn")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "移除 cn" }));
    fireEvent.change(screen.getByLabelText("规则域名"), {
      target: { value: "cn\nqq.com\nweibo.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存规则" }));
    expect(onConfig).toHaveBeenCalledWith({
      ruleDomains: ["cn", "qq.com", "weibo.com"],
      extraRules: [],
    });

    fireEvent.click(screen.getByRole("button", { name: "导入订阅" }));
    expect(screen.getByRole("tab", { name: "订阅管理" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    fireEvent.change(screen.getByLabelText("代理链接"), {
      target: { value: "ss://c#Osaka" },
    });
    fireEvent.click(screen.getByRole("button", { name: "导入链接" }));
    expect(onImport).toHaveBeenCalledWith(["ss://c#Osaka"]);

    // 日志默认收起，点顶部「日志」才作为右侧抽屉展开。
    expect(screen.queryByText("example.com -> direct")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "日志" }));
    expect(screen.getByText("example.com -> direct")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "收起日志" }));
    expect(screen.queryByText("example.com -> direct")).toBeNull();
  });

  it("searches nodes and shows the selected node detail", () => {
    const onConfig = vi.fn();
    render(<ProxyWindow config={config} onConfigChange={onConfig} />);
    const pool = within(screen.getByLabelText("节点池"));
    expect(pool.getByText("Hong Kong")).toBeTruthy();
    expect(pool.getByText("Tokyo")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("搜索节点"), { target: { value: "tok" } });
    expect(pool.queryByText("Hong Kong")).toBeNull();
    expect(pool.getByText("Tokyo")).toBeTruthy();

    fireEvent.click(pool.getByText("Tokyo"));
    expect(onConfig).toHaveBeenCalledWith({ active: 1 });

    // 详情只给协议 / 端点 / 来源这类安全字段，不回显链接原文。
    expect(screen.queryByText(/ss:\/\/a#/)).toBeNull();
    expect(screen.getAllByText("未解析").length).toBeGreaterThan(0);
    expect(screen.getByText("分享链接")).toBeTruthy();
  });
});
