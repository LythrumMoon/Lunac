/**
 * Perched launcher mascot with a feline-habit finite state machine.
 *
 * Modes (configured in Settings -> 风格):
 * - "off": hidden (0% CPU/GPU)
 * - "cat": sleek midnight-black shorthair cat (default)
 * - "neko-girl": pixel-art black-cat girl counterpart
 *
 * States: idle_blink | focus_alert | stretch | loaf_sleep | groom_paw | pet_purr | launch_hop
 *
 * L8 keeps the mascot on a calm biological rhythm: every sprite cycle lasts
 * 2.8s-3.6s (about 0.5s-0.7s per frame), idle actions are randomized every
 * 20-35s, ear perks while typing repeat every 8-12s, and 90s without activity
 * curls the cat into loaf_sleep with one gentle cycle every 20s.
 */

import { useEffect, useRef, useState, type CSSProperties } from "react";

import catIdleUrl from "../../assets/mascot-cat.png";
import catFocusSheet from "../../assets/mascot-cat-focus.png";
import catGroomSheet from "../../assets/mascot-cat-groom.png";
import catSleepSheet from "../../assets/mascot-cat-sleep.png";
import catStretchSheet from "../../assets/mascot-cat-stretch.png";
import girlIdleSheet from "../../assets/mascot-girl-idle.webp";
import girlFocusSheet from "../../assets/mascot-girl-focus.webp";
import girlSleepSheet from "../../assets/mascot-girl-sleep.webp";
import girlStretchSheet from "../../assets/mascot-girl-stretch.webp";

export type MascotMode = "off" | "cat" | "neko-girl";
export type MascotState =
  | "idle_blink"
  | "focus_alert"
  | "stretch"
  | "loaf_sleep"
  | "groom_paw"
  | "pet_purr"
  | "launch_hop";

export const MASCOT_STORAGE_KEY = "lunac.mascot.mode";

/** Calm biological rhythm windows shared by the mascot timers and its tests. */
export const MASCOT_RHYTHM = {
  /** Idle mascot performs one single-cycle action inside this window. */
  idleActionMinMs: 20_000,
  idleActionMaxMs: 35_000,
  /** While typing, a subtle ear-perk response repeats inside this window. */
  typingPerkMinMs: 8_000,
  typingPerkMaxMs: 12_000,
  /** After this much inactivity the mascot curls into loaf_sleep. */
  sleepAfterMs: 90_000,
  /** In loaf_sleep one gentle cycle replays this often. */
  sleepCycleMs: 20_000,
  /** Heart puff lifetime after a direct pet. */
  heartMs: 900,
} as const;

/** Every animated sprite cycle stays inside this calm window. */
export const MASCOT_CALM_CYCLE_MIN_MS = 2_800;
export const MASCOT_CALM_CYCLE_MAX_MS = 3_600;

/**
 * 4-frame sheets get 2.8s (0.7s/frame) and 6-frame sheets get 3.6s
 * (0.6s/frame), so every cycle sits in the 2.8s-3.6s calm range.
 */
export function mascotCycleDurationMs(frames: number): number {
  return frames >= 6 ? MASCOT_CALM_CYCLE_MAX_MS : MASCOT_CALM_CYCLE_MIN_MS;
}

export interface MascotSheetConfig {
  url: string;
  frames: number;
  width: number;
  height: number;
  durationMs: number;
}

