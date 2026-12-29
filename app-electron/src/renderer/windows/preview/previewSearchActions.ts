/** Routing of one universal-search result click inside the preview workspace. */

import type { Dispatch, SetStateAction } from "react";

import type { BuiltinCommandId, UniversalSearchItem } from "../../components/UniversalSearch";
import { WORKSPACE_TAB, type PreviewSideChatRequest } from "./previewTypes";
import type { PreviewTab } from "./TabBar";

export interface PreviewSearchSelectionContext {
  activeTab: PreviewTab;
  openFile: (path: string, title?: string) => void;
  openSideChat: (request?: PreviewSideChatRequest) => void;
  openTerminal: () => void;
  openUrlTab: (url: string) => void;
  setTabs: Dispatch<SetStateAction<PreviewTab[]>>;
  setActiveId: Dispatch<SetStateAction<string>>;
  onOpenSession?: (sessionId: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenPicker?: () => void;
  onRunSearchCommand?: (command: BuiltinCommandId) => void;
}

/**
 * One universal-search result: side chats open their own tab, sessions defer to
 * the host, files/diffs open in the workspace and commands run the built-in
 * shortcuts (Review / 打开文件 / 终端 / 浏览器).
 */
export function handlePreviewSearchSelect(
  item: UniversalSearchItem,
  context: PreviewSearchSelectionContext,
): void {
  const {
    activeTab,
    openFile,
    openSideChat,
    openTerminal,
    openUrlTab,
    setTabs,
    setActiveId,
    onOpenSession,
    onOpenDiff,
    onOpenPicker,
    onRunSearchCommand,
  } = context;

  if (item.source === "side-chat" && item.sideChatId) {
    openSideChat({ sessionId: item.sideChatId });
    return;
  }
  if (item.source === "session" && item.sessionId) {
    onOpenSession?.(item.sessionId);
    return;
  }
  if (item.source === "file" && item.path) {
    openFile(item.path);
    return;
  }
  if (item.source === "hunk" && item.path) {
    if (onOpenDiff) {
      onOpenDiff(item.path, item.line);
    } else {
      openFile(item.path);
    }
    return;
  }
  if (item.source !== "command" || !item.command) {
    return;
  }
  if (onRunSearchCommand) {
    onRunSearchCommand(item.command);
    return;
  }
  switch (item.command) {
    case "review":
      setTabs((current) =>
        current.some((tab) => tab.kind === "workspace")
          ? current
          : [{ ...WORKSPACE_TAB }, ...current.map((tab) => ({ ...tab }))],
      );
      setActiveId(WORKSPACE_TAB.id);
      break;
    case "open-file":
      onOpenPicker?.();
      break;
    case "terminal":
      openTerminal();
      break;
    case "browser": {
      const target = activeTab.target;
      if (!target) {
        break;
      }
      openUrlTab(target);
      break;
    }
    case "side-question":
      break;
    default:
      break;
  }
}
