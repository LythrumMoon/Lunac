/**
 * `PetHost` — mounts the pet console chunk and owns its pin state. Lifted out
 * of `WindowRouter.tsx` (Slice M2, lossless).
 */

import { lazy, Suspense, useCallback, useEffect, useState } from "react";

import { WindowLoading } from "./hostShared";

const PetConsole = lazy(() =>
  import("../pet/PetConsole").then((m) => ({ default: m.PetConsole })),
);

export function PetHost() {
  const [pinned, setPinned] = useState(false);

  useEffect(() => {
    const bridge = window.lunac;
    if (!bridge?.isWindowPinned) {
      return;
    }
    let active = true;
    bridge
      .isWindowPinned("pet-console")
      .then((value) => {
        if (active) {
          setPinned(Boolean(value));
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);

  const togglePinned = useCallback(() => {
    setPinned((current) => {
      const next = !current;
      void window.lunac
        ?.setWindowPinned?.("pet-console", next)
        ?.catch(() => undefined);
      return next;
    });
  }, []);

  return (
    <Suspense fallback={<WindowLoading />}>
      <PetConsole
        pinned={pinned}
        onTogglePin={togglePinned}
        onMinimize={() => {
          void window.lunac?.minimizeWindow?.("pet-console")?.catch(() => undefined);
        }}
        onClose={() => {
          void window.lunac?.closeWindow?.("pet-console")?.catch(() => undefined);
        }}
      />
    </Suspense>
  );
}
