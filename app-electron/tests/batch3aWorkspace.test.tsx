// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ChatSessionMeta } from "../src/renderer/stores/chatStore";
import { ChatWindow } from "../src/renderer/windows/chat/ChatWindow";
import {
  ChatInputCard,
  contextUsagePercent,
  formatTokenCount,
} from "../src/renderer/windows/chat/ChatInputCard";
import { SessionSidebar } from "../src/renderer/windows/chat/SessionSidebar";
import { IDLE_TOKEN_USAGE, tokenUsageFromEvent } from "../src/renderer/windows/chat/tokenUsage";
import type { UniversalSearchItem } from "../src/renderer/components/UniversalSearch";
import {
  PREVIEW_TREE_WIDTH_KEY,
  PreviewPanel,
  TREE_MAX_WIDTH,
  TREE_MIN_WIDTH,
  clampTreeWidth,
  nextTerminalTab,
} from "../src/renderer/windows/preview/PreviewPanel";
import type { WorkspaceProject } from "../src/renderer/windows/preview/WorkspaceTree";

/**
 * The preview's top-left actions live in two dropdown groups (文件 / 面板).
 * Open the group, then click the row: what a user does.
 */
function pickPreviewAction(item: string, group: "文件" | "面板" = "文件"): HTMLElement {
  const trigger = screen.getByRole("button", { name: group });
  if (trigger.getAttribute("aria-expanded") !== "true") {
    fireEvent.click(trigger);
  }
  return within(screen.getByRole("menu", { name: group })).getByRole("menuitem", {
    name: item,
  });
}

const projects: WorkspaceProject[] = [
  {
    id: "p1",
    name: "lunac",
    workspace: "D:/work/lunac",
    sessions: [
      {
        id: "s1",
        title: "Session A",
        files: [{ path: "D:/work/lunac/a.ts", status: "M", additions: 2, deletions: 1 }],
      },
    ],
  },
];

const session: ChatSessionMeta = {
  id: "s1",
  title: "Session one",
  slot: "chat1",
  status: "running",
  activity: "editing",
  createdAt: 1,
  updatedAt: 2,
  messageCount: 3,
  workspace: "D:/work/lunac",
  modifiedFiles: ["d:/work/lunac/a.ts"],
  interruptedPrompt: "",
  retryCount: 0,
};

const searchItems: UniversalSearchItem[] = [
  {
    id: "session:s1",
    source: "session",
    title: "Session one",
    subtitle: "D:/work/lunac",
    keywords: "session",
    sessionId: "s1",
  },
];

function mockBridge() {
  const bridge = {
    getDaemon: vi.fn(),
    onWindowVisibility: vi.fn(() => () => undefined),
    openWindow: vi.fn(),
    closeWindow: vi.fn(),
    toggleWindow: vi.fn(),
    minimizeWindow: vi.fn(() => Promise.resolve(true)),
    togglePinWindow: vi.fn(() => Promise.resolve(true)),
    isWindowPinned: vi.fn(() => Promise.resolve(false)),
    expandChatWindow: vi.fn(() => Promise.resolve(true)),
    onBenchmarkStream: vi.fn(() => () => undefined),
    platform: "win32",
    windowKind: "chat",
  };
  window.lunac = bridge;
  return bridge;
}

beforeEach(() => {
  window.localStorage.clear();
  mockBridge();
});

afterEach(() => {
  cleanup();
  delete window.lunac;
});

describe("Batch 3A window controls", () => {
  it("keeps 置顶 / 最小化 / 关闭 enabled and wired to Electron IPC", async () => {
    const bridge = mockBridge();
    render(
      <ChatWindow
        sessionId="s1"
        sessions={[session]}
        activeSessionId="s1"
        turns={[{ id: "t1", revision: 1, answer: "ok", completed: true }]}
        value="draft"
        onChange={() => undefined}
        searchItems={searchItems}
      />,
    );
    const pin = screen.getByRole("button", { name: "置顶" }) as HTMLButtonElement;
    const minimize = screen.getByRole("button", { name: "最小化" }) as HTMLButtonElement;
    const close = screen.getByRole("button", { name: "关闭" }) as HTMLButtonElement;
    expect(pin.disabled).toBe(false);
    expect(minimize.disabled).toBe(false);
    expect(close.disabled).toBe(false);

    fireEvent.click(minimize);
    expect(bridge.minimizeWindow).toHaveBeenCalledWith("chat");

    fireEvent.click(pin);
    expect(bridge.togglePinWindow).toHaveBeenCalledWith("chat");
    await act(async () => {
      await Promise.resolve();
    });
  });

  it("always renders enabled controls even without renderer callbacks", () => {
    delete window.lunac;
    render(
      <ChatWindow
        sessionId="s1"
        turns={[]}
        value=""
        onChange={() => undefined}
      />,
    );
    for (const name of ["置顶", "最小化", "关闭"]) {
      expect((screen.getByRole("button", { name }) as HTMLButtonElement).disabled).toBe(false);
    }
  });
});

