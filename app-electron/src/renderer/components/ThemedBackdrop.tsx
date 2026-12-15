/**
 * Shared bottom-layer backdrop for the three surfaces that may carry the user's
 * background picture (launcher results, Music, AI chat flow).
 *
 * It subscribes to `themeStore`, so blur / opacity / image edits made in the
 * standalone theme-editor window repaint here live. Without a picture it costs
 * nothing and renders `null`.
 *
 * Every rule lives in `styles/tokens.css` (`.lunac-themed-backdrop*`); this file
 * carries no colour literal of its own.
 */

import { useEffect, useState } from "react";

import { themeStore, type BackgroundSettings } from "../stores/themeStore";

export interface ThemedBackdropProps {
  /** Extra class for the per-surface tuning (radius, inset, scrim strength). */
  className?: string;
  /** Test hook, e.g. `music` / `chat` / `launcher-results`. */
  scope?: string;
}

export function readBackdropSettings(): BackgroundSettings {
  return themeStore.backgroundSettings;
}

/** Live background settings, shared by the backdrop and its host surface. */
export function useBackdropSettings(): BackgroundSettings {
  const [settings, setSettings] = useState<BackgroundSettings>(() =>
    readBackdropSettings(),
  );

  useEffect(() => themeStore.subscribe(() => setSettings(readBackdropSettings())), []);

  return settings;
}

export function ThemedBackdrop({ className, scope }: ThemedBackdropProps) {
  const settings = useBackdropSettings();

  if (!settings.image) {
    return null;
  }

  return (
    <div
      className={
        className ? `lunac-themed-backdrop ${className}` : "lunac-themed-backdrop"
      }
      data-testid="themed-backdrop"
      data-scope={scope ?? ""}
      aria-hidden="true"
    >
      <div
        className="lunac-themed-backdrop__image"
        data-testid="themed-backdrop-image"
        style={{ backgroundImage: `url("${settings.image}")` }}
      />
      <div className="lunac-themed-backdrop__scrim" />
    </div>
  );
}