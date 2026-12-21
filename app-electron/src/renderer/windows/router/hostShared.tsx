/**
 * Host primitives shared by the window hosts under `router/`: the daemon
 * connection hook and the chunk-loading placeholder. Lifted verbatim out of
 * `WindowRouter.tsx` (Slice M2) so that no host under `router/` has to import
 * the router back (keeps the module graph acyclic).
 */

import { useEffect, useMemo, useState } from "react";

import { DaemonClient } from "../../api/daemonClient";
import type { DaemonHandshake } from "../../api/types";

export function useDaemonConnection(): { handshake: DaemonHandshake | null; client: DaemonClient | null } {
  const [handshake, setHandshake] = useState<DaemonHandshake | null>(null);

  useEffect(() => {
    let active = true;
    const loader = window.lunac?.getDaemon;
    if (!loader) {
      return;
    }
    loader()
      .then((info) => {
        if (active && info && info.port > 0 && info.token) {
          setHandshake(info);
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);

  const client = useMemo(() => {
    if (!handshake) {
      return null;
    }
    const sameOriginProxy =
      typeof window !== "undefined" &&
      window.location.protocol.startsWith("http") &&
      window.location.search.includes("daemonPort=");
    return new DaemonClient({
      handshake,
      baseUrl: sameOriginProxy ? "" : undefined,
    });
  }, [handshake]);

  return { handshake, client };
}

/** Placeholder while an off-first-paint window chunk streams in. */
export function WindowLoading() {
  return (
    <div className="lunac-window-loading" role="status">
      加载中…
    </div>
  );
}
