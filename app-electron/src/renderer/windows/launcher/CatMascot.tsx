/**
 * Perched launcher mascot with a feline-habit finite state machine.
 *
 * Modes (configured in Settings -> 风格):
 * - "off": hidden (0% CPU/GPU)
 * - "cat": sleek midnight-black shorthair cat (default)
 * - "neko-girl": pixel-art black-cat girl counterpart
 *
 * States: idle_blink | focus_alert | stretch | loaf_sleep | groom_paw | pet_purr | launch_hop
 */

import { useEffect, useRef, useState } from "react";

import catSpriteUrl from "../../assets/mascot-cat.png";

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
  const lastActivityRef = useRef<number>(Date.now());
  const prevStateRef = useRef<MascotState>("idle_blink");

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

  const transitionTo = (next: MascotState, withBounce = false) => {
    if (prevStateRef.current !== next) {
      prevStateRef.current = next;
      setState(next);
      if (withBounce) {
        setBouncing(true);
        window.setTimeout(() => setBouncing(false), 180);
      }
    }
  };

  useEffect(() => {
    if (mode === "off" || !visible) {
      return;
    }
    if (typing || focused) {
      lastActivityRef.current = Date.now();
      const waking = prevStateRef.current === "loaf_sleep";
      transitionTo("focus_alert", waking);
    } else if (prevStateRef.current === "focus_alert") {
      transitionTo("idle_blink", false);
    }
  }, [focused, typing, mode, visible]);

  useEffect(() => {
    if (mode === "off" || !visible || launchPulse <= 0) {
      return;
    }
    lastActivityRef.current = Date.now();
    transitionTo("launch_hop", true);
    const timer = window.setTimeout(() => {
      transitionTo(focused ? "focus_alert" : "idle_blink", false);
    }, 320);
    return () => window.clearTimeout(timer);
  }, [launchPulse, focused, mode, visible]);

  useEffect(() => {
    if (mode === "off" || !visible) {
      return;
    }
    const timer = window.setInterval(() => {
      const idleMs = Date.now() - lastActivityRef.current;
      if (idleMs > 60_000) {
        transitionTo("loaf_sleep", false);
      } else if (idleMs > 28_000 && prevStateRef.current === "idle_blink") {
        const roll = Math.random();
        const next: MascotState = roll < 0.5 ? "stretch" : "groom_paw";
        transitionTo(next, false);
        window.setTimeout(() => {
          if (Date.now() - lastActivityRef.current > 28_000) {
            transitionTo("idle_blink", false);
          }
        }, 2000);
      }
    }, 5000);
    return () => window.clearInterval(timer);
  }, [mode, visible]);

  if (mode === "off") {
    return null;
  }

  const handlePet = () => {
    lastActivityRef.current = Date.now();
    transitionTo("pet_purr", true);
    setHeartVisible(true);
    window.setTimeout(() => setHeartVisible(false), 900);
    window.setTimeout(() => {
      transitionTo(focused ? "focus_alert" : "idle_blink", false);
    }, 1200);
  };

  return (
    <div
      className="lunac-mascot"
      data-mode={mode}
      data-state={state}
      data-bounce={bouncing ? "true" : "false"}
      data-paused={visible ? "false" : "true"}
      onClick={handlePet}
      title={mode === "neko-girl" ? "黑猫少女挂件" : "黑猫挂件"}
      aria-hidden="true"
    >
      {heartVisible ? <span className="lunac-mascot__heart" /> : null}
      {state === "loaf_sleep" ? <span className="lunac-mascot__zzz">z</span> : null}
      <img
        className="lunac-mascot__sprite"
        src={catSpriteUrl}
        alt=""
        draggable={false}
      />
    </div>
  );
}