describe("Batch 3A right-edge pull tabs and add project", () => {
  it("keeps one 预览 pull tab on the rail and opens search from it", () => {
    const onOpenSideChat = vi.fn();
    const onSearchSelect = vi.fn();
    const onAddProject = vi.fn();
    const { container } = render(
      <ChatWindow
        sessionId="s1"
        sessions={[session]}
        activeSessionId="s1"
        turns={[]}
        value="draft"
        onChange={() => undefined}
        searchItems={searchItems}
        onSearchSelect={onSearchSelect}
        onOpenSideChat={onOpenSideChat}
        sideChatOpen={false}
        onAddProject={onAddProject}
      />,
    );
    const rail = container.querySelector(".lunac-chat-window__pull-tabs");
    expect(rail).not.toBeNull();
    const railScope = within(rail as HTMLElement);
    // Wave C2: only the enlarged preview tab remains on the rail.
    expect(railScope.queryByRole("button", { name: "搜索" })).toBeNull();
    expect(railScope.queryByRole("button", { name: "侧对话" })).toBeNull();
    expect(railScope.getByRole("button", { name: "预览" })).toBeTruthy();
    expect(railScope.getAllByRole("button")).toHaveLength(1);
    expect(container.querySelector(".lunac-input-card__toolbar")?.textContent).not.toContain("搜索");

    fireEvent.contextMenu(railScope.getByRole("button", { name: "预览" }));
    expect(screen.getByRole("dialog", { name: "全局搜索" })).toBeTruthy();

    // Pass 1: the icon-only project button sits in the session rail header.
    const railHeader = container.querySelector(".lunac-session-rail__header");
    expect(railHeader).not.toBeNull();
    const addProject = within(railHeader as HTMLElement).getByRole("button", {
      name: "添加项目",
    });
    fireEvent.click(addProject);
    expect(onAddProject).toHaveBeenCalledTimes(1);
    expect(onOpenSideChat).not.toHaveBeenCalled();
  });
});

describe("Batch 3A composer usage bar", () => {
  it("renders the idle 0% / 0 state and real token percentages", () => {
    const { rerender } = render(<ChatInputCard value="" onChange={() => undefined} />);
    const idle = screen.getByTestId("composer-usage-bar");
    expect(idle.getAttribute("data-percent")).toBe("0");
    expect(idle.textContent).toContain("0%");
    expect(idle.textContent).toContain("0");

    rerender(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        tokenUsage={{ used: 12_500, limit: 100_000 }}
      />,
    );
    const active = screen.getByTestId("composer-usage-bar");
    // Batch 2: the outer bar reports the cache-hit ratio (0 without
    // `usageDetails`), while the right slot reports context occupancy.
    expect(active.getAttribute("data-percent")).toBe("0");
    expect(screen.getByTestId("composer-usage-right").getAttribute("data-percent")).toBe("13");
    expect(active.textContent).toContain("13%");
    expect(active.textContent).toContain("12.5k");
  });

  it("parses usage events and tracks the latest request's context occupancy", () => {
    expect(contextUsagePercent({ used: 0, limit: 100 })).toBe(0);
    expect(formatTokenCount(999)).toBe("999");
    expect(tokenUsageFromEvent({}, IDLE_TOKEN_USAGE)).toBe(IDLE_TOKEN_USAGE);
    const next = tokenUsageFromEvent(
      {
        usage: {
          input_tokens: 900,
          output_tokens: 100,
          cache_read_input_tokens: 200,
          context_window: 10_000,
        },
      },
      IDLE_TOKEN_USAGE,
    );
    // 上下文占用 = 提示词侧 (input + cache_read + cache_create)，不含输出。
    expect(next).toEqual({ used: 1100, limit: 10_000 });
    // 最新一次请求覆盖上一次，绝不累加；没有提示词侧的帧保留上一次的值。
    expect(tokenUsageFromEvent({ usage: { input_tokens: 10, output_tokens: 1 } }, next)).toEqual({
      used: 10,
      limit: 10_000,
    });
    expect(
      tokenUsageFromEvent({ usage: { output_tokens: 999 } }, next),
    ).toEqual({ used: 1100, limit: 10_000 });
    // 超过窗口一律夹到窗口上限，不会出现 `6.9m / 1.0m`。
    expect(
      tokenUsageFromEvent(
        { usage: { input_tokens: 6_900_000, context_window: 1_000_000 } },
        IDLE_TOKEN_USAGE,
      ),
    ).toEqual({ used: 1_000_000, limit: 1_000_000 });
  });
});

