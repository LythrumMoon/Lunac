/**
 * Global Settings window (EM-16): 常规 / 风格 / 搜索 / 插件 / AI categories with
 * the live-preview Appearance pane.
 */

import { useEffect, useState, type ReactNode } from "react";

import { AiSettingsWindow, type AiSettingsWindowProps } from "./AiSettingsWindow";
import { AppearancePane, type AppearancePaneProps } from "./AppearancePane";
import { ConfigBackupCard, type ConfigBackupClient } from "./ConfigBackupCard";
import {
  appendUpdatingOverlayLog,
  setUpdatingOverlay,
  updatingStateFromProgress,
  UpdatingOverlayHost,
} from "./UpdatingOverlay";

export type SettingsCategory = "general" | "appearance" | "search" | "plugins" | "ai";

export const SETTINGS_CATEGORIES: ReadonlyArray<{ id: SettingsCategory; label: string }> = [
  { id: "general", label: "常规" },
  { id: "appearance", label: "风格" },
  { id: "search", label: "搜索" },
  { id: "plugins", label: "插件" },
];

export interface SettingsWindowProps {
  initialCategory?: SettingsCategory;
  onClose?: () => void;
  appearance?: AppearancePaneProps;
  aiSettings?: AiSettingsWindowProps;
  aiContent?: ReactNode;
  generalContent?: ReactNode;
  searchContent?: ReactNode;
  pluginsContent?: ReactNode;
  /** 「个人配置备份与恢复」卡片所需的后端连接（缺省时卡片仍展示但按钮提示未就绪）。 */
  daemonClient?: ConfigBackupClient | null;
}

export function SettingsWindow({
  initialCategory = "general",
  onClose,
  appearance = {},
  aiSettings = {},
  aiContent,
  generalContent,
  searchContent,
  pluginsContent,
  daemonClient = null,
}: SettingsWindowProps) {
  const [category, setCategory] = useState<SettingsCategory>(initialCategory);

  // Hot-Update V2：设置窗自己订阅热更新进度广播；只要任一宿主挂载，一旦进入
  // 热更新或点击「立即重启」就会立刻拉起全窗进度覆盖层。
  useEffect(() => {
    const off = window.lunac?.onUpdatingProgress?.((payload) => {
      const next = updatingStateFromProgress(payload);
      if (!next) {
        setUpdatingOverlay(null);
        return;
      }
      setUpdatingOverlay(next);
      if (payload.detail) {
        appendUpdatingOverlayLog(payload.detail);
      }
    });
    return () => {
      off?.();
    };
  }, []);

  const placeholder = (title: string, body: string) => (
    <section className="lunac-settings-pane">
      <header className="lunac-settings-pane__head">
        <h2>{title}</h2>
      </header>
      <div className="lunac-settings-pane__body">
        <div className="lunac-settings-empty">{body}</div>
      </div>
    </section>
  );

  const content: Record<SettingsCategory, ReactNode> = {
    general: (
      <>
        {generalContent ?? placeholder("常规", "启动、热键与更新")}
        <ConfigBackupCard client={daemonClient} />
      </>
    ),
    appearance: <AppearancePane {...appearance} />,
    search: searchContent ?? placeholder("搜索", "默认搜索引擎"),
    plugins: pluginsContent ?? placeholder("插件", "已安装插件与市场"),
    ai: aiContent ?? <AiSettingsWindow {...aiSettings} />,
  };

  return (
    <section className="lunac-settings-window" aria-label="设置">
      <header className="lunac-settings-window__head">
        {onClose ? (
          <button
            type="button"
            className="lunac-settings-window__back"
            aria-label="关闭设置"
            onClick={onClose}
          >
            <svg
              width="16"
              height="16"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M19 12H5M12 19l-7-7 7-7" />
            </svg>
          </button>
        ) : null}
        <span className="lunac-settings-window__title">设置</span>
        <span className="lunac-settings-pane__spacer" />
      </header>
      <div className="lunac-settings-window__body">
        <nav className="lunac-settings-nav" aria-label="设置分类">
          {SETTINGS_CATEGORIES.map((item) => (
            <button
              key={item.id}
              type="button"
              className="lunac-settings-nav__item"
              data-active={category === item.id ? "true" : "false"}
              aria-current={category === item.id ? "page" : undefined}
              onClick={() => setCategory(item.id)}
            >
              {item.label}
            </button>
          ))}
        </nav>
        <div className="lunac-settings-window__content" data-category={category}>
          {content[category]}
        </div>
      </div>
      <UpdatingOverlayHost />
    </section>
  );
}