export function getMascotSheetConfig(
  mode: Exclude<MascotMode, "off">,
  state: MascotState,
): MascotSheetConfig {
  if (mode === "neko-girl") {
    switch (state) {
      case "focus_alert":
      case "launch_hop":
        return { url: girlFocusSheet, frames: 4, width: 100, height: 56, durationMs: mascotCycleDurationMs(4) };
      case "stretch":
        return { url: girlStretchSheet, frames: 4, width: 100, height: 56, durationMs: mascotCycleDurationMs(4) };
      case "loaf_sleep":
      case "pet_purr":
        return { url: girlSleepSheet, frames: 4, width: 100, height: 56, durationMs: mascotCycleDurationMs(4) };
      case "groom_paw":
      default:
        return { url: girlIdleSheet, frames: 6, width: 100, height: 56, durationMs: mascotCycleDurationMs(6) };
    }
  }
  switch (state) {
    case "focus_alert":
    case "launch_hop":
      return { url: catFocusSheet, frames: 4, width: 80, height: 56, durationMs: mascotCycleDurationMs(4) };
    case "stretch":
      return { url: catStretchSheet, frames: 4, width: 80, height: 56, durationMs: mascotCycleDurationMs(4) };
    case "loaf_sleep":
      return { url: catSleepSheet, frames: 4, width: 80, height: 56, durationMs: mascotCycleDurationMs(4) };
    case "groom_paw":
    case "pet_purr":
      return { url: catGroomSheet, frames: 4, width: 80, height: 56, durationMs: mascotCycleDurationMs(4) };
    default:
      // Match exact 80x56 box of animated states so idle <-> active never jumps size.
      return { url: catIdleUrl, frames: 1, width: 80, height: 56, durationMs: mascotCycleDurationMs(1) };
  }
}

export function readMascotMode(): MascotMode {
  try {
    const raw = window.localStorage.getItem(MASCOT_STORAGE_KEY);
    if (raw === "off" || raw === "cat" || raw === "neko-girl") {
      return raw;
    }
  } catch {
    // ignore storage failures in headless tests
  }
  return "cat";
}

export function writeMascotMode(mode: MascotMode): void {
  try {
    window.localStorage.setItem(MASCOT_STORAGE_KEY, mode);
    window.dispatchEvent(new CustomEvent("lunac:mascot-mode", { detail: mode }));
  } catch {
    // ignore
  }
}

export interface CatMascotProps {
  focused?: boolean;
  typing?: boolean;
  launchPulse?: number;
  visible?: boolean;
  modeOverride?: MascotMode;
}

function randomBetween(min: number, max: number): number {
  return min + Math.random() * (max - min);
}

