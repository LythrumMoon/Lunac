/**
 * 全局音频路由与 VB-Cable 安装流程（内部 / 全局模式切换、设备与缓冲档）。
 * 纯结构拆分自 TuningWindow.tsx，行为与原实现保持一致。
 */

import { useEffect, useRef, useState } from "react";
import { EMPTY_VBCABLE_PROGRESS, VBCABLE_POLL_MS, globalBridgeApi, hasGlobalBridge } from "./adapter";
import { type AudioRoutingMode, type BufferProfile, type GlobalAudioStatus, type GlobalModeOptions, type TuningApi, type TuningState, type VbCableDownloadProgress } from "./types";

export interface TuningRoutingParams {
  api: TuningApi | null | undefined;
  automaticApi: TuningApi | null;
  activeApi: TuningApi | null;
  stateRef: { current: TuningState };
  flushCommit: (next: TuningState) => void;
  setStatus: (value: "loading" | "online" | "offline") => void;
  windowActiveRef: { current: boolean };
}

export function useGlobalRouting({
  api: firstApi,
  automaticApi,
  activeApi,
  stateRef,
  flushCommit,
  setStatus,
  windowActiveRef,
}: TuningRoutingParams): TuningRouting {
  const audioApi: Partial<TuningApi> | null =
    (firstApi && hasGlobalBridge(firstApi) ? firstApi : null) ??
    (automaticApi && hasGlobalBridge(automaticApi) ? automaticApi : null) ??
    globalBridgeApi();
  const audioApiRef = useRef<Partial<TuningApi> | null>(audioApi);
  audioApiRef.current = audioApi;
  const [audioMode, setAudioMode] = useState<AudioRoutingMode>("internal");
  const [globalStatus, setGlobalStatus] = useState<GlobalAudioStatus | null>(null);
  const [vbcablePromptOpen, setVbcablePromptOpen] = useState(false);
  const [downloadOpen, setDownloadOpen] = useState(false);
  const [downloadProgress, setDownloadProgress] =
    useState<VbCableDownloadProgress | null>(null);
  const [deviceMenuOpen, setDeviceMenuOpen] = useState(false);
  const audioModeRef = useRef<AudioRoutingMode>("internal");
  audioModeRef.current = audioMode;
  const downloadPoll = useRef<number | null>(null);
  const downloadApplied = useRef(false);
  const deviceMenuRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const client = audioApiRef.current;
    if (!client?.getGlobalStatus) {
      return;
    }
    let cancelled = false;
    client
      .getGlobalStatus()
      .then((status) => {
        if (cancelled) {
          return;
        }
        setGlobalStatus(status);
        setAudioMode(status.mode);
        audioModeRef.current = status.mode;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [activeApi]);
  /**
   * 窗口重新获得焦点时重探一次真实流格式：用户可能在系统声音面板里换了
   * 输出设备 / 采样率，也可能刚把 VB-Cable 装上。取不到就什么都不改（前端
   * 落回 `—`），绝不补一个假值。
   */
  useEffect(() => {
    const client = audioApiRef.current;
    if (!client?.getGlobalStatus) {
      return;
    }
    let cancelled = false;
    const reprobe = () => {
      void client
        .getGlobalStatus?.()
        .then((status) => {
          if (cancelled || !status) {
            return;
          }
          setGlobalStatus(status);
          audioModeRef.current = status.mode;
        })
        .catch(() => {});
    };
    window.addEventListener("focus", reprobe);
    return () => {
      cancelled = true;
      window.removeEventListener("focus", reprobe);
    };
  }, [activeApi]);
  useEffect(() => {
    if (!deviceMenuOpen) {
      return;
    }
    const dismiss = (event: globalThis.MouseEvent) => {
      if (deviceMenuRef.current?.contains(event.target as Node)) {
        return;
      }
      setDeviceMenuOpen(false);
    };
    document.addEventListener("mousedown", dismiss);
    return () => document.removeEventListener("mousedown", dismiss);
  }, [deviceMenuOpen]);
  const syncChainToGlobal = () => {
    flushCommit(stateRef.current);
  };
  const activateGlobal = (outputDevice?: string, bufferProfile?: BufferProfile) => {
    const client = audioApiRef.current;
    setAudioMode("global");
    audioModeRef.current = "global";
    if (!client?.setGlobalMode) {
      syncChainToGlobal();
      return;
    }
    const call =
      outputDevice === undefined && bufferProfile === undefined
        ? client.setGlobalMode("global")
        : client.setGlobalMode("global", outputDevice, bufferProfile);
    call
      .then((next) => {
        setGlobalStatus(next);
        setAudioMode(next.mode);
        audioModeRef.current = next.mode;
        setStatus("online");
        syncChainToGlobal();
      })
      .catch(() => {
        setAudioMode("internal");
        audioModeRef.current = "internal";
      });
  };

  /**
   * 切设备 / 切模式后重新探测一次真实流格式：`sampleRate` / `channels` 只有
   * daemon 报上来才算数（取不到就显示 `—`）。
   */
  const reprobeGlobalFormat = () => {
    const client = audioApiRef.current;
    if (!client?.getGlobalStatus) {
      return;
    }
    void client
      .getGlobalStatus()
      .then((status) => {
        if (status) {
          setGlobalStatus(status);
        }
      })
      .catch(() => {});
  };

  /** Physical output device / buffer profile switches inside global mode. */
  const switchGlobalOutput = (
    outputDevice?: string,
    bufferProfile?: BufferProfile,
  ) => {
    setDeviceMenuOpen(false);
    const chosen = bufferProfile ?? globalStatus?.bufferProfile ?? "standard";
    setGlobalStatus((current) =>
      current
        ? {
            ...current,
            mode: "global",
            selectedOutput: outputDevice ?? current.selectedOutput ?? null,
            bufferProfile: chosen,
          }
        : current,
    );
    const client = audioApiRef.current;
    if (!client?.setGlobalMode) {
      return;
    }
    client
      .setGlobalMode("global", outputDevice ?? undefined, chosen, currentFlags())
      .then((next) => {
        setGlobalStatus(next);
        setAudioMode(next.mode);
        audioModeRef.current = next.mode;
        // 换设备 / 换缓冲档会改变真实流格式：再探一次 daemon 报上来的采样率。
        reprobeGlobalFormat();
      })
      .catch(() => {});
  };

  /** 当前已生效的全局防护开关，切设备 / 切缓冲档时跟着带回去。 */
  const currentFlags = (): GlobalModeOptions => {
    const flags: GlobalModeOptions = {};
    if (typeof globalStatus?.antiDucking === "boolean") {
      flags.antiDucking = globalStatus.antiDucking;
    }
    if (typeof globalStatus?.dacDirect === "boolean") {
      flags.dacDirect = globalStatus.dacDirect;
    }
    return flags;
  };

  /**
   * 路由防护开关：先乐观翻转，再把 patch 透传给
   * `POST /api/tuning/global/mode`；失败就以 daemon 报回来的真实状态为准。
   */
  const postGlobalFlags = (patch: GlobalModeOptions) => {
    const client = audioApiRef.current;
    setGlobalStatus((current) => (current ? { ...current, ...patch } : current));
    if (!client?.setGlobalMode) {
      return;
    }
    client
      .setGlobalMode(
        audioModeRef.current,
        globalStatus?.selectedOutput ?? undefined,
        globalStatus?.bufferProfile,
        { ...currentFlags(), ...patch },
      )
      .then((next) => {
        setGlobalStatus(next);
        setAudioMode(next.mode);
        audioModeRef.current = next.mode;
      })
      .catch(() => {
        client
          .getGlobalStatus?.()
          .then((status) => setGlobalStatus(status))
          .catch(() => {});
      });
  };

  const toggleAntiDucking = () => {
    postGlobalFlags({ antiDucking: !globalStatus?.antiDucking });
  };

  const toggleDacDirect = () => {
    postGlobalFlags({ dacDirect: !globalStatus?.dacDirect });
  };

  const stopDownloadPolling = () => {
    if (downloadPoll.current !== null) {
      window.clearInterval(downloadPoll.current);
      downloadPoll.current = null;
    }
  };

  const closeDownloadModal = () => {
    stopDownloadPolling();
    setDownloadOpen(false);
    setDownloadProgress(null);
  };

  const finishDownload = () => {
    stopDownloadPolling();
    downloadApplied.current = true;
    setDownloadOpen(false);
    setDownloadProgress(null);
    setAudioMode("global");
    audioModeRef.current = "global";
    // Re-activate with the freshly installed virtual cable so the chain keeps
    // flowing through the daemon in global mode.
    activateGlobal();
  };

  const pollDownload = () => {
    const client = audioApiRef.current;
    stopDownloadPolling();
    downloadPoll.current = window.setInterval(() => {
      if (!windowActiveRef.current) {
        return;
      }
      client
        ?.getVbCableProgress?.()
        .then((progress) => {
          setDownloadProgress(progress);
          if (progress.stage === "completed" && !downloadApplied.current) {
            finishDownload();
            return;
          }
          if (
            progress.stage === "error" ||
            progress.stage === "cancelled"
          ) {
            stopDownloadPolling();
          }
        })
        .catch(() => {});
    }, VBCABLE_POLL_MS);
  };

  const startDownload = () => {
    const client = audioApiRef.current;
    if (!client?.startVbCableDownload) {
      return;
    }
    downloadApplied.current = false;
    setVbcablePromptOpen(false);
    setDownloadOpen(true);
    setDownloadProgress({ ...EMPTY_VBCABLE_PROGRESS, active: true, stage: "downloading" });
    client.startVbCableDownload().catch(() => {});
    pollDownload();
  };

  const cancelDownload = () => {
    audioApiRef.current?.cancelVbCableDownload?.().catch(() => {});
    closeDownloadModal();
    setAudioMode("internal");
    audioModeRef.current = "internal";
  };

  const retryDownload = () => {
    startDownload();
  };

  const selectInternal = (): Promise<void> => {
    const client = audioApiRef.current;
    setAudioMode("internal");
    audioModeRef.current = "internal";
    if (!client?.setGlobalMode) {
      return Promise.resolve();
    }
    return client
      .setGlobalMode("internal")
      .then((next) => {
        setGlobalStatus(next);
        setAudioMode(next.mode);
        audioModeRef.current = next.mode;
      })
      .catch(() => {});
  };

  const selectGlobal = () => {
    const client = audioApiRef.current;
    if (!client?.getGlobalStatus) {
      activateGlobal();
      return;
    }
    client
      .getGlobalStatus()
      .then((status) => {
        setGlobalStatus(status);
        if (status.vbcableInstalled) {
          // Switching modes only: keep the trailing args out of the call so the
          // daemon falls back to its own current device / buffer profile.
          activateGlobal();
          return;
        }
        setVbcablePromptOpen(true);
      })
      .catch(() => setVbcablePromptOpen(true));
  };

  useEffect(
    () => () => {
      if (downloadPoll.current !== null) {
        window.clearInterval(downloadPoll.current);
        downloadPoll.current = null;
      }
    },
    [],
  );

  return {
    audioApi,
    audioMode,
    audioModeRef,
    cancelDownload,
    deviceMenuOpen,
    deviceMenuRef,
    downloadOpen,
    downloadProgress,
    globalStatus,
    retryDownload,
    selectGlobal,
    selectInternal,
    setAudioMode,
    setDeviceMenuOpen,
    setVbcablePromptOpen,
    startDownload,
    switchGlobalOutput,
    toggleAntiDucking,
    toggleDacDirect,
    vbcablePromptOpen,
  };
}

export type TuningRouting = ReturnType<typeof useGlobalRouting>;
