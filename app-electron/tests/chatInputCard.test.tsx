// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ATTACHMENT_MAX_SINGLE_BYTES,
  ATTACHMENT_MAX_TOTAL_BYTES,
  ATTACHMENT_THUMB_SIZE,
  ChatInputCard,
  THINKING_EFFORTS,
  attachmentsFromFiles,
  findSlashPalette,
  groupAttachmentsByCategory,
  inlineReferenceToken,
  inlineReferencesOf,
  insertInlineReferenceAtCaret,
  isImagePath,
  matchSlashCommands,
  promptTextWithInlineReferences,
  readLocalImagePreview,
  restoreInlineReferences,
  rememberComposerCaret,
  serializeInlineEditor,
  thinkingEffortForModel,
  modelRowEffort,
  validateAttachmentSizes,
} from "../src/renderer/windows/chat/ChatInputCard";

afterEach(() => {
  cleanup();
  delete (window as { lunac?: unknown }).lunac;
});

const personas = [
  { id: "default", name: "默认" },
  { id: "strict", name: "严肃" },
];
const models = [
  { id: "m1", name: "Lunac Pro" },
  { id: "m2", name: "Lunac Fast" },
];

describe("ChatInputCard", () => {
  it("renders a raised six-line card with persona, combined model pill and run mode", () => {
    const onPersona = vi.fn();
    const onModel = vi.fn();
    const onEffort = vi.fn();
    const onRunMode = vi.fn();
    render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        personas={personas}
        activePersonaId="default"
        onSelectPersona={onPersona}
        models={models}
        activeModelId="m1"
        onSelectModel={onModel}
        thinkingEffort="medium"
        onThinkingEffortChange={onEffort}
        runMode="allowlist"
        onRunModeChange={onRunMode}
      />,
    );
    const textarea = screen.getByRole("textbox", { name: "消息" });
    expect(textarea.getAttribute("rows")).toBe("6");
    expect(THINKING_EFFORTS).toHaveLength(4);

    fireEvent.click(screen.getByRole("button", { name: "人格" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "严肃" }));
    expect(onPersona).toHaveBeenCalledWith("strict");

    // One pill carries model + effort; effort has no standalone trigger.
    fireEvent.click(screen.getByRole("button", { name: "模型 Lunac Pro · 思考 中" }));
    // The row's radio/name button picks the model; segments only change effort.
    fireEvent.click(screen.getByRole("menuitemradio", { name: "模型 Lunac Fast" }));
    expect(onModel).toHaveBeenCalledWith("m2");

    // Each model row carries its own inline effort segments.
    // Every row carries the same four segments; the first row is enough.
    fireEvent.click(screen.getAllByRole("button", { name: "思考力度 高" })[0]);
    expect(onEffort).toHaveBeenCalledWith("high");

    fireEvent.click(screen.getByRole("button", { name: "审批方式 白名单" }));
    expect(screen.getByRole("dialog", { name: "审批方式" })).toBeTruthy();
    fireEvent.click(screen.getByRole("menuitem", { name: "完全自动" }));
    expect(onRunMode).toHaveBeenCalledWith("auto");
  });

  it("opens every picker as the same centered v2 modal card", () => {
    render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        personas={personas}
        activePersonaId="default"
        models={models}
        activeModelId="m1"
      />,
    );
    const triggers: ReadonlyArray<[string, string]> = [
      ["人格", "人格预设"],
      ["模型 Lunac Pro · 思考 中", "模型与思考力度"],
      ["审批方式 白名单", "审批方式"],
    ];
    for (const [name, title] of triggers) {
      fireEvent.click(screen.getByRole("button", { name }));
      const card = screen.getByRole("dialog", { name: title });
      expect(card.className).toContain("lunac-v2-modal");
      expect(card.closest(".lunac-v2-modal-backdrop")).not.toBeNull();
      expect(card.querySelector(".lunac-v2-modal__title")?.textContent).toBe(title);
      expect(document.querySelector(".lunac-popover")).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "关闭" }));
      expect(screen.queryByRole("dialog", { name: title })).toBeNull();
    }
  });

  it("shows model and effort once in a single pill", () => {
    render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        models={models}
        activeModelId="m1"
        thinkingEffort="high"
      />,
    );
    // `[icon] Lunac Pro · 思考 高 ▾` — exactly one effort label, no second trigger.
    expect(screen.getAllByRole("button", { name: /思考 高/ })).toHaveLength(1);
    const pill = screen.getByRole("button", { name: "模型 Lunac Pro · 思考 高" });
    expect(pill.textContent).toBe("Lunac Pro·思考 高");
    expect(document.querySelector(".lunac-input-card__effort-pill")).toBeNull();
  });

  it("puts the effort segments on each saved model row", () => {
    const onEffort = vi.fn();
    render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        models={models}
        activeModelId="m1"
        thinkingEffort="low"
        onThinkingEffortChange={onEffort}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "模型 Lunac Pro · 思考 低" }));
    const rows = screen.getAllByTestId("composer-model-row");
    expect(rows).toHaveLength(2);
    expect(rows[0].getAttribute("data-active")).toBe("true");
    expect(rows[1].getAttribute("data-active")).toBe("false");
    expect(
      rows[0].textContent?.includes("切换后下一回合生效；当前运行中会在本轮结束后生效。"),
    ).toBe(false);
    expect(screen.getByRole("dialog", { name: "模型与思考力度" }).textContent).toContain(
      "切换后下一回合生效；当前运行中会在本轮结束后生效。",
    );
    // Four segments per row, and the pressed one is the current effort.
    expect(rows[0].querySelectorAll(".lunac-model-row__segment")).toHaveLength(4);
    expect(
      rows[0].querySelector('.lunac-model-row__segment[aria-pressed="true"]')?.textContent,
    ).toBe("低");
    const high = rows[0].querySelectorAll(".lunac-model-row__segment")[3] as HTMLElement;
    fireEvent.click(high);
    expect(onEffort).toHaveBeenCalledWith("high");
  });

  it("reads and writes thinking effort per model id (Batch 5 / Model-1)", () => {
    const onModelEffort = vi.fn();
    const onEffort = vi.fn();
    const perModel = [
      { id: "m1", name: "Lunac Pro", thinkingEffort: "low" },
      { id: "m2", name: "Lunac Fast", thinkingEffort: "high" },
    ];
    render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        models={perModel}
        activeModelId="m1"
        thinkingEffort="medium"
        onThinkingEffortChange={onEffort}
        onModelThinkingEffortChange={onModelEffort}
      />,
    );
    // 没存过力度的模型回落到全局默认值。
    expect(thinkingEffortForModel({ thinkingEffort: "" }, "medium")).toBe("medium");
    expect(thinkingEffortForModel(undefined, "low")).toBe("low");

    fireEvent.click(screen.getByRole("button", { name: "模型 Lunac Pro · 思考 中" }));
    const rows = screen.getAllByTestId("composer-model-row");
    // 每行显示自己那一份：m1 = 低，m2 = 高。
    expect(
      rows[0].querySelector('.lunac-model-row__segment[aria-pressed="true"]')?.textContent,
    ).toBe("低");
    expect(
      rows[1].querySelector('.lunac-model-row__segment[aria-pressed="true"]')?.textContent,
    ).toBe("高");

    // 改第二行只带 m2 的 id，绝不联动其它模型。
    fireEvent.click(rows[1].querySelectorAll(".lunac-model-row__segment")[0] as HTMLElement);
    expect(onModelEffort).toHaveBeenCalledWith("m2", "off");
    expect(onModelEffort).not.toHaveBeenCalledWith("m1", expect.anything());
    expect(onEffort).not.toHaveBeenCalled();
  });

  it("keeps thinking effort independent per model (Batch 2)", () => {
    const onModelEffort = vi.fn();
    // deepseek 是激活模型、没单独设过 → 回落到全局 medium；deep 未激活且没设过 →
    // 一个档位都不亮（未覆盖态）。
    const twoModels = [
      { id: "deepseek", name: "DeepSeek", thinkingEffort: "" },
      { id: "deep", name: "Deep", thinkingEffort: "" },
    ];
    const { unmount } = render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        models={twoModels}
        activeModelId="deepseek"
        thinkingEffort="medium"
        onModelThinkingEffortChange={onModelEffort}
      />,
    );

    // 纯函数口径：未激活且未覆盖 → undefined；激活模型才回落到全局。
    expect(modelRowEffort({ thinkingEffort: "" }, false, "high")).toBeUndefined();
    expect(modelRowEffort({ thinkingEffort: "" }, true, "high")).toBe("high");
    expect(modelRowEffort({ thinkingEffort: "low" }, false, "high")).toBe("low");

    fireEvent.click(screen.getByRole("button", { name: /模型 .*思考/ }));
    const rows = screen.getAllByTestId("composer-model-row");
    expect(rows).toHaveLength(2);
    // 第一行（激活）回落全局 medium → 「中」亮。
    expect(
      rows[0].querySelector('.lunac-model-row__segment[aria-pressed="true"]')?.textContent,
    ).toBe("中");
    // 第二行未覆盖 → 一个都不亮，不会因为第一行是「中」就一起亮。
    expect(rows[1].querySelector('.lunac-model-row__segment[aria-pressed="true"]')).toBeNull();

    // 改第二行只通知 deep，绝不动 deepseek。
    fireEvent.click(rows[1].querySelectorAll(".lunac-model-row__segment")[3] as HTMLElement);
    expect(onModelEffort).toHaveBeenCalledWith("deep", "high");
    expect(onModelEffort).not.toHaveBeenCalledWith("deepseek", expect.anything());
    unmount();

    // 现在把 deep 自己的档位设成 high：deepseek 那行必须还是它自己的值。
    const { unmount: unmount2 } = render(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        models={[
          { id: "deepseek", name: "DeepSeek", thinkingEffort: "" },
          { id: "deep", name: "Deep", thinkingEffort: "high" },
        ]}
        activeModelId="deepseek"
        thinkingEffort="medium"
        onModelThinkingEffortChange={onModelEffort}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /模型 .*思考/ }));
    const rows2 = screen.getAllByTestId("composer-model-row");
    expect(
      rows2[0].querySelector('.lunac-model-row__segment[aria-pressed="true"]')?.textContent,
    ).toBe("中");
    expect(
      rows2[1].querySelector('.lunac-model-row__segment[aria-pressed="true"]')?.textContent,
    ).toBe("高");
    unmount2();
  });

  it("keeps the toolbar on one row and never clips the send button", () => {
    render(<ChatInputCard value="hello" onChange={() => undefined} />);
    const toolbar = document.querySelector(".lunac-input-card__toolbar");
    expect(toolbar).not.toBeNull();
    expect(toolbar?.querySelector(".lunac-input-card__send")).not.toBeNull();
    // The model name is the only element allowed to shrink with an ellipsis.
    expect(document.querySelector(".lunac-ag-pill__primary--ellipsis")).not.toBeNull();
  });

  it("recognises BMP thumbnails and non-image attachments", () => {
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        attachments={[
          { id: "img", path: "C:\\pics\\a.bmp" },
          { id: "doc", path: "C:\\docs\\b.txt" },
        ]}
      />,
    );
    expect(isImagePath("C:\\pics\\A.BMP")).toBe(true);
    expect(isImagePath("C:\\docs\\b.txt")).toBe(false);
    const thumb = screen.getByTestId("attachment-thumb");
    expect(thumb.getAttribute("alt")).toBe("a.bmp");
    // Composer thumbnails are a compact 42x42 square.
    expect(ATTACHMENT_THUMB_SIZE).toBe(42);
    expect(thumb.getAttribute("width")).toBe("42");
    expect(thumb.getAttribute("height")).toBe("42");
    expect(screen.getByText("b.txt")).toBeTruthy();
  });

  it("lazily loads a zero-copy local image through the readFilePreview bridge", async () => {
    const readFilePreview = vi.fn(async () => "data:image/png;base64,LOCAL");
    (window as unknown as { lunac?: unknown }).lunac = { readFilePreview };
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        attachments={[{ id: "local", path: "C:\\pics\\photo.png" }]}
      />,
    );
    await vi.waitFor(() => {
      expect(screen.getByTestId("attachment-thumb").getAttribute("src")).toBe(
        "data:image/png;base64,LOCAL",
      );
    });
    expect(readFilePreview).toHaveBeenCalledWith("C:\\pics\\photo.png");
    // The inline data URL wins and never hits the bridge.
    expect(await readLocalImagePreview("data:image/png;base64,AA")).toBeNull();
    expect(await readLocalImagePreview("")).toBeNull();
  });

  it("accepts the bridge's { kind, content } payload for a local .bmp", async () => {
    const readFilePreview = vi.fn(async () => ({
      kind: "image",
      content: "data:image/bmp;base64,Qk0=",
      size: 3,
    }));
    (window as unknown as { lunac?: unknown }).lunac = { readFilePreview };
    await expect(readLocalImagePreview("C:\\pics\\shot.bmp")).resolves.toBe(
      "data:image/bmp;base64,Qk0=",
    );
    // Non-image payloads never become a thumbnail source.
    (window as unknown as { lunac?: unknown }).lunac = {
      readFilePreview: async () => ({ kind: "text", content: "hello", size: 5 }),
    };
    await expect(readLocalImagePreview("C:\\docs\\a.txt")).resolves.toBeNull();
    // Restore the image payload before rendering: the thumbnail resolves through
    // the same bridge.
    (window as unknown as { lunac?: unknown }).lunac = { readFilePreview };
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        attachments={[{ id: "bmp", path: "C:\\pics\\shot.bmp" }]}
      />,
    );
    await vi.waitFor(() => {
      expect(screen.getByTestId("attachment-thumb").getAttribute("src")).toBe(
        "data:image/bmp;base64,Qk0=",
      );
    });
  });

  it("opens the shared lightbox when a composer thumbnail is clicked", () => {
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        attachments={[
          {
            id: "img",
            path: "C:\\pics\\a.bmp",
            mime: "image/bmp",
            src: "data:image/bmp;base64,AA",
          },
        ]}
      />,
    );
    expect(screen.queryByTestId("composer-lightbox")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "预览图片 a.bmp" }));
    const lightbox = screen.getByTestId("composer-lightbox");
    expect(lightbox.querySelector("img")?.getAttribute("src")).toBe(
      "data:image/bmp;base64,AA",
    );
    expect(lightbox.textContent).toContain("C:\\pics\\a.bmp");
    // Esc closes it again.
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("composer-lightbox")).toBeNull();
    // A backdrop click also closes it.
    fireEvent.click(screen.getByRole("button", { name: "预览图片 a.bmp" }));
    fireEvent.click(screen.getByTestId("composer-lightbox"));
    expect(screen.queryByTestId("composer-lightbox")).toBeNull();
  });

  it("keeps the remove button from opening the lightbox", () => {
    const onRemoveAttachment = vi.fn();
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        attachments={[
          {
            id: "img",
            path: "C:\\pics\\a.png",
            mime: "image/png",
            src: "data:image/png;base64,AA",
          },
        ]}
        onRemoveAttachment={onRemoveAttachment}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "移除附件 a.png" }));
    expect(onRemoveAttachment).toHaveBeenCalledWith("img");
    expect(screen.queryByTestId("composer-lightbox")).toBeNull();
  });

  describe("drag and drop plus Ctrl+V attachments", () => {
    it("collects every dropped file type and renders images as thumbnails", () => {
      const onAttachFiles = vi.fn();
      const { container } = render(
        <ChatInputCard value="" onChange={() => undefined} onAttachFiles={onAttachFiles} />,
      );
      const card = container.querySelector(".lunac-input-card") as HTMLElement;
      const image = new File(["png"], "shot.png", { type: "image/png" });
      const pdf = new File(["pdf"], "spec.pdf", { type: "application/pdf" });
      const archive = new File(["zip"], "bundle.zip", { type: "application/zip" });

      fireEvent.dragOver(card, { dataTransfer: { types: ["Files"], files: [image] } });
      expect(card.getAttribute("data-dragging")).toBe("true");
      fireEvent.drop(card, { dataTransfer: { types: ["Files"], files: [image, pdf, archive] } });
      expect(card.getAttribute("data-dragging")).toBe("false");

      // Every file type is accepted; nothing is filtered by extension.
      return Promise.resolve().then(async () => {
        await vi.waitFor(() => {
          expect(onAttachFiles).toHaveBeenCalledTimes(1);
        });
        const added = onAttachFiles.mock.calls[0][0] as Array<{
          path: string;
          mime?: string;
        }>;
        expect(added.map((item) => item.path)).toEqual(["shot.png", "spec.pdf", "bundle.zip"]);
        expect(added[0].mime).toBe("image/png");
      });
    });

    it("reads pasted clipboard items and turns images into attachments", async () => {
      const onAttachFiles = vi.fn();
      render(
        <ChatInputCard value="" onChange={() => undefined} onAttachFiles={onAttachFiles} />,
      );
      const textarea = screen.getByRole("textbox", { name: "消息" });
      const image = new File(["png"], "pasted.png", { type: "image/png" });
      fireEvent.paste(textarea, {
        clipboardData: {
          items: [
            { kind: "string", type: "text/plain", getAsFile: () => null },
            { kind: "file", type: "image/png", getAsFile: () => image },
          ],
          files: [image],
          types: ["Files"],
        },
      });
      await vi.waitFor(() => {
        expect(onAttachFiles).toHaveBeenCalledTimes(1);
      });
      const added = onAttachFiles.mock.calls[0][0] as Array<{ path: string; mime?: string }>;
      expect(added).toHaveLength(1);
      expect(added[0].mime).toBe("image/png");
    });

    it("keeps thumbnails and pills in the composer top row with remove buttons", () => {
      const onRemoveAttachment = vi.fn();
      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          attachments={[
            { id: "img", path: "C:\\pics\\a.png", mime: "image/png", src: "data:image/png;base64,AA" },
            { id: "doc", path: "C:\\docs\\report.docx", mime: "application/msword" },
          ]}
          onRemoveAttachment={onRemoveAttachment}
        />,
      );
      const strip = screen.getByTestId("composer-attachments");
      // Top-left strip shares the row with the persona pill on the right.
      const top = strip.closest(".lunac-input-card__top");
      expect(top).not.toBeNull();
      expect(top?.querySelector(".lunac-input-card__persona")).not.toBeNull();
      expect(strip.querySelectorAll("[data-testid='attachment-thumb']")).toHaveLength(1);
      expect(strip.querySelectorAll("[data-testid='attachment-pill']")).toHaveLength(1);

      fireEvent.click(screen.getByRole("button", { name: /移除附件 a\.png/ }));
      expect(onRemoveAttachment).toHaveBeenCalledWith("img");
      fireEvent.click(screen.getByRole("button", { name: /移除附件 report\.docx/ }));
      expect(onRemoveAttachment).toHaveBeenCalledWith("doc");
    });

    it("labels dropped files by extension so non-images become pills", async () => {
      const added = await attachmentsFromFiles(
        [
          new File(["a"], "clip.mp4", { type: "video/mp4" }),
          new File(["b"], "notes.md", { type: "text/markdown" }),
        ],
        1,
      );
      expect(added.map((item) => item.name)).toEqual(["clip.mp4", "notes.md"]);
      expect(isImagePath("clip.mp4")).toBe(false);
      expect(isImagePath("notes.md")).toBe(false);
    });

    it("stages a path-less pasted screenshot so the turn carries an absolute path", async () => {
      const staged = "D:\\Lunac\\cache\\media\\clipboard\\0123456789abcdef.png";
      const bridge = vi.fn().mockResolvedValue(staged);
      (window as unknown as { lunac: unknown }).lunac = { stageClipboardImage: bridge };

      const added = await attachmentsFromFiles(
        [new File(["png-bytes"], "image.png", { type: "image/png" })],
        2,
      );

      expect(bridge).toHaveBeenCalledTimes(1);
      expect(bridge.mock.calls[0][0].mime).toBe("image/png");
      expect(bridge.mock.calls[0][0].data.startsWith("data:image/png;base64,")).toBe(true);
      expect(added[0].path).toBe(staged);
      expect(added[0].name).toBe("image.png");
      // The thumbnail keeps its inline data URL; only the path travels onward.
      expect(added[0].src?.startsWith("data:image/png")).toBe(true);
    });
  });

  it("sends on Enter and keeps Shift+Enter for a newline", () => {
    const onSend = vi.fn();
    render(<ChatInputCard value="line" onChange={() => undefined} onSend={onSend} />);
    const textarea = screen.getByRole("textbox", { name: "消息" });
    fireEvent.keyDown(textarea, { key: "Enter", shiftKey: true });
    expect(onSend).not.toHaveBeenCalled();
    fireEvent.keyDown(textarea, { key: "Enter" });
    expect(onSend).toHaveBeenCalledWith("line");
  });

  it("keeps Send as a queue button and adds Stop while a turn is running", () => {
    const onSend = vi.fn();
    const onStop = vi.fn();
    const { rerender } = render(
      <ChatInputCard value="hello" onChange={() => undefined} onSend={onSend} />,
    );
    const send = screen.getByRole("button", { name: "发送" });
    expect(send.getAttribute("data-queued")).toBe("false");
    fireEvent.click(send);
    expect(onSend).toHaveBeenCalledWith("hello");

    rerender(
      <ChatInputCard
        value="hello"
        onChange={() => undefined}
        running
        onSend={onSend}
        onStop={onStop}
      />,
    );
    // 切片 3：运行中仍可把消息排进待发送队列，发送按钮常驻但转成 queued 语义。
    const queued = screen.getByRole("button", { name: "发送" });
    expect(queued.getAttribute("data-queued")).toBe("true");
    expect(queued.getAttribute("title")).toBe("加入待发送队列");
    fireEvent.click(screen.getByRole("button", { name: "停止" }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("offers filtered slash commands", () => {
    const onChange = vi.fn();
    const { rerender } = render(<ChatInputCard value="/" onChange={onChange} />);
    expect(screen.getAllByRole("option").length).toBeGreaterThan(1);

    rerender(<ChatInputCard value="/ne" onChange={onChange} />);
    const option = screen.getByRole("option", { name: /\/new/ });
    fireEvent.click(option);
    expect(onChange).toHaveBeenCalledWith("[[cmd]]/new[[/cmd]] ");
    expect(matchSlashCommands("/ne").map((command) => command.name)).toEqual(["/new"]);
    expect(matchSlashCommands("/ne extra")).toEqual([]);
  });

  it("opens the palette for a trailing slash anywhere in the input", () => {
    // A token in the middle of prose stays a normal slash.
    expect(matchSlashCommands("/ne extra")).toEqual([]);
    expect(findSlashPalette("hello /ne")).toEqual({ query: "ne", start: 6, prefix: "hello " });
    expect(findSlashPalette("hello /")?.query).toBe("");
    expect(matchSlashCommands("hello /ne").map((command) => command.name)).toEqual(["/new"]);

    const onChange = vi.fn();
    const { rerender } = render(<ChatInputCard value="hello /ne" onChange={onChange} />);
    fireEvent.click(screen.getByRole("option", { name: /\/new/ }));
    // The command replaces the token and keeps the surrounding text intact.
    expect(onChange).toHaveBeenCalledWith("hello [[cmd]]/new[[/cmd]] ");

    rerender(<ChatInputCard value="hello /" onChange={onChange} />);
    const names = screen.getAllByRole("option").map((option) => option.textContent ?? "");
    expect(names.some((name) => name.includes("/mode"))).toBe(true);
    expect(names.some((name) => name.includes("/think"))).toBe(true);
  });

  it("does not send an empty message", () => {
    const onSend = vi.fn();
    render(<ChatInputCard value="   " onChange={() => undefined} onSend={onSend} />);
    expect((screen.getByRole("button", { name: "发送" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
  });

  describe("quote and command chips", () => {
    const quote = {
      id: "quote-t1-1",
      turnId: "t1",
      turnIndex: 2,
      role: "assistant" as const,
      excerpt: "  第三行的结论是：\n先修同步层，再补测试。 ",
    };

    it("renders quote and command chips as removable pills above the textarea", () => {
      const onRemoveQuote = vi.fn();
      const onRemoveCommand = vi.fn();
      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          quotes={[quote]}
          onRemoveQuote={onRemoveQuote}
          commands={[{ id: "cmd-1", command: "/compact" }]}
          onRemoveCommand={onRemoveCommand}
        />,
      );
      const chips = screen.getByTestId("composer-chips");
      expect(chips).toBeTruthy();
      // The chip row sits above the textarea in document order.
      const textarea = screen.getByRole("textbox", { name: "消息" });
      expect(
        chips.compareDocumentPosition(textarea) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();

      const quoteChip = screen.getByTestId("composer-quote-chip");
      expect(quoteChip.getAttribute("data-turn-index")).toBe("2");
      // Whitespace is flattened in the visible label.
      expect(quoteChip.textContent).toContain("第三行的结论是： 先修同步层，再补测试。");
      expect(quoteChip.querySelector("svg")).not.toBeNull();

      fireEvent.click(screen.getByRole("button", { name: /移除引用/ }));
      expect(onRemoveQuote).toHaveBeenCalledWith("quote-t1-1");

      const commandChip = screen.getByTestId("composer-command-chip");
      expect(commandChip.textContent).toContain("/compact");
      fireEvent.click(screen.getByRole("button", { name: "移除命令 /compact" }));
      expect(onRemoveCommand).toHaveBeenCalledWith("cmd-1");
    });

    it("prepends structured turn context when sending with a quote", () => {
      const onSend = vi.fn();
      render(
        <ChatInputCard
          value="帮我继续修"
          onChange={() => undefined}
          onSend={onSend}
          quotes={[
            quote,
            {
              id: "quote-t2-1",
              turnId: "t2",
              turnIndex: 4,
              role: "user",
              excerpt: "改一下同步层",
            },
          ]}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: "发送" }));
      expect(onSend).toHaveBeenCalledTimes(1);
      const sent = onSend.mock.calls[0][0] as string;
      const lines = sent.split("\n");
      expect(lines[0]).toBe(
        '[引用自第 2 轮 AI 回复]: "第三行的结论是： 先修同步层，再补测试。"',
      );
      expect(lines[1]).toBe('[引用自第 4 轮 用户 回复]: "改一下同步层"');
      expect(sent.endsWith("帮我继续修")).toBe(true);
    });

    it("allows sending a quote with an empty composer and prefixes command chips", () => {
      const onSend = vi.fn();
      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          onSend={onSend}
          quotes={[quote]}
          commands={[{ id: "cmd-1", command: "/compact" }]}
        />,
      );
      const send = screen.getByRole("button", { name: "发送" }) as HTMLButtonElement;
      expect(send.disabled).toBe(false);
      fireEvent.click(send);
      const sent = onSend.mock.calls[0][0] as string;
      expect(sent).toContain("[引用自第 2 轮 AI 回复]");
      expect(sent).toContain("/compact");
    });

    it("sends the plain value when no chip is attached", () => {
      const onSend = vi.fn();
      render(<ChatInputCard value="普通消息" onChange={() => undefined} onSend={onSend} />);
      expect(screen.queryByTestId("composer-chips")).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "发送" }));
      expect(onSend).toHaveBeenCalledWith("普通消息");
    });
  });

  describe("dual usage slot and clickable capsules", () => {
    it("renders the 35% / 30% / 35% slot below the textarea and above the toolbar", () => {
      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          tokenUsage={{ used: 25_000, limit: 100_000 }}
          contextUsage={{ used: 60_000, limit: 100_000 }}
        />,
      );
      const bar = screen.getByTestId("composer-usage-bar");
      const textarea = screen.getByRole("textbox", { name: "消息" });
      // The dual slot sits below the composer textarea and above the bottom toolbar.
      expect(
        textarea.compareDocumentPosition(bar) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      const left = screen.getByTestId("composer-usage-left");
      const middle = screen.getByTestId("composer-usage-middle");
      const right = screen.getByTestId("composer-usage-right");
      // Batch 2 / UI-1：左侧槽位是缓存命中率比例，没有 usageDetails 时为 0，
      // 不再拿 `turnTotal / usageLimit`（25%）当进度。
      expect(left.getAttribute("data-percent")).toBe("0");
      expect(right.getAttribute("data-percent")).toBe("60");
      // The middle 30% is intentionally an empty spacer.
      expect(middle.textContent).toBe("");
      expect(left.className).toContain("slot--left");
      expect(middle.className).toContain("slot--middle");
      expect(right.className).toContain("slot--right");
    });

    it("drives the left bar from cacheHitRatio, not turnTotal / usageLimit (Batch 2)", () => {
      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          // turnTotal = 57.5k、limit = 1M → 旧口径只有 6%。新口径是命中率 81%。
          tokenUsage={{ used: 57_500, limit: 1_000_000 }}
          contextUsage={{ used: 60_000, limit: 1_000_000 }}
          usageDetails={{
            inputTokens: 11_000,
            outputTokens: 8_500,
            reasoningTokens: 2_000,
            cacheReadTokens: 46_500,
            cacheHitRatio: 0.809,
          }}
        />,
      );
      const left = screen.getByTestId("composer-usage-left");
      expect(left.getAttribute("data-percent")).toBe("81");
      const fill = left.querySelector(".lunac-input-card__usage-fill") as HTMLElement;
      expect(fill.style.width).toBe("81%");
      const track = left.querySelector('[role="progressbar"]') as HTMLElement;
      expect(track.getAttribute("aria-valuenow")).toBe("81");
      // 右侧上下文条仍按自己的口径算（60k / 1M = 6%）。
      expect(
        screen.getByTestId("composer-usage-right").getAttribute("data-percent"),
      ).toBe("6");
    });

    it("clamps an out-of-range cacheHitRatio and treats a missing one as zero", () => {
      const { unmount } = render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          usageDetails={{ cacheHitRatio: 1.42 }}
        />,
      );
      expect(
        screen.getByTestId("composer-usage-left").getAttribute("data-percent"),
      ).toBe("100");
      unmount();

      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          usageDetails={{ inputTokens: 1_000, outputTokens: 100 }}
        />,
      );
      expect(
        screen.getByTestId("composer-usage-left").getAttribute("data-percent"),
      ).toBe("0");
    });

    it("reveals the left usage capsule and its usage popover", () => {
      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          tokenUsage={{ used: 25_000, limit: 100_000 }}
          usageDetails={{
            inputTokens: 1_200,
            outputTokens: 300,
            reasoningTokens: 64,
            cacheReadTokens: 800,
            cacheHitRatio: 0.42,
            estimatedCost: 0.0123,
            durationMs: 3_200,
          }}
        />,
      );
      // Batch 5 / UI-2：胶囊常驻可点，不再有悬停浮层盖在文字上。
      const capsule = screen.getByTestId("composer-usage-capsule-left");
      expect(capsule.textContent).toBe("用量");
      expect(screen.queryByTestId("composer-usage-popover")).toBeNull();
      fireEvent.click(capsule);
      const popover = screen.getByTestId("composer-usage-popover");
      expect(popover.textContent).toContain("输入");
      expect(popover.textContent).toContain("1.2k");
      expect(popover.textContent).toContain("推理");
      expect(popover.textContent).toContain("64");
      expect(popover.textContent).toContain("缓存命中");
      expect(popover.textContent).toContain("42%");
      expect(popover.textContent).toContain("$0.0123");
      expect(popover.textContent).toContain("3.2s");
    });

    it("hides the usage popover on a second click, outside click and Esc", () => {
      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          tokenUsage={{ used: 25_000, limit: 100_000 }}
        />,
      );
      const capsule = screen.getByTestId("composer-usage-capsule-left");
      fireEvent.click(capsule);
      expect(screen.getByTestId("composer-usage-popover")).toBeTruthy();
      fireEvent.keyDown(document, { key: "Escape" });
      expect(screen.queryByTestId("composer-usage-popover")).toBeNull();

      fireEvent.click(capsule);
      fireEvent.mouseDown(document.body);
      expect(screen.queryByTestId("composer-usage-popover")).toBeNull();

      fireEvent.click(capsule);
      fireEvent.click(capsule);
      expect(screen.queryByTestId("composer-usage-popover")).toBeNull();
    });

    it("sends the usage popover to AI settings → 用量与成本", () => {
      const onOpenUsageSettings = vi.fn();
      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          tokenUsage={{ used: 25_000, limit: 100_000 }}
          onOpenUsageSettings={onOpenUsageSettings}
        />,
      );
      fireEvent.click(screen.getByTestId("composer-usage-capsule-left"));
      const entry = screen.getByTestId("composer-usage-detail-entry");
      expect(entry.textContent).toBe("查看详细用量");
      fireEvent.click(entry);
      expect(onOpenUsageSettings).toHaveBeenCalledTimes(1);
      expect(screen.queryByTestId("composer-usage-popover")).toBeNull();
    });

    it("opens the context tab from the right capsule", () => {
      const onOpenContextTab = vi.fn();
      render(
        <ChatInputCard
          value=""
          onChange={() => undefined}
          contextUsage={{ used: 40_000, limit: 100_000 }}
          onOpenContextTab={onOpenContextTab}
        />,
      );
      const capsule = screen.getByTestId("composer-usage-capsule-right");
      expect(capsule.textContent).toBe("上下文");
      fireEvent.click(capsule);
      expect(onOpenContextTab).toHaveBeenCalledTimes(1);
    });
  });
});

