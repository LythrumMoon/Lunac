// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  MarketWindow,
  formatByteSize,
  friendlyInstallError,
  mergeMarketRows,
  percentText,
  progressTitle,
  validateRegistry,
  type MarketProgress,
  type ResourceSource,
} from "../src/renderer/windows/plugins/MarketWindow";

afterEach(cleanup);

const inactive: MarketProgress = {
  active: false,
  kind: "",
  id: "",
  phase: "",
  downloaded: 0,
  total: 0,
  paused: false,
};

describe("market helpers", () => {
  it("merges builtin, installed and index rows like the Flutter pane", () => {
    const rows = mergeMarketRows(
      [
        { id: "tool", version: "2.0", url: "https://e/tool.zip", sha256: "abc" },
        { id: "new", name: "New", version: "1.0", url: "https://e/new.zip" },
      ],
      [
        { id: "memo", name: "Should lose to builtin" },
        { id: "tool", name: "Tool", version: "1.0", valid: true },
        { id: "broken", name: "Broken", valid: false, error: "bad manifest" },
      ],
      [{ id: "memo", name: "Memo", description: "builtin note" }],
    );
    expect(rows.map((row) => row.id)).toEqual(["memo", "tool", "broken", "new"]);
    expect(rows[0].builtin).toBe(true);
    expect(rows[1].update).toBe(true);
    expect(rows[1].url).toBe("https://e/tool.zip");
    expect(rows[1].sha256).toBe("abc");
    expect(rows[2].installed).toBe(true);
    expect(rows[2].valid).toBe(false);
    expect(rows[2].error).toBe("bad manifest");
    expect(rows[3].installed).toBe(false);
  });

  it("formats bytes, percentages and progress titles", () => {
    expect(formatByteSize(0)).toBe("0 B");
    expect(formatByteSize(512)).toBe("512 B");
    expect(formatByteSize(1536)).toBe("1.5 KB");
    expect(formatByteSize(2 * 1024 * 1024)).toBe("2.0 MB");
    expect(percentText(1000, 250)).toBe("25%");
    expect(percentText(0, 10)).toBe("");
    expect(progressTitle({ ...inactive, phase: "extract" })).toBe("解压");
    expect(progressTitle({ ...inactive, kind: "deps", index: 2, count: 3 })).toBe("依赖 2/3");
    expect(progressTitle({ ...inactive, kind: "deps" })).toBe("依赖");
    expect(progressTitle(inactive)).toBe("插件包");
  });

  it("validates registry entries before saving", () => {
    expect(validateRegistry("", [])).toBeNull();
    expect(validateRegistry("https://example.com/index.json", ["https://m.example.com/"])).toBeNull();
    expect(validateRegistry("http://example.com/index.json", [])).toContain("https");
    expect(validateRegistry("https://example.com/index.txt", [])).toContain(".json");
    expect(validateRegistry("", ["https://m.example.com"])).toContain("镜像前缀");
  });
});

