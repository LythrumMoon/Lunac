/**
 * Top-left preview menu groups (「文件」/「面板」). The trigger and its panel are
 * welded into one shape so opening a group never covers its own button.
 */

import type { Dispatch, ReactNode, SetStateAction } from "react";

import { ActionIcon, ACTION_LABELS, MenuGroupIcon } from "./previewIcons";
import { parentDirectory } from "./previewModel";
import {
  PREVIEW_MENU_ACTIONS,
  PREVIEW_MENU_LABELS,
  type PreviewAction,
  type PreviewMenuGroup,
  type PreviewSideChatBinding,
} from "./previewTypes";
import type { PreviewTab } from "./TabBar";

export interface PreviewMenuGroupProps {
  group: PreviewMenuGroup;
  openMenu: PreviewMenuGroup | null;
  setOpenMenu: Dispatch<SetStateAction<PreviewMenuGroup | null>>;
  activeTab: PreviewTab;
  projectRoot: string;
  sideChat?: PreviewSideChatBinding;
  sideChatOpen: boolean;
  sidebarVisible: boolean;
  terminalVisible: boolean;
  computerUseActive: boolean;
  worktreeActive: boolean;
  worktreeBadgeCount: number;
  worktreeRunningCount: number;
  worktreeConflictCount: number;
  setSidebarVisible: Dispatch<SetStateAction<boolean>>;
  toggleTerminal: () => void;
  openComputerUse: () => void;
  openWorktreeTab: () => void;
  openSideChat: () => void;
  openContextTab: () => void;
  closeTab: (id: string) => void;
  openFile: (path: string, title?: string) => void;
  revealPath: (path: string) => void;
  setTreeReloadToken: Dispatch<SetStateAction<number>>;
  setNewFilePrompt: Dispatch<SetStateAction<{ parent: string } | null>>;
  setNewFileName: Dispatch<SetStateAction<string>>;
}