export function CatMascot({
  focused = false,
  typing = false,
  launchPulse = 0,
  visible = true,
  modeOverride,
}: CatMascotProps) {
  const [mode, setMode] = useState<MascotMode>(() => modeOverride ?? readMascotMode());
  const [state, setState] = useState<MascotState>("idle_blink");
  const [bouncing, setBouncing] = useState(false);
  const [heartVisible, setHeartVisible] = useState(false);
  const [animPlaying, setAnimPlaying] = useState(false);
  const [animRunId, setAnimRunId] = useState(0);
  const lastActivityRef = useRef<number>(Date.now());
  const prevStateRef = useRef<MascotState>("idle_blink");
  const playTimerRef = useRef<number | null>(null);
  const bounceTimerRef = useRef<number | null>(null);
  const heartTimerRef = useRef<number | null>(null);
  const petTimerRef = useRef<number | null>(null);
  const restartRhythmRef = useRef<(() => void) | null>(null);

  const clearTimer = (ref: { current: number | null }) => {
    if (ref.current !== null) {
      window.clearTimeout(ref.current);
      ref.current = null;
    }
  };

  const triggerOneShot = (durationMs: number) => {
    clearTimer(playTimerRef);
    setAnimRunId((n) => n + 1);
    setAnimPlaying(true);
    playTimerRef.current = window.setTimeout(() => {
      setAnimPlaying(false);
      playTimerRef.current = null;
    }, durationMs);
  };

  const transitionTo = (next: MascotState, withBounce = false, playMs = 0) => {
    const changed = prevStateRef.current !== next;
    if (changed) {
      prevStateRef.current = next;
      setState(next);
    }
    if (withBounce) {
      setBouncing(true);
      clearTimer(bounceTimerRef);
      bounceTimerRef.current = window.setTimeout(() => {
        setBouncing(false);
        bounceTimerRef.current = null;
      }, 180);
    }
    if (playMs > 0) {
      triggerOneShot(playMs);
    } else if (changed) {
      clearTimer(playTimerRef);
      setAnimPlaying(false);
    }
  };

  useEffect(() => {
    return () => {
      clearTimer(playTimerRef);
      clearTimer(bounceTimerRef);
      clearTimer(heartTimerRef);
      clearTimer(petTimerRef);
    };
  }, []);

  useEffect(() => {
    if (modeOverride !== undefined) {
      setMode(modeOverride);
      return;
    }
    const onModeChange = (event: Event) => {
      const detail = (event as CustomEvent<MascotMode>).detail;
      if (detail === "off" || detail === "cat" || detail === "neko-girl") {
        setMode(detail);
      }
    };
    window.addEventListener("lunac:mascot-mode", onModeChange);
    return () => window.removeEventListener("lunac:mascot-mode", onModeChange);
  }, [modeOverride]);

  // Biological rhythm: calm idle actions, gentle typing perks, loaf sleep.
  useEffect(() => {
    if (mode === "off" || !visible) {
      return;
    }

    let disposed = false;
    const timers = new Set<number>();
    const later = (callback: () => void, delayMs: number) => {
      const timer = window.setTimeout(() => {
        timers.delete(timer);
        if (!disposed) {
          callback();
        }
      }, delayMs);
      timers.add(timer);
      return timer;
    };
    const clearAll = () => {
      for (const timer of timers) {
        window.clearTimeout(timer);
      }
      timers.clear();
    };

    const focusCycleMs = getMascotSheetConfig(mode, "focus_alert").durationMs;

    if (typing) {
      // Typing is activity: perk ears once, then repeat gently every 8-12s.
      lastActivityRef.current = Date.now();
      const waking = prevStateRef.current === "loaf_sleep";
      transitionTo("focus_alert", waking, focusCycleMs);
      const scheduleEarPerk = () => {
        later(() => {
          if (prevStateRef.current === "focus_alert") {
            lastActivityRef.current = Date.now();
            transitionTo("focus_alert", false, focusCycleMs);
          }
          scheduleEarPerk();
        }, randomBetween(MASCOT_RHYTHM.typingPerkMinMs, MASCOT_RHYTHM.typingPerkMaxMs));
      };
      scheduleEarPerk();
      return () => {
        disposed = true;
        clearAll();
      };
    }

    if (prevStateRef.current === "focus_alert") {
      transitionTo("idle_blink", false, 0);
    }
    if (focused) {
      // Focus perks ears once on entry, but does not count as forever-activity.
      lastActivityRef.current = Date.now();
      transitionTo("focus_alert", false, focusCycleMs);
    }

    const idleCycleMs = getMascotSheetConfig(mode, "idle_blink").durationMs;
    const stretchCycleMs = getMascotSheetConfig(mode, "stretch").durationMs;
    const groomCycleMs = getMascotSheetConfig(mode, "groom_paw").durationMs;
    const sleepCycleMs = getMascotSheetConfig(mode, "loaf_sleep").durationMs;

    const scheduleSleepCycle = () => {
      later(() => {
        if (prevStateRef.current !== "loaf_sleep") {
          return;
        }
        triggerOneShot(sleepCycleMs);
        scheduleSleepCycle();
      }, MASCOT_RHYTHM.sleepCycleMs);
    };

    const scheduleNext = () => {
      const idleMs = Date.now() - lastActivityRef.current;
      const untilSleep = Math.max(0, MASCOT_RHYTHM.sleepAfterMs - idleMs + 25);
      // Wake exactly when 90s of inactivity is reached, otherwise keep the
      // randomized 20-35s biological beat.
      const delay = Math.min(
        randomBetween(MASCOT_RHYTHM.idleActionMinMs, MASCOT_RHYTHM.idleActionMaxMs),
        untilSleep,
      );
      later(() => {
        const currentIdle = Date.now() - lastActivityRef.current;
        if (currentIdle >= MASCOT_RHYTHM.sleepAfterMs) {
          if (prevStateRef.current !== "loaf_sleep") {
            transitionTo("loaf_sleep", false, sleepCycleMs);
            scheduleSleepCycle();
          }
          return;
        }
        if (prevStateRef.current === "loaf_sleep") {
          transitionTo("idle_blink", false, 0);
        }
        if (prevStateRef.current !== "pet_purr" && prevStateRef.current !== "launch_hop") {
          const roll = Math.random();
          if (roll < 0.7) {
            // 70%: one gentle blink / tail-sway cycle, staying in idle.
            transitionTo("idle_blink", false, idleCycleMs);
          } else if (roll < 0.9) {
            // 20%: stretch.
            transitionTo("stretch", false, stretchCycleMs);
            later(() => {
              if (prevStateRef.current === "stretch") {
                transitionTo("idle_blink", false, 0);
              }
            }, stretchCycleMs);
          } else {
            // 10%: groom.
            transitionTo("groom_paw", false, groomCycleMs);
            later(() => {
              if (prevStateRef.current === "groom_paw") {
                transitionTo("idle_blink", false, 0);
              }
            }, groomCycleMs);
          }
        }
        scheduleNext();
      }, delay);
    };

    scheduleNext();
    restartRhythmRef.current = () => {
      clearAll();
      scheduleNext();
    };

    return () => {
      disposed = true;
      clearAll();
      restartRhythmRef.current = null;
    };
  }, [focused, typing, mode, visible]);

  useEffect(() => {
    if (mode === "off" || !visible || launchPulse <= 0) {
      return;
    }
    lastActivityRef.current = Date.now();
    transitionTo("launch_hop", true, getMascotSheetConfig(mode, "launch_hop").durationMs);
    const timer = window.setTimeout(() => {
      transitionTo(focused ? "focus_alert" : "idle_blink", false, 0);
    }, getMascotSheetConfig(mode, "launch_hop").durationMs);
    return () => window.clearTimeout(timer);
  }, [launchPulse, focused, mode, visible]);

  if (mode === "off") {
    return null;
  }

  const handlePet = () => {
    lastActivityRef.current = Date.now();
    restartRhythmRef.current?.();
    const purrCycleMs = getMascotSheetConfig(mode, "pet_purr").durationMs;
    clearTimer(petTimerRef);
    transitionTo("pet_purr", true, purrCycleMs);
    setHeartVisible(true);
    clearTimer(heartTimerRef);
    heartTimerRef.current = window.setTimeout(() => {
      setHeartVisible(false);
      heartTimerRef.current = null;
    }, MASCOT_RHYTHM.heartMs);
    petTimerRef.current = window.setTimeout(() => {
      petTimerRef.current = null;
      transitionTo(focused || typing ? "focus_alert" : "idle_blink", false, 0);
    }, purrCycleMs);
  };

  const sheetConfig = getMascotSheetConfig(mode, state);
  const totalSheetWidth = sheetConfig.width * sheetConfig.frames;

  return (
    <div
      className="lunac-mascot"
      data-mode={mode}
      data-state={state}
      data-frames={sheetConfig.frames}
      data-bounce={bouncing ? "true" : "false"}
      data-paused={visible && animPlaying ? "false" : "true"}
      onClick={handlePet}
      title={mode === "neko-girl" ? "黑猫少女挂件（点击互动）" : "黑猫挂件（点击互动）"}
      aria-hidden="true"
      style={{ width: sheetConfig.width, height: sheetConfig.height }}
    >
      {heartVisible ? <span className="lunac-mascot__heart" /> : null}
      {state === "loaf_sleep" ? <span className="lunac-mascot__zzz">z</span> : null}
      {sheetConfig.frames > 1 ? (
        <div
          key={`${mode}-${state}-${animRunId}`}
          className="lunac-mascot__sheet"
          style={
            {
              width: sheetConfig.width,
              height: sheetConfig.height,
              backgroundImage: `url("${sheetConfig.url}")`,
              backgroundSize: `${totalSheetWidth}px ${sheetConfig.height}px`,
              "--sheet-end": `-${totalSheetWidth}px`,
              animationName: animPlaying ? "lunac-sheet-step" : "none",
              animationDuration: `${sheetConfig.durationMs}ms`,
              animationTimingFunction: `steps(${sheetConfig.frames})`,
              animationIterationCount: 1,
            } as CSSProperties
          }
        />
      ) : (
        <img
          className="lunac-mascot__sprite"
          src={sheetConfig.url}
          alt=""
          draggable={false}
        />
      )}
    </div>
  );
}
