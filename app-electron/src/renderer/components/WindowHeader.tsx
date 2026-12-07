/**
 * 40px frameless drag strip with the unified pin / minimize / close controls.
 * Port of the Flutter plugin-window title bar (`LunacPluginWindowControls`).
 */

import type { ReactNode } from "react";

import { HoverRevealButton } from "./HoverRevealButton";

export interface WindowHeaderProps {
  title?: string;
  pinned?: boolean;
  onTogglePin?: () => void;
  onMinimize?: () => void;
  onClose?: () => void;
  /** Optional left-side content (breadcrumb, icon). */
  leading?: ReactNode;
  /** Optional right-side actions rendered before the window controls. */
  actions?: ReactNode;
}

function Icon({ children }: { children: ReactNode }) {
  return (
    <svg
      width="15"
      height="15"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

function PinIcon({ filled }: { filled: boolean }) {
  return (
    <Icon>
      <path d="M12 17v5" />
      <path d="M5 3h14" />
      <path d="M7 3l1.2 7L5 13h14l-3.2-3L17 3" fill={filled ? "currentColor" : "none"} />
    </Icon>
  );
}

function MinimizeIcon() {
  return (
    <Icon>
      <path d="M5 12h14" />
    </Icon>
  );
}

function CloseIcon() {
  return (
    <Icon>
      <path d="M6 6l12 12" />
      <path d="M18 6L6 18" />
    </Icon>
  );
}

export function windowControlKind(): string {
  return globalThis.window?.lunac?.windowKind ?? "chat";
}

/**
 * Window controls must never render disabled. Renderer props take precedence,
 * but every Electron surface also has a preload fallback so a missing callback
 * is not mistaken for an unsupported action.
 */
export function WindowHeader({
  title = "",
  pinned = false,
  onTogglePin,
  onMinimize,
  onClose,
  leading,
  actions,
}: WindowHeaderProps) {
  const kind = windowControlKind();
  const togglePin =
    onTogglePin ??
    (() => {
      void globalThis.window?.lunac?.togglePinWindow?.(kind)?.catch(() => undefined);
    });
  const minimize =
    onMinimize ??
    (() => {
      void globalThis.window?.lunac?.minimizeWindow?.(kind)?.catch(() => undefined);
    });
  const close =
    onClose ??
    (() => {
      void globalThis.window?.lunac?.closeWindow?.(kind)?.catch(() => undefined);
    });

  return (
    <header className="lunac-window-header" data-pinned={pinned ? "true" : "false"}>
      {leading ? <div className="lunac-window-header__leading">{leading}</div> : null}
      <span className="lunac-window-header__title" title={title}>
        {title}
      </span>
      {actions ? <div className="lunac-window-header__actions">{actions}</div> : null}
      <div className="lunac-window-header__controls">
        <HoverRevealButton
          icon={<PinIcon filled={pinned} />}
          label="置顶"
          tooltip={pinned ? "取消置顶" : "置顶"}
          active={pinned}
          lockedExpanded={false}
          onPressed={togglePin}
        />
        <HoverRevealButton
          icon={<MinimizeIcon />}
          label="最小化"
          tooltip="最小化"
          onPressed={minimize}
        />
        <HoverRevealButton
          icon={<CloseIcon />}
          label="关闭"
          tooltip="关闭"
          hoverIconColor="var(--lunac-danger)"
          hoverLabelColor="var(--lunac-danger)"
          onPressed={close}
        />
      </div>
    </header>
  );
}