export function PreviewMenuGroupView({
  group,
  openMenu,
  setOpenMenu,
  activeTab,
  projectRoot,
  sideChat,
  sideChatOpen,
  sidebarVisible,
  terminalVisible,
  computerUseActive,
  worktreeActive,
  worktreeBadgeCount,
  worktreeRunningCount,
  worktreeConflictCount,
  setSidebarVisible,
  toggleTerminal,
  openComputerUse,
  openWorktreeTab,
  openSideChat,
  openContextTab,
  closeTab,
  openFile: _openFile,
  revealPath,
  setTreeReloadToken,
  setNewFilePrompt,
  setNewFileName,
}: PreviewMenuGroupProps): ReactNode {
  /**
   * 文件操作 sub-list, rendered inside the 文件 dropdown so it can never cover
   * the button that opened it. Each row acts and folds the menu back up.
   */
  const fileOpsPanel = () => (
    <div className="lunac-preview-menu__sublist" data-testid="preview-file-ops-menu">
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        onClick={() => {
          const base = parentDirectory(activeTab.target || projectRoot || "");
          setOpenMenu(null);
          setNewFileName("untitled.txt");
          setNewFilePrompt({ parent: base });
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="new-file" />
        </span>
        <span className="lunac-preview-menu__item-label">新建文件</span>
      </button>
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        onClick={() => {
          setOpenMenu(null);
          window.dispatchEvent(new CustomEvent("lunac:preview-save-active"));
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="save" />
        </span>
        <span className="lunac-preview-menu__item-label">保存</span>
      </button>
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        onClick={() => {
          setOpenMenu(null);
          setTreeReloadToken((token) => token + 1);
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="refresh" />
        </span>
        <span className="lunac-preview-menu__item-label">刷新</span>
      </button>
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        disabled={!activeTab.target}
        onClick={() => {
          setOpenMenu(null);
          window.dispatchEvent(new CustomEvent("lunac:preview-save-active"));
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="locate" />
        </span>
        <span className="lunac-preview-menu__item-label">定位当前文件</span>
      </button>
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        disabled={!activeTab.target}
        onClick={() => {
          setOpenMenu(null);
          revealPath(activeTab.target || "");
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="reveal" />
        </span>
        <span className="lunac-preview-menu__item-label">在资源管理器中打开</span>
      </button>
    </div>
  );

  /**
   * One dropdown row: SVG icon + short label, plus an active indicator. Every
   * item performs its action and closes the menu — no state can stay stuck open
   * behind the button the user just pressed.
   */
  const menuItem = (action: PreviewAction) => {
    const active =
      action === "file"
        ? sidebarVisible
        : action === "terminal"
          ? terminalVisible
          : action === "session"
            ? computerUseActive
            : action === "worktrees"
              ? worktreeActive
              : action === "side-chat"
                ? sideChatOpen
                : activeTab.kind === "context";
    const close = () => setOpenMenu(null);
    const onSelect = () => {
      switch (action) {
        case "file":
          setSidebarVisible((value) => !value);
          break;
        case "terminal":
          toggleTerminal();
          break;
        case "session":
          openComputerUse();
          break;
        case "worktrees":
          openWorktreeTab();
          break;
        case "side-chat":
          if (sideChatOpen) {
            closeTab(activeTab.id);
          } else {
            openSideChat();
          }
          break;
        case "context":
          openContextTab();
          break;
      }
      close();
    };
    const badge =
      action === "worktrees" && worktreeBadgeCount > 0 ? (
        <span
          className="lunac-preview-menu__badge"
          data-testid="worktree-badge-item"
          title={`${worktreeRunningCount} 个运行中 · ${worktreeConflictCount} 个冲突`}
        >
          {worktreeBadgeCount}
        </span>
      ) : null;
    return (
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        aria-label={ACTION_LABELS[action]}
        aria-current={active ? "true" : undefined}
        data-active={active ? "true" : "false"}
        data-action={action}
        onClick={onSelect}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action={action} />
        </span>
        <span className="lunac-preview-menu__item-label">{ACTION_LABELS[action]}</span>
        {badge}
        <span className="lunac-preview-menu__item-check" aria-hidden="true">
          {active ? (
            <svg
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.4"
              strokeLinecap="round"
              strokeLinejoin="round"
            >
              <path d="M5 12.5l4.5 4.5L19 7" />
            </svg>
          ) : null}
        </span>
      </button>
    );
  };

    const actions = PREVIEW_MENU_ACTIONS[group].filter(
      (action) => action !== "side-chat" || Boolean(sideChat),
    );
    // 「文件」组不靠 actions 支撑：它的内容是 fileOpsPanel() 的纯文件操作。
    if (actions.length === 0 && group !== "files") {
      return null;
    }
    const open = openMenu === group;
    const label = PREVIEW_MENU_LABELS[group];
    return (
      <div
        className="lunac-preview-menu"
        data-group={group}
        data-open={open ? "true" : "false"}
        key={group}
      >
        <button
          type="button"
          className="lunac-preview-menu__trigger"
          aria-label={label}
          aria-haspopup="menu"
          aria-expanded={open}
          title={label}
          onClick={() => setOpenMenu((current) => (current === group ? null : group))}
        >
          <MenuGroupIcon group={group} />
          <span className="lunac-preview-menu__trigger-label">{label}</span>
          {group === "panels" && worktreeBadgeCount > 0 ? (
            <span
              className="lunac-preview-menu__badge"
              data-testid="worktree-badge"
              title={`${worktreeRunningCount} 个运行中 · ${worktreeConflictCount} 个冲突`}
            >
              {worktreeBadgeCount}
            </span>
          ) : null}
          <svg
            className="lunac-preview-menu__caret"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2.2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9.5l6 6 6-6" />
          </svg>
        </button>
        {open ? (
          <div
            className="lunac-preview-menu__panel"
            role="menu"
            aria-label={label}
            data-testid={`preview-menu-${group}`}
          >
            {actions.map((action) => {
              const item = menuItem(action);
              return item ? (
                <div className="lunac-preview-menu__row" key={action}>
                  {item}
                </div>
              ) : null;
            })}
            {group === "files" ? fileOpsPanel() : null}
          </div>
        ) : null}
      </div>
    );
}