describe("MarketWindow", () => {
  it("loads the catalog and registry from the daemon in standalone mode", async () => {
    const getJson = vi
      .fn()
      .mockImplementation(async (route: string) => {
        if (route === "/api/market/index") {
          return {
            ok: true,
            entries: [{ id: "demo", name: "Demo", version: "1.0", url: "https://e/demo.zip" }],
          };
        }
        if (route === "/api/market/installed") {
          return { ok: true, dir: "D:/data/plugins", entries: [] };
        }
        if (route === "/api/market/registry") {
          return {
            ok: true,
            config: { indexUrl: "https://e/index.json", mirrorPrefixes: [], builtinPrefixes: true, jsdelivrFallback: true },
          };
        }
        return { ok: true, sources: [{ manifest: { id: "s1", name: "Src" } }] };
      });
    (window as unknown as { lunac?: unknown }).lunac = { getJson };
    try {
      render(<MarketWindow initialTab="sources" />);
      await screen.findByText("Src");
      expect(getJson).toHaveBeenCalledWith("/api/market/installed");
      expect(getJson).toHaveBeenCalledWith("/api/market/registry");
      expect(getJson).toHaveBeenCalledWith("/api/market/resource-hub");
    } finally {
      delete (window as unknown as { lunac?: unknown }).lunac;
    }
  });

  it("renders merged rows, filters and row actions", () => {
    const onInstall = vi.fn();
    const onUninstall = vi.fn();
    const onOpen = vi.fn();
    const onRuntime = vi.fn();
    render(
      <MarketWindow
        installedDir="D:/data/plugins"
        builtinEntries={[{ id: "memo", name: "Memo", description: "builtin note" }]}
        installedEntries={[
          {
            id: "tool",
            name: "Tool",
            version: "1.0",
            valid: true,
            hasSidecar: true,
          },
        ]}
        indexEntries={[
          { id: "tool", name: "Tool", version: "2.0", url: "https://e/tool.zip" },
          { id: "new", name: "New Plugin", description: "fresh", url: "https://e/new.zip" },
        ]}
        onInstall={onInstall}
        onUninstall={onUninstall}
        onOpen={onOpen}
        onRuntime={onRuntime}
      />,
    );
    // 首屏只留一行工具栏：安装路径 / 市场源默认收起。
    expect(screen.queryByText("D:/data/plugins")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "镜像源" }));
    expect(screen.getByText("D:/data/plugins")).toBeTruthy();
    expect(screen.getByText(/builtin note｜内置/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "可安装" }));
    expect(screen.queryByText("Tool")).toBeNull();
    const freshRow = screen.getByText("New Plugin").closest("li")!;
    fireEvent.click(within(freshRow).getByRole("button", { name: "下载" }));
    expect(onInstall).toHaveBeenCalledTimes(1);
    expect(onInstall.mock.calls[0][0].id).toBe("new");

    fireEvent.click(screen.getByRole("button", { name: "已安装" }));
    const toolRow = screen.getByText("Tool").closest("li")!;
    fireEvent.click(within(toolRow).getByRole("button", { name: "更新" }));
    expect(onInstall.mock.calls[1][0].id).toBe("tool");
    fireEvent.click(within(toolRow).getByRole("button", { name: "运行时" }));
    expect(onRuntime).toHaveBeenCalledWith("tool");
    fireEvent.click(within(toolRow).getByRole("button", { name: "卸载" }));
    expect(onUninstall).toHaveBeenCalledWith("tool");

    const memoRow = screen.getByText("Memo").closest("li")!;
    fireEvent.click(within(memoRow).getByRole("button", { name: "打开" }));
    expect(onOpen).toHaveBeenCalledWith("memo");
  });

  it("shows live progress, pause/cancel and resumable downloads", () => {
    const onPause = vi.fn();
    const onCancel = vi.fn();
    const onInstall = vi.fn();
    const { rerender } = render(
      <MarketWindow
        indexEntries={[{ id: "demo", name: "Demo", url: "https://e/demo.zip" }]}
        progress={{
          active: true,
          kind: "deps",
          id: "demo",
          phase: "download",
          downloaded: 1024 * 1024,
          total: 2 * 1024 * 1024,
          paused: false,
          index: 2,
          count: 3,
        }}
        onPause={onPause}
        onCancel={onCancel}
      />,
    );
    // 活跃下载固定渲染环形进度控件，而不是纯文字行。
    expect(screen.getByText("依赖 2/3")).toBeTruthy();
    expect(screen.getByRole("group", { name: "Demo进度" })).toBeTruthy();
    expect(screen.getByText("50%")).toBeTruthy();
    expect(screen.getByText("1.0 MB / 2.0 MB")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "暂停 Demo" }));
    expect(onPause).toHaveBeenCalledWith(true);
    fireEvent.click(screen.getByRole("button", { name: "取消 Demo" }));
    expect(onCancel).toHaveBeenCalledTimes(1);

    rerender(
      <MarketWindow
        indexEntries={[{ id: "demo", name: "Demo", url: "https://e/demo.zip" }]}
        progress={{
          active: true,
          kind: "package",
          id: "demo",
          phase: "download",
          downloaded: 512,
          total: 0,
          paused: true,
        }}
        onPause={onPause}
      />,
    );
    expect(screen.getByRole("button", { name: "继续 Demo" })).toBeTruthy();

    rerender(
      <MarketWindow
        indexEntries={[{ id: "demo", name: "Demo", url: "https://e/demo.zip" }]}
        progress={inactive}
        pending={[{ id: "demo", url: "https://e/demo.zip", downloaded: 500, total: 1000 }]}
        onInstall={onInstall}
      />,
    );
    expect(screen.getByText(/有未完成的下载：demo/)).toBeTruthy();
    // 未完成的下载不再另起一张悬浮卡：接着下就点那一行自己的按钮。
    expect(screen.queryByRole("group", { name: "Demo进度" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "继续下载 (50%)" }));
    expect(onInstall).toHaveBeenCalled();
    expect(onInstall.mock.calls[0][0].id).toBe("demo");
  });

  it("replaces the row description with the ring while that row is downloading", () => {
    render(
      <MarketWindow
        indexEntries={[
          {
            id: "demo",
            name: "Demo",
            description: "很长的插件介绍文字",
            url: "https://e/demo.zip",
          },
        ]}
        progress={{
          active: true,
          kind: "deps",
          id: "demo",
          phase: "deps",
          downloaded: 1024,
          total: 4096,
          paused: false,
          message: "正在下载依赖",
        }}
        onCancel={vi.fn()}
      />,
    );
    const row = screen.getByText("Demo").closest("li")!;
    // 长描述整段收起，圆环就长在这一行里。
    expect(row.textContent).not.toContain("很长的插件介绍文字");
    expect(row.textContent).toContain("正在下载依赖");
    expect(within(row).getByRole("group", { name: "Demo进度" })).toBeTruthy();
    expect(within(row).getByText("25%")).toBeTruthy();
    // 顶部不再有独立的下载进度卡片。
    expect(document.querySelector(".lunac-market__download")).toBeNull();
  });

  it("shows a short retryable error inside the failed row instead of an English stack", () => {
    const onInstall = vi.fn();
    render(
      <MarketWindow
        indexEntries={[{ id: "demo", name: "Demo", url: "https://e/demo.zip" }]}
        progress={{ ...inactive, id: "demo", phase: "error", error: "网络请求失败，请检查代理或镜像源后重试" }}
        onInstall={onInstall}
      />,
    );
    const row = screen.getByText("Demo").closest("li")!;
    expect(within(row).getByText("网络请求失败，请检查代理或镜像源后重试")).toBeTruthy();
    fireEvent.click(within(row).getByRole("button", { name: "重试" }));
    expect(onInstall).toHaveBeenCalledTimes(1);
    expect(friendlyInstallError("error sending request for url (https://e/demo.zip)")).toBe(
      "网络请求失败，请检查代理或镜像源后重试",
    );
    expect(friendlyInstallError("HTTP 404：下载失败")).toBe("下载地址已失效（文件不存在或没有访问权限）");
  });

  it("edits mirror / index registry and rescans", () => {
    const onSaveRegistry = vi.fn();
    const onRescan = vi.fn();
    render(<MarketWindow onSaveRegistry={onSaveRegistry} onRescan={onRescan} />);
    fireEvent.click(screen.getByRole("button", { name: "镜像源" }));
    fireEvent.change(screen.getByLabelText("索引地址"), {
      target: { value: "http://example.com/index.json" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存市场源" }));
    expect(onSaveRegistry).not.toHaveBeenCalled();
    expect(screen.getByText(/索引地址必须是 https/)).toBeTruthy();

    fireEvent.change(screen.getByLabelText("索引地址"), {
      target: { value: "https://example.com/index.json" },
    });
    fireEvent.change(screen.getByLabelText("镜像前缀"), {
      target: { value: "https://m.example.com/\nhttps://n.example.com/" },
    });
    fireEvent.click(screen.getByLabelText("jsDelivr 回退"));
    fireEvent.click(screen.getByRole("button", { name: "保存市场源" }));
    expect(onSaveRegistry).toHaveBeenCalledWith({
      indexUrl: "https://example.com/index.json",
      mirrorPrefixes: ["https://m.example.com/", "https://n.example.com/"],
      builtinPrefixes: true,
      jsdelivrFallback: false,
    });

    fireEvent.click(screen.getByRole("button", { name: "重新扫描" }));
    expect(onRescan).toHaveBeenCalledTimes(1);
  });

  it("lists and imports Resource Hub sources with validation", () => {
    const onInstallSource = vi.fn();
    const onDeleteSource = vi.fn();
    const sources: ResourceSource[] = [
      {
        manifest: { id: "demo.source", name: "Demo Source", version: "1.0.0", engine: "builtin" },
        installedAt: 0,
      },
    ];
    render(
      <MarketWindow
        initialTab="sources"
        sources={sources}
        onInstallSource={onInstallSource}
        onDeleteSource={onDeleteSource}
      />,
    );
    expect(screen.getByText("Demo Source")).toBeTruthy();
    expect(screen.getByText(/v1\.0\.0 · builtin/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "删除来源 Demo Source" }));
    expect(onDeleteSource).toHaveBeenCalledWith("demo.source");

    fireEvent.change(screen.getByLabelText("来源 JSON"), { target: { value: "{oops" } });
    fireEvent.click(screen.getByRole("button", { name: "导入来源" }));
    expect(screen.getByRole("alert").textContent).toContain("解析失败");

    fireEvent.change(screen.getByLabelText("来源 JSON"), {
      target: { value: '{"manifest":{"id":"x","name":"X","version":"1","engine":"builtin"}}' },
    });
    fireEvent.click(screen.getByLabelText("覆盖同名来源"));
    fireEvent.click(screen.getByRole("button", { name: "导入来源" }));
    expect(onInstallSource).toHaveBeenCalledWith(
      { manifest: { id: "x", name: "X", version: "1", engine: "builtin" } },
      true,
    );

    fireEvent.change(screen.getByLabelText("来源 JSON"), {
      target: { value: '{"manifest":{"name":"No Id"}}' },
    });
    fireEvent.click(screen.getByRole("button", { name: "导入来源" }));
    expect(screen.getByRole("alert").textContent).toContain("manifest.id");
  });
});
