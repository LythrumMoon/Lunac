/**
 * Wave 2 Track 2A · 方案 B：右缘 36px 极细磁吸栏（WorkstationRail）。
 *
 * 聊天主窗最右缘一条贯穿上下的暗玻璃竖条，取代原先悬浮割裂的 `> 预览`
 * 拉杆。四枚极简线性 SVG 图标常驻可点：
 *   文件预览 / 上下文 / 知识空间 / 长期记忆
 *
 * 交互：第一个图标（文件预览）开关整个工作站（工作台区域的显示 / 隐藏）；
 * 其余图标 = 展开工作站并切到该标签页；底部按钮只开关工作站里的
 * 「上下文」标签页，不控制工作站的开启和关闭。高亮只表示工作站内该标签页
 * 正在前台。
 * 零 Emoji、零硬编码色值（全部走 `--lunac-*` 变量）、零原生控件。
 */

import type { ReactNode } from "react";

/** 磁吸栏上的四个入口，与工作站里的特别标签页一一对应。 */
export type WorkstationRailTab = "files" | "context" | "knowledge" | "memory";

export interface WorkstationRailProps {
  /** 右侧工作站是否已经展开。 */
  open: boolean;
  /** 工作站当前激活的特别标签页；`null` 表示不在任何特别标签页。 */
  activeTab?: WorkstationRailTab | null;
  /** 已挂载的知识空间资料数，> 0 时在知识空间图标上点一枚微光点。 */
  knowledgeCount?: number;
  /** 点击图标：展开工作站并切到该标签页。 */
  onSelectTab: (tab: WorkstationRailTab) => void;
  /** 有全局搜索时右键直达，沿用原拉杆的右键手势。 */
  onOpenSearch?: () => void;
  /** 开关工作站里的「上下文」标签页（磁吸栏底部的独立按钮）；不传则不显示。 */
  onToggleContextTab?: () => void;
}

interface RailItem {
  tab: WorkstationRailTab;
  label: string;
  hint: string;
  icon: ReactNode;
}

/** 16×16 线性图标：统一 viewBox / 线宽，靠 `currentColor` 跟随激活态。 */
function RailIcon({ children }: { children: ReactNode }) {
  return (
    <svg
      width="16"
      height="16"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

/** 四项顺序固定：文件 → 上下文 → 知识 → 记忆。每条 path 互不复用。 */
const RAIL_ITEMS: readonly RailItem[] = [
  {
    tab: "files",
    label: "文件预览",
    hint: "打开文件预览工作站",
    icon: (
      <RailIcon>
        <path d="M13.5 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8.5z" />
        <path d="M13.5 3v5.5H19" />
        <path d="M8.5 13h7" />
        <path d="M8.5 16.5h4.5" />
      </RailIcon>
    ),
  },
  {
    tab: "context",
    label: "上下文",
    hint: "打开上下文工作站",
    icon: (
      <RailIcon>
        <path d="M12 3.5 20 8l-8 4.5L4 8z" />
        <path d="M4 12l8 4.5 8-4.5" />
        <path d="M4 16l8 4.5 8-4.5" />
      </RailIcon>
    ),
  },
  {
    tab: "knowledge",
    label: "知识空间",
    hint: "打开知识空间工作站",
    icon: (
      <RailIcon>
        <path d="M4 4.5h6a3 3 0 0 1 3 3V20a2.5 2.5 0 0 0-2.5-2.5H4z" />
        <path d="M20 4.5h-6a3 3 0 0 0-3 3V20a2.5 2.5 0 0 1 2.5-2.5H20z" />
      </RailIcon>
    ),
  },
  {
    tab: "memory",
    label: "长期记忆",
    hint: "打开长期记忆工作站",
    icon: (
      <RailIcon>
        <circle cx="12" cy="12" r="8" />
        <path d="M12 7.5V12l3 1.8" />
      </RailIcon>
    ),
  },
];

export function WorkstationRail({
  open,
  activeTab = null,
  knowledgeCount = 0,
  onSelectTab,
  onOpenSearch,
  onToggleContextTab,
}: WorkstationRailProps) {
  const contextShown = open && activeTab === "context";
  return (
    <div
      className="lunac-workstation-rail"
      data-testid="workstation-rail"
      data-open={open ? "true" : "false"}
      role="toolbar"
      aria-orientation="vertical"
      aria-label="工作站磁吸栏"
    >
      {RAIL_ITEMS.map((item) => {
        const active = open && activeTab === item.tab;
        return (
          <button
            key={item.tab}
            type="button"
            className="lunac-workstation-rail__button"
            data-testid={`workstation-rail-${item.tab}`}
            data-tab={item.tab}
            data-active={active ? "true" : "false"}
            aria-label={item.label}
            aria-pressed={active}
            aria-controls="lunac-chat-preview"
            title={item.hint}
            onClick={() => onSelectTab(item.tab)}
            onContextMenu={(event) => {
              if (!onOpenSearch) {
                return;
              }
              event.preventDefault();
              onOpenSearch();
            }}
          >
            {item.icon}
            {item.tab === "knowledge" && knowledgeCount > 0 ? (
              <span className="lunac-workstation-rail__dot" aria-hidden="true" />
            ) : null}
          </button>
        );
      })}
      {onToggleContextTab ? (
        <button
          type="button"
          className="lunac-workstation-rail__button lunac-workstation-rail__context-toggle"
          data-testid="workstation-rail-context-toggle"
          data-active={contextShown ? "true" : "false"}
          aria-label={contextShown ? "隐藏上下文标签页" : "显示上下文标签页"}
          aria-pressed={contextShown}
          title={contextShown ? "隐藏上下文标签页" : "显示上下文标签页"}
          onClick={onToggleContextTab}
        >
          <RailIcon>
            <rect x="3.5" y="5" width="17" height="14" rx="2" />
            <path d="M14.5 5v14" />
          </RailIcon>
        </button>
      ) : null}
    </div>
  );
}