describe("Batch 3A unified bottom actions", () => {
  it("puts 新建对话 / AI 设置 at the bottom of the chat sidebar", () => {
    const onNew = vi.fn();
    const onSettings = vi.fn();
    render(<SessionSidebar sessions={[]} onNewSession={onNew} onOpenSettings={onSettings} />);
    const rail = screen.getByTestId("session-rail");
    const footer = rail.lastElementChild as HTMLElement;
    expect(footer.tagName).toBe("FOOTER");
    fireEvent.click(within(footer).getByRole("button", { name: "新建对话" }));
    fireEvent.click(within(footer).getByRole("button", { name: "AI 设置" }));
    expect(onNew).toHaveBeenCalledTimes(1);
    expect(onSettings).toHaveBeenCalledTimes(1);
  });

  it("keeps 新建对话 / AI 设置 out of the preview tree footer", () => {
    render(<PreviewPanel projects={projects} storageKey={null} defaultSidebarVisible />);
    const tree = document.querySelector(".lunac-workspace-tree") as HTMLElement;
    // Session actions belong only to the main conversation rail.
    expect(tree.querySelector(".lunac-workspace-tree__footer")).toBeNull();
    expect(within(tree).queryByRole("button", { name: "新建对话" })).toBeNull();
    expect(within(tree).queryByRole("button", { name: "AI 设置" })).toBeNull();
  });
});

describe("Batch 3A preview tree resize and flat project view", () => {
  it("keeps the tree width clamp helper in range", () => {
    expect(clampTreeWidth(10)).toBe(TREE_MIN_WIDTH);
    expect(clampTreeWidth(9999)).toBe(TREE_MAX_WIDTH);
    // The resizable sidebar gave way to the floating drawer: no width persists.
    expect(PREVIEW_TREE_WIDTH_KEY).toBe("lunac.preview.treeWidth");
  });

  it("opens the floating drawer instead of a resizable sidebar", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    expect(screen.queryByTestId("preview-tree-sidebar")).toBeNull();
    expect(screen.queryByTestId("preview-tree-resizer")).toBeNull();
    expect(screen.queryByTestId("floating-workspace-tree-drawer")).toBeNull();
    // The floating button is always there; the drawer is a floating overlay.
    // Press is `mousedown` → `mouseup`: travel above 4px is a drag, not a click.
    const fab = screen.getByTestId("floating-workspace-tree-fab");
    expect(fab).toBeTruthy();
    fireEvent.mouseDown(fab, { button: 0, clientX: 20, clientY: 20 });
    fireEvent.mouseUp(window);
    expect(screen.getByTestId("floating-workspace-tree-drawer")).toBeTruthy();
  });

  it("lists the active project root directly with folders first", async () => {
    const loadDirectory = vi.fn(async (path: string) => {
      if (path === "D:/work/lunac") {
        return [
          { name: "readme.md", path: "D:/work/lunac/readme.md", isDir: false },
          { name: "src", path: "D:/work/lunac/src", isDir: true },
          { name: "assets", path: "D:/work/lunac/assets", isDir: true },
        ];
      }
      return [{ name: "main.ts", path: `${path}/main.ts`, isDir: false }];
    });
    const onOpenFile = vi.fn();
    render(
      <PreviewPanel
        projects={projects}
        projectRoot="D:/work/lunac"
        loadDirectory={loadDirectory}
        storageKey={null}
        defaultSidebarVisible
        onOpenFile={onOpenFile}
      />,
    );
    // The embedded tree drops its own 会话 / 全部文件 tabs: the host drawer's
    // category pill switches the view instead.
    fireEvent.click(screen.getByTestId("floating-tree-pill"));
    fireEvent.click(screen.getByRole("option", { name: /项目（全部文件）/ }));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const tree = document.querySelector(".lunac-workspace-tree") as HTMLElement;
    const treeScope = within(tree);
    expect(loadDirectory).toHaveBeenCalledWith("D:/work/lunac");
    expect(treeScope.getByRole("button", { name: /assets/ })).toBeTruthy();
    expect(treeScope.getByRole("button", { name: /src/ })).toBeTruthy();
    expect(treeScope.getByRole("button", { name: /readme\.md/ })).toBeTruthy();

    fireEvent.click(treeScope.getByRole("button", { name: /src/ }));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(loadDirectory).toHaveBeenCalledWith("D:/work/lunac/src");
    fireEvent.click(treeScope.getByRole("button", { name: /main\.ts/ }));
    expect(onOpenFile).toHaveBeenCalledWith("D:/work/lunac/src/main.ts");
  });

  it("never shows a blank folder: loading, failure-retry and truly-empty states", async () => {
    let failAssets = true;
    const loadDirectory = vi.fn(async (path: string) => {
      if (path === "D:/work/lunac") {
        return [
          { name: "src", path: "D:/work/lunac/src", isDir: true },
          { name: "assets", path: "D:/work/lunac/assets", isDir: true },
        ];
      }
      if (path === "D:/work/lunac/assets") {
        if (failAssets) {
          throw new Error("EPERM");
        }
        return [];
      }
      return [];
    });
    render(
      <PreviewPanel
        projects={projects}
        projectRoot="D:/work/lunac"
        loadDirectory={loadDirectory}
        storageKey={null}
        defaultSidebarVisible
      />,
    );
    fireEvent.click(screen.getByTestId("floating-tree-pill"));
    fireEvent.click(screen.getByRole("option", { name: /项目（全部文件）/ }));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const tree = document.querySelector(".lunac-workspace-tree") as HTMLElement;
    const treeScope = within(tree);

    // 真·空文件夹：显示「空文件夹」，不是一片空白。
    fireEvent.click(treeScope.getByRole("button", { name: /src/ }));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(treeScope.getByText("空文件夹")).toBeTruthy();

    // 读取失败：显示可重试按钮，而不是伪装成空文件夹。
    fireEvent.click(treeScope.getByRole("button", { name: /assets/ }));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const retry = treeScope.getByTestId("workspace-folder-retry");
    expect(retry.textContent).toBe("读取失败，点击重试");
    expect(treeScope.queryByText("空文件夹")).toBeTruthy(); // 仍只有 src 那一处

    // 点击重试即重新读盘，成功后落到「空文件夹」。
    failAssets = false;
    fireEvent.click(retry);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(treeScope.queryByTestId("workspace-folder-retry")).toBeNull();
    expect(treeScope.getAllByText("空文件夹")).toHaveLength(2);
  });
});