describe("ChatInputCard 占位提示（Batch 5 / UI-1）", () => {
  it("空正文才挂占位，聚焦态由 CSS 收起（`:not(:focus)`）", () => {
    const { rerender } = render(<ChatInputCard value="" onChange={() => undefined} />);
    const editor = screen.getByRole("textbox", { name: "消息" });
    expect(editor.getAttribute("data-placeholder")).toBe("随便问...");
    expect(editor.getAttribute("data-empty")).toBe("true");

    // 有内容时 data-empty 立刻翻成 false，占位不再参与渲染。
    rerender(<ChatInputCard value="写点什么" onChange={() => undefined} />);
    expect(screen.getByRole("textbox", { name: "消息" }).getAttribute("data-empty")).toBe("false");
  });

  it("tokens.css 只在未聚焦的空正文上出占位文字", () => {
    const stylesDir = resolve(__dirname, "../src/renderer/styles");
    const entry = readFileSync(resolve(stylesDir, "tokens.css"), "utf8");
    const css = entry.replace(/@import\s+"([^"]+)";/g, (_match, rel: string) =>
      readFileSync(resolve(stylesDir, rel), "utf8"),
    );
    // 聚焦态（无论有无内容）都不允许占位再叠在光标上。
    expect(css).toContain('.lunac-input-card__editor[data-empty="true"]:not(:focus)::before');
    expect(css).not.toMatch(/\.lunac-input-card__editor\[data-empty="true"\]::before/);
  });
});

