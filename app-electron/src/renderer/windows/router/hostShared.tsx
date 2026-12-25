/**
 * Host primitives shared by the window hosts under `router/`: the daemon
 * connection hook and the chunk-loading placeholder. Lifted verbatim out of
 * `WindowRouter.tsx` (Slice M2) so that no host under `router/` has to import
 * the router back (keeps the module graph acyclic).
 */

import { useCallback, useEffect, useMemo, useState } from "react";

import { DaemonClient } from "../../api/daemonClient";
import type { DaemonHandshake } from "../../api/types";

/** 握手是否指向同一个 daemon 进程（port / token / pid 任一不同即换人）。 */
function sameHandshake(a: DaemonHandshake | null, b: DaemonHandshake | null): boolean {
  if (a === b) {
    return true;
  }
  if (!a || !b) {
    return false;
  }
  return a.port === b.port && a.token === b.token && a.pid === b.pid;
}

/**
 * 与主进程 daemon 握手的唯一来源。
 *
 * 根治「运行一段时间后或打开应用后搜索栏搜不到任何应用」：热更新空闲热切后端
 * 或 daemon 重启后，新后端落在**全新的随机 port + token** 上。旧实现只在首次
 * 挂载的 `useEffect(..., [])` 里 `getDaemon()` 一次，于是常驻隐藏池里的 Launcher
 * 窗口终身锁死旧握手 —— 每次 `coreSearch` 全部失败。现在订阅主进程
 * `lunac:daemon-changed` 推送 + `refresh()` 主动核对，所有常驻窗口自动切新 `client`。
 */
export function useDaemonConnection(): {
  handshake: DaemonHandshake | null;
  client: DaemonClient | null;
  refresh: () => Promise<DaemonHandshake | null>;
} {
  const [handshake, setHandshake] = useState<DaemonHandshake | null>(null);

  /** 只有 port / token / pid 真的变了才 setState，避免无谓重建 `DaemonClient`。 */
  const applyHandshake = useCallback((next: DaemonHandshake | null) => {
    if (!next || next.port <= 0 || !next.token) {
      return;
    }
    setHandshake((current) => (sameHandshake(current, next) ? current : next));
  }, []);

  const refresh = useCallback(async (): Promise<DaemonHandshake | null> => {
    const loader = window.lunac?.getDaemon;
    if (!loader) {
      return null;
    }
    try {
      const info = await loader();
      if (!info || info.port <= 0 || !info.token) {
        return null;
      }
      applyHandshake(info);
      return info;
    } catch {
      return null;
    }
  }, [applyHandshake]);

  useEffect(() => {
    let active = true;
    const loader = window.lunac?.getDaemon;
    if (loader) {
      loader()
        .then((info) => {
          if (active && info && info.port > 0 && info.token) {
            applyHandshake(info);
          }
        })
        .catch(() => {});
    }
    // 主进程热切 / 重启 daemon 后立刻切到新握手。
    const unsubscribe = window.lunac?.onDaemonChanged?.((next) => {
      if (active) {
        applyHandshake(next);
      }
    });
    return () => {
      active = false;
      unsubscribe?.();
    };
  }, [applyHandshake]);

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

  return { handshake, client, refresh };
}

/** Placeholder while an off-first-paint window chunk streams in. */
export function WindowLoading() {
  return (
    <div className="lunac-window-loading" role="status">
      加载中…
    </div>
  );
}
