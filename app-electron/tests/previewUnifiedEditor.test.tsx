// @vitest-environment jsdom
/**
 * Batch P2: unified preview workspace.
 *
 *  · the red-box path bar collapses three rows into one 34px row: searchable
 *    path field, faint inline file-size chip and two linear icon actions;
 *  · the purple-box editor is themed straight from Lunac CSS variables, so the
 *    Monaco surface merges with the preview instead of sitting in a black box;
 *  · `TextFilePreview` never renders the old duplicated header again.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { TextFilePreview } from "../src/renderer/windows/preview/TextFilePreview";
import { WorkspacePathBar } from "../src/renderer/windows/preview/WorkspacePathBar";
import {
  LUNAC_MONACO_THEME,
  applyLunacMonacoTheme,
  buildLunacMonacoThemeData,
  normalizeColor,
  subscribeLunacMonacoTheme,
  type ReadCssVar,
} from "../src/renderer/windows/preview/monacoTheme";
import type { MonacoModule } from "../src/renderer/windows/preview/MonacoFileView";

afterEach(cleanup);

const DARK_VARS: Record<string, string> = {
  "--lunac-background": "#16181b",
  "--lunac-surface": "rgb(27, 30, 34)",
  "--lunac-surface-raised": "#222429",
  "--lunac-divider": "rgba(207, 200, 187, 0.14)",
  "--lunac-text": "#f2f1ee",
  "--lunac-text-muted": "rgba(139, 142, 146, 1)",
  "--lunac-accent": "#cfc8bb",
  "--lunac-syntax-keyword": "#569cd6",
  "--lunac-syntax-string": "#ce9178",
  "--lunac-syntax-number": "#b5cea8",
  "--lunac-syntax-comment": "#6a9955",
  "--lunac-syntax-function": "#dcdcaa",
  "--lunac-syntax-type": "#4ec9b0",
  "--lunac-syntax-variable": "#9cdcfe",
  "--lunac-syntax-operator": "#d4d4d4",
};

const LIGHT_VARS: Record<string, string> = {
  ...DARK_VARS,
  "--lunac-background": "#faf9f7",
  "--lunac-surface": "rgb(255, 255, 255)",
  "--lunac-surface-raised": "#f2f1ee",
  "--lunac-divider": "rgba(22, 24, 27, 0.12)",
  "--lunac-text": "#16181b",
  "--lunac-text-muted": "rgb(110, 114, 120)",
  "--lunac-accent": "#3b6ef0",
};

function reader(vars: Record<string, string>): ReadCssVar {
  return (name) => vars[name] ?? "";
}

const HEX = /^#([0-9a-f]{6}|[0-9a-f]{8})$/i;

describe("normalizeColor", () => {
  it("turns rgb()/rgba()/#hex into Monaco-legal hex colours", () => {
    expect(normalizeColor("rgb(27, 30, 34)", "#000000")).toBe("#1b1e22");
    expect(normalizeColor("rgba(207, 200, 187, 0.14)", "#000000")).toBe("#cfc8bb24");
    expect(normalizeColor("#cfc8bb80", "#000000")).toBe("#cfc8bb80");
    expect(normalizeColor("#abc", "#000000")).toBe("#aabbcc");
  });

  it("falls back when the value is unusable", () => {
    expect(normalizeColor("", "#16181b")).toBe("#16181b");
    expect(normalizeColor("not-a-colour", "#16181b")).toBe("#16181b");
    expect(normalizeColor("", "")).toBe("#000000");
  });
});

describe("buildLunacMonacoThemeData", () => {
  it("builds a vs-dark theme from dark Lunac variables", () => {
    const theme = buildLunacMonacoThemeData(reader(DARK_VARS));
    expect(theme.base).toBe("vs-dark");
    // rgb() variables are normalised into Monaco's hex format.
    expect(theme.colors["editor.background"]).toBe("#1b1e22");
    expect(theme.colors["editorGutter.background"]).toBe(theme.colors["editor.background"]);

    for (const [key, value] of Object.entries(theme.colors)) {
      expect(HEX.test(value), `${key} = ${value}`).toBe(true);
    }
    for (const rule of theme.rules) {
      if (rule.foreground) {
        expect(HEX.test(rule.foreground), `${rule.token} = ${rule.foreground}`).toBe(true);
      }
    }
  });

  it("builds a light theme from light Lunac variables", () => {
    const theme = buildLunacMonacoThemeData(reader(LIGHT_VARS));
    expect(theme.base).toBe("vs");
    expect(theme.colors["editor.background"]).toBe("#ffffff");
    expect(theme.colors["editor.foreground"]).toBe("#16181b");
    // A light surface must not produce an invisible selection.
    expect(theme.colors["editor.selectionBackground"]).toBeTruthy();
  });

  it("includes the core syntax rules", () => {
    const theme = buildLunacMonacoThemeData(reader(DARK_VARS));
    const tokens = theme.rules.map((rule) => rule.token);
    for (const token of [
      "comment",
      "keyword",
      "string",
      "number",
      "type",
      "function",
      "variable",
      "operator",
      "delimiter",
    ]) {
      expect(tokens).toContain(token);
    }
    const keyword = theme.rules.find((rule) => rule.token === "keyword");
    expect(keyword?.foreground).toBe("#569cd6");
    const comment = theme.rules.find((rule) => rule.token === "comment");
    expect(comment?.foreground).toBe("#6a9955");
    expect(comment?.fontStyle).toBe("italic");
  });

  it("configures line numbers, current line, selection, guides and brackets", () => {
    const theme = buildLunacMonacoThemeData(reader(DARK_VARS));
    for (const key of [
      "editorLineNumber.foreground",
      "editorLineNumber.activeForeground",
      "editor.lineHighlightBackground",
      "editor.selectionBackground",
      "editorIndentGuide.background1",
      "editorIndentGuide.activeBackground1",
      "editorBracketMatch.background",
      "editorBracketMatch.border",
    ]) {
      expect(theme.colors[key], key).toBeTruthy();
    }
    // Gutter and surface share one colour: no black box seam.
    expect(theme.colors["editor.background"]).toBe(theme.colors["editorGutter.background"]);
    expect(theme.colors["editor.lineHighlightBackground"]).not.toBe(theme.colors["editor.background"]);
  });

  it("survives a completely empty variable set", () => {
    const theme = buildLunacMonacoThemeData(() => "");
    expect(theme.base).toBe("vs-dark");
    expect(HEX.test(theme.colors["editor.background"])).toBe(true);
  });
});

describe("applyLunacMonacoTheme / subscribeLunacMonacoTheme", () => {
  function fakeMonaco() {
    const defineTheme = vi.fn();
    const setTheme = vi.fn();
    const monaco = {
      editor: { defineTheme, setTheme },
    } as unknown as MonacoModule;
    return { monaco, defineTheme, setTheme };
  }

  it("defines and activates the Lunac theme", () => {
    const { monaco, defineTheme, setTheme } = fakeMonaco();
    applyLunacMonacoTheme(monaco);
    expect(defineTheme).toHaveBeenCalledTimes(1);
    expect(defineTheme.mock.calls[0][0]).toBe(LUNAC_MONACO_THEME);
    expect(setTheme).toHaveBeenCalledWith(LUNAC_MONACO_THEME);
  });

  it("re-applies the theme when the root theme attributes change", async () => {
    const { monaco, defineTheme, setTheme } = fakeMonaco();
    const unsubscribe = subscribeLunacMonacoTheme(monaco);
    expect(setTheme).toHaveBeenCalledTimes(1);

    document.documentElement.setAttribute("data-theme", "light");
    await waitFor(() => expect(defineTheme.mock.calls.length).toBeGreaterThan(1));
    expect(setTheme).toHaveBeenLastCalledWith(LUNAC_MONACO_THEME);

    unsubscribe();
    const calls = defineTheme.mock.calls.length;
    document.documentElement.setAttribute("data-theme", "dark");
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(defineTheme.mock.calls.length).toBe(calls);
    document.documentElement.removeAttribute("data-theme");
  });
});

describe("WorkspacePathBar single row", () => {
  it("shows the inline size chip and both icon actions", () => {
    const onReload = vi.fn();
    const onRevealInFolder = vi.fn();
    render(
      <WorkspacePathBar
        path="D:/work/lunac/a.ts"
        workspaceRoot="D:/work/lunac"
        fileSize="94 KB"
        onReload={onReload}
        onRevealInFolder={onRevealInFolder}
        onOpenPath={() => undefined}
        onSearchWorkspaceFiles={async () => []}
      />,
    );

    expect(screen.getByTestId("text-file-preview-size").textContent).toBe("94 KB");

    const reload = screen.getByRole("button", { name: "重新载入" });
    const reveal = screen.getByRole("button", { name: "在文件夹中显示" });
    expect(reload.getAttribute("title")).toBe("重新载入");
    expect(reveal.getAttribute("title")).toBe("在文件夹中显示");
    // Icon-only actions: no text label leaks into the button.
    expect(reload.textContent).toBe("");
    expect(reveal.textContent).toBe("");
    expect(reload.querySelector("svg")).toBeTruthy();
    expect(reveal.querySelector("svg")).toBeTruthy();

    fireEvent.click(reload);
    fireEvent.click(reveal);
    expect(onReload).toHaveBeenCalledTimes(1);
    expect(onRevealInFolder).toHaveBeenCalledTimes(1);
  });

  it("hides the actions when no callbacks are wired", () => {
    render(<WorkspacePathBar path="D:/work/lunac/a.ts" workspaceRoot="D:/work/lunac" />);
    expect(screen.queryByRole("button", { name: "重新载入" })).toBeNull();
    expect(screen.queryByRole("button", { name: "在文件夹中显示" })).toBeNull();
    // The row itself still renders, read-only.
    const input = screen.getByTestId("preview-path-input") as HTMLInputElement;
    expect(input.value).toBe("D:/work/lunac/a.ts");
    expect(input.readOnly).toBe(true);
  });

  it("disables both actions when no file is resolved yet", () => {
    render(
      <WorkspacePathBar
        path=""
        fileSize=""
        actionDisabled
        onReload={() => undefined}
        onRevealInFolder={() => undefined}
      />,
    );
    expect(
      (screen.getByRole("button", { name: "重新载入" }) as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(
      (screen.getByRole("button", { name: "在文件夹中显示" }) as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(screen.queryByTestId("text-file-preview-size")).toBeNull();
  });

  it("offers one row only: field plus actions, no second header", () => {
    const { container } = render(
      <WorkspacePathBar
        path="D:/work/lunac/a.ts"
        fileSize="1.5 KB"
        onReload={() => undefined}
        onRevealInFolder={() => undefined}
      />,
    );
    const bar = screen.getByTestId("preview-path-bar");
    expect(container.firstElementChild).toBe(bar);
    expect(bar.querySelectorAll("input")).toHaveLength(1);
    expect(bar.querySelectorAll("button")).toHaveLength(2);
    expect(container.querySelector(".lunac-text-preview__bar")).toBeNull();
  });
});

describe("TextFilePreview unified header", () => {
  const readFileStub = ({ content, size }: { content: string; size: number }) =>
    async () => ({ kind: "text" as const, content, size, truncated: false });

  it("renders exactly one path row and drops the duplicated header", async () => {
    render(
      <TextFilePreview
        path="D:/cc/app.ts"
        workspace="D:/cc"
        workspaceRoot="D:/cc"
        onOpenPath={() => undefined}
        onSearchWorkspaceFiles={async () => []}
        readFile={readFileStub({ content: "const a = 1;", size: 12 })}
      />,
    );
    await waitFor(() => expect(screen.getByTestId("monaco-fallback")).toBeTruthy());
    expect(document.querySelector(".lunac-text-preview__bar")).toBeNull();
    expect(screen.getAllByTestId("preview-path-bar")).toHaveLength(1);
    expect(screen.getByTestId("text-file-preview-size").textContent).toBe("12 B");
  });

  it("reloads and reveals through the icon actions", async () => {
    const revealInFolder = vi.fn(async () => true);
    (window as unknown as { lunac?: unknown }).lunac = { revealInFolder };
    const readFile = vi.fn(readFileStub({ content: "{}", size: 2 }));
    try {
      render(<TextFilePreview path="E:/model/a.json" readFile={readFile} />);
      await waitFor(() => expect(screen.getByTestId("monaco-fallback")).toBeTruthy());
      const readsBefore = readFile.mock.calls.length;

      fireEvent.click(screen.getByRole("button", { name: "重新载入" }));
      await waitFor(() => expect(readFile.mock.calls.length).toBeGreaterThan(readsBefore));

      fireEvent.click(screen.getByRole("button", { name: "在文件夹中显示" }));
      await waitFor(() => expect(revealInFolder).toHaveBeenCalledTimes(1));
      expect(revealInFolder).toHaveBeenCalledWith("E:/model/a.json");
    } finally {
      delete (window as unknown as { lunac?: unknown }).lunac;
    }
  });
});
