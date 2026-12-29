/**
 * SVG-only icon set for the preview menus. Every glyph is an inline `<svg>`;
 * the panel never falls back to emoji.
 */

import type { ReactNode } from "react";

import type { PreviewAction, PreviewMenuGroup } from "./previewTypes";

export type PreviewFileIcon =
  | "new-file"
  | "save"
  | "refresh"
  | "locate"
  | "reveal";

type PreviewIconKey = PreviewAction | PreviewFileIcon;

/** 每个菜单项一枚专属语义图标；任意两项不得复用同一条 path。 */
export function ActionIcon({ action }: { action: PreviewIconKey }) {
  const paths: Record<PreviewIconKey, ReactNode> = {
    file: (
      <>
        <path d="M3 7.5A1.5 1.5 0 0 1 4.5 6h4l1.8 2.2h8.7A1.5 1.5 0 0 1 20.5 9.7v8.3a1.5 1.5 0 0 1-1.5 1.5H4.5A1.5 1.5 0 0 1 3 18z" />
        <path d="M3 10.5h17.5" />
      </>
    ),
    terminal: (
      <>
        <rect x="3" y="4.5" width="18" height="15" rx="2" />
        <path d="M7.5 10l2.5 2.5L7.5 15" />
        <path d="M12.5 15h4.5" />
      </>
    ),
    session: (
      <>
        <rect x="2.5" y="4" width="19" height="12.5" rx="2" />
        <path d="M9 20.5h6" />
        <path d="M12 16.5v4" />
      </>
    ),
    "new-file": (
      <>
        <path d="M13.5 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h6" />
        <path d="M13.5 3L18 7.5h-3.5A1 1 0 0 1 13.5 3z" />
        <path d="M17.5 14.5v6M14.5 17.5h6" />
      </>
    ),
    save: (
      <>
        <path d="M5 4h11l3 3v13H5z" />
        <path d="M8.5 4v5h6V4" />
        <path d="M8.5 20v-5.5h7V20" />
      </>
    ),
    refresh: (
      <>
        <path d="M19.5 12a7.5 7.5 0 1 1-2.4-5.5" />
        <path d="M19.5 4.5V10h-5.2" />
      </>
    ),
    locate: (
      <>
        <circle cx="11" cy="11" r="6" />
        <path d="M11 8v6M8 11h6" />
        <path d="M15.6 15.6L20 20" />
      </>
    ),
    reveal: (
      <>
        <path d="M3 8.5V6.5A1.5 1.5 0 0 1 4.5 5h4l1.8 2.2h8.7A1.5 1.5 0 0 1 20.5 9v1.5" />
        <path d="M3 9.5h18l-1.6 8.2a1.5 1.5 0 0 1-1.5 1.3H6.1a1.5 1.5 0 0 1-1.5-1.3z" />
        <path d="M10 13.5h4" />
      </>
    ),
    "side-chat": (
      <>
        <rect x="2.5" y="4" width="19" height="16" rx="2" />
        <path d="M14 4v16" />
        <path d="M5.5 9.5h5M5.5 13h3.5" />
      </>
    ),
    context: (
      <>
        <path d="M4 5h16" />
        <path d="M4 10h10" />
        <path d="M4 15h13" />
        <path d="M4 20h7" />
      </>
    ),
    worktrees: (
      <>
        <circle cx="6" cy="6" r="2.2" />
        <circle cx="18" cy="6" r="2.2" />
        <circle cx="12" cy="18" r="2.2" />
        <path d="M8.2 6h7.6" />
        <path d="M7.1 8l3.7 7.8" />
        <path d="M16.9 8l-3.7 7.8" />
      </>
    ),
  };
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths[action]}
    </svg>
  );
}

export const ACTION_LABELS: Record<PreviewAction, string> = {
  file: "文件树",
  terminal: "终端",
  session: "计算机使用",
  "side-chat": "侧对话",
  context: "上下文",
  worktrees: "并行",
};

/** Icon for a top-left dropdown group (SVG only, never an emoji). */
export function MenuGroupIcon({ group }: { group: PreviewMenuGroup }) {
  const paths: Record<PreviewMenuGroup, ReactNode> = {
    files: (
      <>
        <path d="M3 7.5A1.5 1.5 0 0 1 4.5 6h4l1.8 2.2h8.7A1.5 1.5 0 0 1 20.5 9.7v8.3a1.5 1.5 0 0 1-1.5 1.5H4.5A1.5 1.5 0 0 1 3 18z" />
        <path d="M3 10.5h17.5" />
      </>
    ),
    panels: (
      <>
        <rect x="3" y="4.5" width="18" height="15" rx="2" />
        <path d="M3 9.5h18" />
        <path d="M10 9.5v10" />
      </>
    ),
  };
  return (
    <svg
      className="lunac-preview-menu__trigger-icon"
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths[group]}
    </svg>
  );
}