describe("Batch 3A multi-terminal and Computer Use panel", () => {
  it("supports terminal tabs without ever adding a terminal file tab", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    expect(screen.getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"))).toEqual([
      "工作区",
    ]);
    fireEvent.click(pickPreviewAction("终端", "面板"));
    expect(screen.getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"))).toEqual([
      "工作区",
      "终端 1",
    ]);

    fireEvent.click(screen.getByRole("button", { name: "新建终端" }));
    expect(screen.getByRole("tab", { name: "终端 2" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    fireEvent.click(screen.getByRole("button", { name: "关闭 终端 2" }));
    expect(screen.queryByRole("tab", { name: "终端 2" })).toBeNull();
    expect(screen.getByRole("tab", { name: "终端 1" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    expect(nextTerminalTab([])).toEqual({ id: "terminal-1", label: "终端 1" });
    expect(nextTerminalTab([{ id: "terminal-1", label: "终端 1" }])).toEqual({
      id: "terminal-2",
      label: "终端 2",
    });
  });

  it("opens a real Computer Use panel with live sessions, steps and controls", async () => {
    const control = vi.fn(() => Promise.resolve({ ok: true }));
    const readImage = vi.fn(() => Promise.resolve("data:image/jpeg;base64,AAAA"));
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        computerUse={{
          list: async () => [
            {
              sessionId: "cu-1",
              title: "Example",
              status: "live",
              url: "https://example.com/",
              framePath: "C:/temp/lunac-cu/cu-1/latest.jpg",
              elements: [{ index: 1, role: "button", name: "Sign in" }],
            },
          ],
          frame: async () => ({
            sessionId: "cu-1",
            status: "paused",
            paused: true,
            url: "https://example.com/",
            framePath: "C:/temp/lunac-cu/cu-1/latest.jpg",
            elements: [{ index: 1, role: "button", name: "Sign in" }],
          }),
          control,
          readImage,
        }}
      />,
    );
    fireEvent.click(pickPreviewAction("计算机使用", "面板"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const panel = screen.getByTestId("computer-use-panel");
    expect(within(panel).getAllByText("Example").length).toBeGreaterThan(0);
    expect(within(panel).getAllByText(/Sign in/).length).toBeGreaterThan(0);
    expect(within(panel).getByAltText("Computer Use 截图")).toBeTruthy();
    fireEvent.click(within(panel).getByRole("button", { name: "继续" }));
    expect(control).toHaveBeenCalledWith("cu-1", { action: "resume" });
  });
});
