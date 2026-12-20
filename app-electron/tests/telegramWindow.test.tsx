// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  TELEGRAM_FILTERS,
  TelegramWindow,
  filterTelegramMessages,
  telegramDownloadState,
  telegramUnreadLabel,
  type TelegramMessage,
  type TelegramPeer,
} from "../src/renderer/windows/plugins/TelegramWindow";

afterEach(cleanup);

const peers: TelegramPeer[] = [
  { id: "channel:news", title: "Lunac 频道", kind: "channel", noforwards: true, unread: 3 },
  { id: "channel:mix", title: "公开频道", kind: "channel" },
  { id: "group:room", title: "讨论组", kind: "group", unread: 0 },
];

const messages: TelegramMessage[] = [
  {
    id: "m1",
    peerId: "channel:news",
    author: "Lunac 频道",
    text: "受保护的公告",
    attachments: [{ kind: "file", name: "notes.pdf", bytes: 4096 }],
  },
  {
    id: "m2",
    peerId: "channel:mix",
    author: "公开频道",
    text: "一条纯文字消息",
  },
  {
    id: "m3",
    peerId: "group:room",
    author: "群友",
    text: "共享音频",
    attachments: [{ kind: "audio", name: "track.mp3" }],
  },
];

const musicCss = readFileSync(resolve(process.cwd(), "src/renderer/styles/music.css"), "utf8");

describe("TelegramWindow · 授权边界", () => {
  it("renders only the minimal auth form while unconfigured, with no fake peers", () => {
    render(<TelegramWindow peers={peers} messages={messages} />);
    expect(screen.getByTestId("telegram-window").getAttribute("data-stage")).toBe("unconfigured");
    expect(screen.getByTestId("telegram-auth-hint").textContent).toBe(
      "待配置 Telegram api_id / api_hash",
    );
    // 没有账户管理界面，也没有频道栏 / 消息流假装已连接。
    expect(screen.queryByTestId("telegram-peers")).toBeNull();
    expect(screen.queryByTestId("telegram-messages")).toBeNull();
    expect(screen.queryByText("Lunac 频道")).toBeNull();
  });

  it("reserves api_id / api_hash / phone / code / 2FA inputs and gates submission on credentials", () => {
    const onAuthorize = vi.fn();
    render(<TelegramWindow onAuthorize={onAuthorize} />);
    for (const label of [
      "Telegram api_id",
      "Telegram api_hash",
      "Telegram 手机号",
      "Telegram 验证码",
      "Telegram 两步验证密码",
    ]) {
      expect(screen.getByLabelText(label)).toBeTruthy();
    }
    const submit = screen.getByRole("button", { name: "提交授权" }) as HTMLButtonElement;
    expect(submit.disabled).toBe(true);
    fireEvent.click(submit);
    expect(onAuthorize).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText("Telegram api_id"), { target: { value: "12345" } });
    expect((screen.getByRole("button", { name: "提交授权" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
    fireEvent.change(screen.getByLabelText("Telegram api_hash"), { target: { value: "hash" } });
    fireEvent.change(screen.getByLabelText("Telegram 手机号"), { target: { value: "+8613800000000" } });
    expect(screen.getByTestId("telegram-auth-hint").textContent).toContain("凭据已填写");

    const enabled = screen.getByRole("button", { name: "提交授权" }) as HTMLButtonElement;
    expect(enabled.disabled).toBe(false);
    fireEvent.click(enabled);
    expect(onAuthorize).toHaveBeenCalledWith({
      apiId: "12345",
      apiHash: "hash",
      phone: "+8613800000000",
      code: "",
      password: "",
    });
  });

  it("settles on a pending card once credentials were submitted", () => {
    render(<TelegramWindow stage="pending" />);
    expect(screen.getByTestId("telegram-window").getAttribute("data-stage")).toBe("pending");
    expect(screen.getByTestId("telegram-auth-hint").textContent).toBe(
      "已提交凭据，等待 Telegram 完成授权…",
    );
    expect(screen.queryByRole("button", { name: "提交授权" })).toBeNull();
    expect(screen.queryByTestId("telegram-messages")).toBeNull();
  });

  it("keeps the api_hash field masked and never echoes it into the hint", () => {
    render(<TelegramWindow />);
    const hash = screen.getByLabelText("Telegram api_hash") as HTMLInputElement;
    expect(hash.type).toBe("password");
    fireEvent.change(screen.getByLabelText("Telegram api_id"), { target: { value: "9" } });
    fireEvent.change(hash, { target: { value: "super-secret" } });
    expect(screen.getByTestId("telegram-auth-hint").textContent).not.toContain("super-secret");
  });
});

describe("TelegramWindow · 三栏骨架与筛选", () => {
  it("renders the channel rail, the six type filters and the message stream", () => {
    render(<TelegramWindow stage="authorized" peers={peers} messages={messages} />);
    expect(screen.getByTestId("telegram-peers").querySelectorAll("button")).toHaveLength(3);
    expect(
      screen.getAllByRole("tab").map((tab) => tab.textContent),
    ).toEqual(TELEGRAM_FILTERS.map((item) => item.label));
    expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual([
      "频道",
      "消息",
      "音频",
      "视频",
      "图片",
      "文件",
    ]);
    expect(screen.getByLabelText("搜索频道或消息")).toBeTruthy();
  });

  it("filters the stream by type and by the global search box", () => {
    render(<TelegramWindow stage="authorized" peers={peers} messages={messages} />);
    const texts = () =>
      screen.queryAllByTestId("telegram-message").map((row) => row.textContent ?? "");

    // 默认「消息」= 没有附件的纯消息。
    expect(texts()).toHaveLength(1);
    expect(texts()[0]).toContain("一条纯文字消息");

    fireEvent.click(screen.getByRole("tab", { name: "音频" }));
    expect(texts()).toHaveLength(1);
    expect(texts()[0]).toContain("共享音频");

    fireEvent.click(screen.getByRole("tab", { name: "文件" }));
    expect(texts()[0]).toContain("notes.pdf");

    fireEvent.click(screen.getByRole("tab", { name: "视频" }));
    expect(texts()).toHaveLength(0);

    fireEvent.click(screen.getByRole("tab", { name: "频道" }));
    // 「频道」按 peer 身份筛：两条频道消息进，群组那条不进。
    expect(texts()).toHaveLength(2);
    expect(texts().join("|")).toContain("受保护的公告");

    fireEvent.change(screen.getByLabelText("搜索频道或消息"), { target: { value: "公告" } });
    expect(texts()).toHaveLength(1);
  });

  it("opens the settings panel with download path, subfolder toggle, cache limit, concurrency and logout", () => {
    const onSaveSettings = vi.fn();
    const onLogout = vi.fn();
    render(
      <TelegramWindow
        stage="authorized"
        peers={peers}
        messages={messages}
        onSaveSettings={onSaveSettings}
        onLogout={onLogout}
      />,
    );
    expect(screen.queryByTestId("telegram-settings")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Telegram 设置" }));
    const panel = screen.getByTestId("telegram-settings");
    expect(panel).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Telegram 下载路径"), {
      target: { value: "D:/downloads" },
    });
    expect(onSaveSettings).toHaveBeenLastCalledWith(
      expect.objectContaining({ downloadPath: "D:/downloads" }),
    );

    const split = screen.getByLabelText("按类型分子目录") as HTMLInputElement;
    expect(split.checked).toBe(true);
    fireEvent.click(split);
    expect(onSaveSettings).toHaveBeenLastCalledWith(
      expect.objectContaining({ splitByKind: false }),
    );

    fireEvent.change(screen.getByLabelText("Telegram 缓存上限"), { target: { value: "2048" } });
    expect(onSaveSettings).toHaveBeenLastCalledWith(
      expect.objectContaining({ cacheLimitMb: 2048 }),
    );

    fireEvent.change(screen.getByLabelText("Telegram 并发下载数"), { target: { value: "4" } });
    expect(onSaveSettings).toHaveBeenLastCalledWith(expect.objectContaining({ concurrency: 4 }));

    fireEvent.click(screen.getByRole("button", { name: "退出登录" }));
    expect(onLogout).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "关闭设置" }));
    expect(screen.queryByTestId("telegram-settings")).toBeNull();
  });
});

