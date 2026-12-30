/**
 * 底栏「+」按钮与「添加上下文」菜单。
 */

import type { ChatInputCardProps } from "./composerProps";

export interface AddContextMenuProps {
  open: boolean;
  value: string;
  onChange: (value: string) => void;
  onToggle: () => void;
  onClose: () => void;
  onAddAttachment?: ChatInputCardProps["onAddAttachment"];
  onAddProject?: ChatInputCardProps["onAddProject"];
  onAttachFiles?: ChatInputCardProps["onAttachFiles"];
  onOpenKnowledge?: ChatInputCardProps["onOpenKnowledge"];
  onOpenMemory?: ChatInputCardProps["onOpenMemory"];
  onOpenArena?: ChatInputCardProps["onOpenArena"];
}

export function AddContextMenu({
  open,
  value,
  onChange,
  onToggle,
  onClose,
  onAddAttachment,
  onAddProject,
  onAttachFiles,
  onOpenKnowledge,
  onOpenMemory,
  onOpenArena,
}: AddContextMenuProps) {
  return (
        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__icon-button"
            data-active={open ? "true" : "false"}
            aria-label="添加上下文"
            aria-expanded={open}
            title="添加上下文（文件 / 文件夹 / 最近下载 / 屏幕 / 知识空间 / 记忆 / 对照）"
            onClick={onToggle}
          >
            <svg
              width="15"
              height="15"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <path d="M12 5v14" />
              <path d="M5 12h14" />
            </svg>
          </button>
          {open ? (
            <div className="lunac-add-ctx-menu" role="menu" aria-label="添加上下文">
              <div className="lunac-add-ctx-menu__title">添加上下文</div>
              <button
                type="button"
                role="menuitem"
                className="lunac-add-ctx-menu__item"
                onClick={() => {
                  onClose();
                  onAddAttachment?.();
                }}
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
                </svg>
                <span>文件</span>
              </button>
              {onAddProject ? (
                <button
                  type="button"
                  role="menuitem"
                  className="lunac-add-ctx-menu__item"
                  onClick={() => {
                    onClose();
                    onAddProject();
                  }}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M3 6h7l2 2h9v11H3z" />
                  </svg>
                  <span>文件夹</span>
                </button>
              ) : null}
              <button
                type="button"
                role="menuitem"
                className="lunac-add-ctx-menu__item"
                onClick={async () => {
                  onClose();
                  try {
                    const list = (await window.lunac?.downloads?.list?.()) ?? [];
                    const latest = list.find((item) => item.savePath) ?? list[0];
                    if (latest?.savePath && onAttachFiles) {
                      onAttachFiles([{ path: latest.savePath }]);
                    } else if (latest) {
                      onChange(`${value ? `${value}\n` : ""}[最近下载] ${latest.filename}\n`);
                    }
                  } catch {
                    // Ignore when downloads API is unavailable.
                  }
                }}
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M12 3v12" />
                  <path d="M7 10l5 5l5-5" />
                  <path d="M5 20h14" />
                </svg>
                <span>最近下载</span>
              </button>
              <button
                type="button"
                role="menuitem"
                className="lunac-add-ctx-menu__item"
                onClick={async () => {
                  onClose();
                  try {
                    const handshake = await window.lunac?.getDaemon?.();
                    if (handshake?.port) {
                      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/screenshot/active-window`, {
                        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
                      });
                      if (res.ok) {
                        const cap = (await res.json()) as { path?: string; title?: string };
                        if (cap?.path && onAttachFiles) {
                          onAttachFiles([{ path: cap.path }]);
                          return;
                        }
                      }
                    }
                  } catch {
                    // Fallback to text prompt.
                  }
                  onChange(`${value ? `${value}\n` : ""}[请查看当前屏幕窗口并结合视觉模型分析]\n`);
                }}
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <rect x="2" y="3" width="20" height="14" rx="2" />
                  <path d="M8 21h8M12 17v4" />
                </svg>
                <span>当前窗口</span>
              </button>
              <div className="lunac-add-ctx-menu__sep" />
              {onOpenKnowledge ? (
                <button
                  type="button"
                  role="menuitem"
                  className="lunac-add-ctx-menu__item"
                  onClick={() => {
                    onClose();
                    onOpenKnowledge();
                  }}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20" />
                    <path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z" />
                  </svg>
                  <span>知识空间</span>
                </button>
              ) : null}
              {onOpenMemory ? (
                <button
                  type="button"
                  role="menuitem"
                  className="lunac-add-ctx-menu__item"
                  onClick={() => {
                    onClose();
                    onOpenMemory();
                  }}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <circle cx="12" cy="12" r="3" />
                    <path d="M12 3v3M12 18v3M3 12h3M18 12h3" />
                  </svg>
                  <span>长期记忆</span>
                </button>
              ) : null}
              {onOpenArena ? (
                <button
                  type="button"
                  role="menuitem"
                  className="lunac-add-ctx-menu__item"
                  onClick={() => {
                    onClose();
                    onOpenArena();
                  }}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <rect x="3" y="4" width="7" height="16" rx="1.5" />
                    <rect x="14" y="4" width="7" height="16" rx="1.5" />
                  </svg>
                  <span>双模型对照</span>
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
  );
}