describe("ChatInputCard 六行封顶与内部滚动", () => {
  const loadCss = () => {
    const stylesDir = resolve(__dirname, "../src/renderer/styles");
    const entry = readFileSync(resolve(stylesDir, "tokens.css"), "utf8");
    return entry.replace(/@import\s+"([^"]+)";/g, (_match, rel: string) =>
      readFileSync(resolve(stylesDir, rel), "utf8"),
    );
  };

  it("主对话编辑区最大高度锁在 10 行（line-height × 1.5 + padding），超出后内部平滑纵向滚动", () => {
    const css = loadCss();
    const editorRules = Array.from(css.matchAll(/\.lunac-input-card__editor\s*\{([^}]*)\}/g)).map(
      (match) => match[1],
    );
    const base = editorRules.find((body) => body.includes("max-height"));
    expect(base, "缺少 .lunac-input-card__editor 的 max-height 封顶规则").toBeTruthy();
    // Batch 5：主对话 10 行封顶。
    expect(base).toContain("max-height: calc(1.5em * 10 + 12px)");
    expect(base).toContain("overflow-y: auto");
    expect(base).toContain("scroll-behavior: smooth");
    expect(base).toContain("box-sizing: border-box");
    // 禁止局部滚轮样式（统一滚动条只在 tokens.css 全局规则里）。
    expect(base).not.toContain("::-webkit-scrollbar");
  });

  it("侧对话编辑区最大高度锁在 6 行并内部滚动，不拓高输入卡", () => {
    const css = loadCss();
    const sideRule = css.match(
      /\.lunac-input-card--compact-side \.lunac-input-card__editor[^{]*\{([^}]*max-height[^}]*)\}/,
    );
    expect(sideRule, "缺少侧对话编辑区的 max-height 封顶规则").toBeTruthy();
    expect(sideRule?.[1]).toContain("max-height: calc(1.5em * 6 + 8px)");
    expect(sideRule?.[1]).toContain("overflow-y: auto");
    expect(sideRule?.[1]).not.toContain("::-webkit-scrollbar");
  });

  it("粘贴大段多行文本后编辑区仍在 6 行滚动容器内，不靠内联高度撑开输入卡", () => {
    const longText = Array.from({ length: 40 }, (_, index) => `第 ${index + 1} 行`).join("\n");
    render(<ChatInputCard value={longText} onChange={() => undefined} />);
    const editor = screen.getByTestId("composer-editor");
    expect(editor.textContent).toContain("第 40 行");
    expect(editor.getAttribute("style")).toBeNull();
    fireEvent.paste(editor, {
      clipboardData: {
        getData: (type: string) => (type === "text/plain" ? longText : ""),
      },
    });
    expect(editor.getAttribute("style")).toBeNull();
    expect(editor.className).toContain("lunac-input-card__editor");
  });
});

