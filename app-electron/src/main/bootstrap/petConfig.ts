/**
 * Pet window config sanitising and pet host URL resolution.
 */
import { type DaemonHandshake } from "../daemon";
import { type PetWindowConfig } from "../petWindow";


/** Where `lunac-daemon` serves `pet/host.html` (token-guarded, Live2D included). */
export function petHostUrl(handshake: DaemonHandshake | null): string | null {
  if (!handshake) {
    return null;
  }
  return `http://127.0.0.1:${handshake.port}/api/pet/host.html?token=${encodeURIComponent(handshake.token)}`;
}

export function sanitizePetConfig(raw: unknown): PetWindowConfig {
  if (!raw || typeof raw !== "object") {
    return {};
  }
  const source = raw as Record<string, unknown>;
  const config: PetWindowConfig = {};
  const number = (key: "winW" | "winH" | "winX" | "winY" | "offsetX" | "offsetY"): void => {
    const value = source[key];
    if (typeof value === "number" && Number.isFinite(value)) {
      config[key] = Math.round(value);
    }
  };
  const flag = (key: "clickThrough" | "topmost" | "visible"): void => {
    if (typeof source[key] === "boolean") {
      config[key] = source[key] as boolean;
    }
  };
  number("winW");
  number("winH");
  number("winX");
  number("winY");
  number("offsetX");
  number("offsetY");
  // B-PET-1: live transforms and debug parameters were dropped here, so a
  // console slider move never reached the Live2D window. Keep them finite and
  // unrounded (`scale` needs its decimals; `rotation` is degrees).
  for (const key of ["scale", "rotation"] as const) {
    const value = source[key];
    if (typeof value === "number" && Number.isFinite(value)) {
      config[key] = value;
    }
  }
  flag("clickThrough");
  flag("topmost");
  flag("visible");
  if (typeof source.model === "string") {
    config.model = source.model;
  }
  if (typeof source.image === "string") {
    config.image = source.image;
  }
  // 切片 1：循环动作 / 动作链 ID 也是快照的一部分，隐藏后重新显示要原样续上。
  for (const key of ["activeLoopMotionId", "activeLoopChainId"] as const) {
    const value = source[key];
    if (typeof value === "string") {
      config[key] = value;
    }
  }
  // Daemon-derived model data (`config_with_extra_motions`) must reach the
  // page too: without `extraMotions` / `extraExpressions` / `idleMotions` /
  // `hotkeys` the mounted model loses its motions and enabled hotkey effects.
  const listKeys = [
    "extraMotions",
    "extraExpressions",
    "pinnedParams",
    "idleMotions",
    "motionList",
    "hotkeys",
  ] as const;
  for (const key of listKeys) {
    const value = source[key];
    if (Array.isArray(value)) {
      config[key] = value;
    }
  }
  const mapKeys = [
    "chains",
    "motionChains",
    "paramAliases",
    "debugPins",
    "expressions",
  ] as const;
  for (const key of mapKeys) {
    const value = source[key];
    if (value && typeof value === "object") {
      config[key] = value as Record<string, unknown>;
    }
  }
  const rawParams = source.params;
  if (rawParams && typeof rawParams === "object" && !Array.isArray(rawParams)) {
    const params: Record<string, number> = {};
    for (const [name, value] of Object.entries(rawParams as Record<string, unknown>)) {
      if (typeof value === "number" && Number.isFinite(value)) {
        params[name] = value;
      }
    }
    if (Object.keys(params).length > 0) {
      config.params = params;
    }
  }
  return config;
}