describe("TelegramWindow · noforwards 保护性频道边界", () => {
  it("locks the download button and says 受保护频道禁止下载 for a protected channel", () => {
    const onDownload = vi.fn();
    render(
      <TelegramWindow
        stage="authorized"
        peers={peers}
        messages={messages}
        onDownload={onDownload}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "文件" }));

    const locked = screen.getByRole("button", { name: "下载已锁定" }) as HTMLButtonElement;
    expect(locked.disabled).toBe(true);
    expect(locked.getAttribute("data-locked")).toBe("true");
    expect(locked.querySelector("svg")).toBeTruthy();
    fireEvent.click(locked);
    expect(onDownload).not.toHaveBeenCalled();

    expect(screen.getByTestId("telegram-noforwards")).toBeTruthy();
    expect(screen.getByTestId("telegram-lock-note").textContent).toBe("受保护频道禁止下载");

    // 频道栏里的那一条也带锁，进列表就能看出是受保护频道。
    const rail = screen.getByTestId("telegram-peers");
    const protectedRow = Array.from(rail.querySelectorAll("button")).find((button) =>
      (button.textContent ?? "").includes("Lunac 频道"),
    );
    expect(protectedRow?.querySelector(".lunac-telegram__lock")).toBeTruthy();
  });

  it("leaves the download button usable on an unprotected peer", () => {
    const onDownload = vi.fn();
    render(
      <TelegramWindow
        stage="authorized"
        peers={peers}
        messages={messages}
        onDownload={onDownload}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "音频" }));
    const action = screen.getByRole("button", { name: "下载附件" }) as HTMLButtonElement;
    expect(action.disabled).toBe(false);
    fireEvent.click(action);
    expect(onDownload).toHaveBeenCalledWith(messages[2]);
  });

  it("exposes the noforwards verdict as one pure function for UI and host", () => {
    expect(telegramDownloadState(messages[0], peers[0])).toEqual({
      blocked: true,
      reason: "受保护频道禁止下载",
    });
    expect(telegramDownloadState(messages[1], peers[1]).blocked).toBe(true);
    expect(telegramDownloadState(messages[2], peers[2])).toEqual({ blocked: false, reason: "" });
    expect(telegramUnreadLabel(peers[0])).toBe("3");
    expect(telegramUnreadLabel(peers[2])).toBe("");
    // 「频道」按 peer 身份筛：两条频道消息进，群组那条不进。
    expect(filterTelegramMessages(messages, "channel", "", peers)).toHaveLength(2);
    expect(filterTelegramMessages(messages, "channel", "", peers)[0].peerId).toBe("channel:news");
    expect(filterTelegramMessages(messages, "message")).toHaveLength(1);
  });

  it("styles the lock note and the auth card from tokens only", () => {
    expect(musicCss).toContain(".lunac-telegram__lock-note {");
    const uncommented = musicCss.replace(/\/\*[\s\S]*?\*\//g, "");
    expect(uncommented).not.toMatch(/rgba\(\s*\d/);
    expect(uncommented).not.toMatch(/cursor:\s*grab/);
    expect(uncommented).not.toContain("::-webkit-scrollbar");
  });
});