describe("ChatInputCard 内联 @ 引用芯片（2.5-A）", () => {
  const refValue = "把这段改成内联芯片 [[ref]]同步层的冲突要按来源优先级解[[/ref]] 然后补测试";

  it("把引用渲染成正文内部的代码蓝 @ 芯片，正文里不出现 [[ref]]", () => {
    const onChange = vi.fn();
    render(<ChatInputCard value={refValue} onChange={onChange} />);

    const editor = screen.getByRole("textbox", { name: "消息" });
    // 令牌只活在 value 里：界面上永远看不到裸标记。
    expect(editor.textContent).not.toContain("[[ref]]");
    expect(editor.textContent).not.toContain("[[/ref]]");
    expect(editor.textContent).toContain("把这段改成内联芯片");
    expect(editor.textContent).toContain("然后补测试");
    // 输入框上方不再有独立的引用芯片条。
    expect(screen.queryByTestId("composer-inline-refs")).toBeNull();

    const capsule = screen.getByTestId("inline-ref-capsule");
    // 芯片真的在正文内部，与前后文字同行混排。
    expect(editor.contains(capsule)).toBe(true);
    expect(capsule.textContent).toContain("@");
    expect(capsule.textContent).toContain("同步层的冲突要按来源优先级解");

    // 芯片不可被正文编辑拆开，关闭按钮紧贴在芯片内部最右端。
    const chip = capsule.closest("[data-inline-ref]") as HTMLElement;
    expect(chip.className).toContain("lunac-inline-ref");
    expect(chip.getAttribute("contenteditable")).toBe("false");
    const close = screen.getByTestId("inline-ref-close");
    expect(close.textContent).toBe("×");
    expect(chip.contains(close)).toBe(true);
    expect(chip.lastElementChild).toBe(close);

    fireEvent.click(close);
    expect(onChange).toHaveBeenCalledTimes(1);
    const next = String(onChange.mock.calls[0][0]);
    expect(next).not.toContain("[[ref]]");
    expect(next).toContain("然后补测试");
  });

  it("悬停时在芯片正上方浮出完整原文，点击后可就地修改并在失焦时收起", () => {
    const onChange = vi.fn();
    render(<ChatInputCard value={refValue} onChange={onChange} />);
    expect(screen.queryByTestId("inline-ref-popover")).toBeNull();

    const capsule = screen.getByTestId("inline-ref-capsule");
    // React 的 onMouseEnter 由 mouseover 合成，所以这里派发 mouseOver。
    fireEvent.mouseOver(capsule);
    expect(screen.getByTestId("inline-ref-full").textContent).toBe(
      "同步层的冲突要按来源优先级解",
    );

    fireEvent.click(capsule);
    const editor = screen.getByTestId("inline-ref-editor") as HTMLTextAreaElement;
    expect(editor.value).toBe("同步层的冲突要按来源优先级解");
    fireEvent.change(editor, { target: { value: "改好的引用原文" } });
    fireEvent.blur(editor);

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(String(onChange.mock.calls[0][0])).toContain("[[ref]]改好的引用原文[[/ref]]");
    // 失焦即收起编辑框，不再占着输入行。
    expect(screen.queryByTestId("inline-ref-editor")).toBeNull();
  });

  it("引用浮窗用 fixed 定位，父容器的 overflow 裁不到它", () => {
    render(<ChatInputCard value={refValue} onChange={() => undefined} />);
    const capsule = screen.getByTestId("inline-ref-capsule");
    // 锚点是包住胶囊的 `.lunac-inline-ref` 容器：浮窗钉在它正上方。
    const anchor = capsule.closest(".lunac-inline-ref") as HTMLElement;
    anchor.getBoundingClientRect = () =>
      ({
        left: 120,
        top: 640,
        right: 260,
        bottom: 664,
        width: 140,
        height: 24,
        x: 120,
        y: 640,
        toJSON: () => ({}),
      }) as DOMRect;
    fireEvent.mouseOver(capsule);
    const popover = screen.getByTestId("inline-ref-popover");
    // 浮窗脱离父容器裁切框：position fixed + 高 z-index + 按锚点算出的坐标。
    expect(popover.style.position).toBe("fixed");
    expect(Number(popover.style.zIndex)).toBeGreaterThanOrEqual(90);
    expect(popover.style.left).toBe("120px");
    expect(Number.parseFloat(popover.style.bottom)).toBeGreaterThan(0);
  });

  it("在正文光标处插入引用令牌：令牌落在两段文字之间", () => {
    rememberComposerCaret(null);
    const token = inlineReferenceToken("没有可确认的上一轮上下文");
    const value = insertInlineReferenceAtCaret("请解释 这句话", token, 4);
    expect(value).toBe(`请解释 ${token} 这句话`);
    expect(inlineReferencesOf(value)).toEqual(["没有可确认的上一轮上下文"]);
  });

  it("正文 DOM 按顺序序列化回 value，芯片还原成令牌", () => {
    render(<ChatInputCard value={refValue} onChange={() => undefined} />);
    const editor = screen.getByRole("textbox", { name: "消息" });
    expect(serializeInlineEditor(editor)).toBe(refValue);
  });

  it("正文被包进 <div> / <p> 块时按换行序列化，且不吞掉也不重复换行", () => {
    const multi = document.createElement("div");
    multi.innerHTML = "<div>第一行</div><div>第二行</div>";
    expect(serializeInlineEditor(multi)).toBe("第一行\n第二行");

    const paragraph = document.createElement("div");
    paragraph.innerHTML = "<p>甲</p><div>乙</div>";
    expect(serializeInlineEditor(paragraph)).toBe("甲\n乙");

    // 单个块（前面没有内容）不得凭空多出一个开头换行。
    const single = document.createElement("div");
    single.innerHTML = "<div>只有一行</div>";
    expect(serializeInlineEditor(single)).toBe("只有一行");
  });

  it("批次 3：跳转按钮把引用原文交给对话流定位，点击后收起编辑框", () => {
    const onJumpToQuote = vi.fn();
    render(
      <ChatInputCard
        value={refValue}
        onChange={() => undefined}
        onJumpToQuote={onJumpToQuote}
      />,
    );
    const capsule = screen.getByTestId("inline-ref-capsule");
    fireEvent.mouseOver(capsule);
    fireEvent.click(capsule);
    expect(screen.getByTestId("inline-ref-editor")).toBeTruthy();
    fireEvent.click(screen.getByTestId("inline-ref-jump"));
    expect(onJumpToQuote).toHaveBeenCalledWith("同步层的冲突要按来源优先级解");
    expect(screen.queryByTestId("inline-ref-editor")).toBeNull();
  });

  it("批次 3：发给模型的 prompt 把引用展开成可读上下文，绝不带裸 [[ref]] 标签", () => {
    const outgoing = promptTextWithInlineReferences(
      "把这段改成内联芯片 [[ref]]同步层的冲突要按来源优先级解[[/ref]] 然后补测试",
    );
    expect(outgoing).not.toContain("[[ref]]");
    expect(outgoing).not.toContain("[[/ref]]");
    expect(outgoing).toContain("> [引用] 同步层的冲突要按来源优先级解");
    expect(outgoing).toContain("把这段改成内联芯片");
    expect(outgoing).toContain("然后补测试");
  });

  it("批次 3：没有内联引用令牌时 prompt 原样返回", () => {
    expect(promptTextWithInlineReferences("普通问题\n第二行")).toBe("普通问题\n第二行");
  });

  it("批次 3：历史里的引用上下文还原回 @ 令牌，气泡与跳转都不退化", () => {
    const sent =
      "把这段改成内联芯片\n> [引用] 同步层的冲突要按来源优先级解\n\n然后补测试";
    const restored = restoreInlineReferences(sent);
    expect(restored).toContain("[[ref]]同步层的冲突要按来源优先级解[[/ref]]");
    expect(inlineReferencesOf(restored)).toEqual(["同步层的冲突要按来源优先级解"]);
    // 已有令牌的正文原样返回，不会被二次改写。
    expect(restoreInlineReferences(refValue)).toBe(refValue);
    // 普通正文不动。
    expect(restoreInlineReferences("普通问题")).toBe("普通问题");
  });
});

describe("ChatInputCard 附件大小保护与同类型叠卡（Batch 5）", () => {
  const image = (id: string, name: string, extra: Record<string, unknown> = {}) => ({
    id,
    path: `C:\\pics\\${name}`,
    name,
    mime: "image/png",
    src: "data:image/png;base64,AA",
    ...extra,
  });

  it("单文件超过 20 MB 被拦下并给出友好提示，已有附件不受影响", () => {
    expect(ATTACHMENT_MAX_SINGLE_BYTES).toBe(20 * 1024 * 1024);
    expect(ATTACHMENT_MAX_TOTAL_BYTES).toBe(50 * 1024 * 1024);

    const existing = [{ path: "C:\\docs\\keep.txt", name: "keep.txt", size: 1024 }];
    const huge = {
      path: "C:\\docs\\huge.bin",
      name: "huge.bin",
      size: ATTACHMENT_MAX_SINGLE_BYTES + 1,
    };
    const check = validateAttachmentSizes(existing, [huge]);
    expect(check.accepted).toEqual([]);
    expect(check.rejected).toEqual([huge]);
    expect(check.message).toContain("20 MB");
    expect(check.message).toContain("已忽略");
  });

  it("累计超过 50 MB 时只接收还能装下的附件并提示，已有附件保留", () => {
    const existing = [
      { path: "C:\\a.bin", name: "a.bin", size: 45 * 1024 * 1024 },
    ];
    const fits = { path: "C:\\b.bin", name: "b.bin", size: 2 * 1024 * 1024 };
    const over = { path: "C:\\c.bin", name: "c.bin", size: 10 * 1024 * 1024 };
    const check = validateAttachmentSizes(existing, [fits, over]);
    expect(check.accepted).toEqual([fits]);
    expect(check.rejected).toEqual([over]);
    expect(check.message).toContain("50 MB");
    // 刚好装满 50 MB 时不再接受更多。
    expect(
      validateAttachmentSizes(
        [{ path: "C:\\full.bin", name: "full.bin", size: ATTACHMENT_MAX_TOTAL_BYTES }],
        [{ path: "C:\\tiny.txt", name: "tiny.txt", size: 1 }],
      ).accepted,
    ).toEqual([]);
  });

  it("全部附件都在限制内时不产生提示", () => {
    const check = validateAttachmentSizes(
      [],
      [{ path: "C:\\pics\\a.png", name: "a.png", size: 2 * 1024 * 1024 }],
    );
    expect(check.accepted).toHaveLength(1);
    expect(check.rejected).toEqual([]);
    expect(check.message).toBe("");
  });

  it("按类别分组：图片 / 代码 / 文档 / 其它四个桶", () => {
    const groups = groupAttachmentsByCategory([
      { path: "C:\\pics\\a.png" },
      { path: "C:\\src\\a.ts" },
      { path: "C:\\docs\\a.pdf" },
      { path: "C:\\misc\\a.zip" },
      { path: "C:\\pics\\b.png" },
    ]);
    expect(groups.map((group) => group.category)).toEqual([
      "image",
      "code",
      "document",
      "other",
    ]);
    expect(groups[0].items).toHaveLength(2);
  });

  it("三张同类型图片合并为叠卡（×3），悬浮弹出展开窗可逐项移除", async () => {
    const onRemoveAttachment = vi.fn();
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        attachments={[
          image("i1", "a.png"),
          image("i2", "b.png"),
          image("i3", "c.png"),
        ]}
        onRemoveAttachment={onRemoveAttachment}
      />,
    );
    const strip = screen.getByTestId("composer-attachments");
    // 三张图合并成一张叠卡，不再平铺三张。
    expect(strip.querySelectorAll("[data-testid='attachment-stack']")).toHaveLength(1);
    expect(strip.querySelectorAll("[data-testid='attachment-thumb-wrap']")).toHaveLength(0);
    expect(screen.getByTestId("attachment-stack-badge").textContent).toBe("×3");
    // 未悬浮时不渲染展开窗。
    expect(screen.queryByTestId("attachment-stack-popover")).toBeNull();

    const stack = screen.getByTestId("attachment-stack");
    fireEvent.mouseEnter(stack);
    const popover = screen.getByTestId("attachment-stack-popover");
    // 展开窗里完整列出 3 项。
    expect(popover.querySelectorAll("[data-testid='attachment-stack-thumb-wrap']")).toHaveLength(3);
    fireEvent.click(within(popover).getByRole("button", { name: /移除附件 b\.png/ }));
    expect(onRemoveAttachment).toHaveBeenCalledWith("i2");

    // 悬浮展开窗带 180ms 防抖关闭（避免鼠标移向浮窗时闪消）。
    fireEvent.mouseLeave(stack);
    await waitFor(() => expect(screen.queryByTestId("attachment-stack-popover")).toBeNull());
  });

  it("点击带 path 的附件卡片在文件管理器中打开其位置", () => {
    const onRevealAttachment = vi.fn();
    render(
      <ChatInputCard
        value=""
        onChange={() => undefined}
        attachments={[{ id: "doc", path: "C:\\docs\\report.docx", name: "report.docx" }]}
        onRevealAttachment={onRevealAttachment}
      />,
    );
    fireEvent.click(screen.getByTestId("attachment-pill"));
    expect(onRevealAttachment).toHaveBeenCalledWith("C:\\docs\\report.docx");
  });
});
