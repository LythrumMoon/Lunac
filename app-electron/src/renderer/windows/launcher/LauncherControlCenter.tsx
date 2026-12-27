/**
 * Launcher Control Center: compact searchbar trigger + bottom 2-column Bento drawer.
 * All icons are linear SVG; no emoji anywhere.
 */
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { useWindowActive } from "../../hooks/useWindowActive";
import {
  CONTROL_CENTER_POLL_COLLAPSED_MS,
  CONTROL_CENTER_POLL_EXPANDED_MS,
  controlCenterRequest,
  countActiveControlCenterPlugins,
  fetchControlCenterSnapshot,
  formatCompactSpeed,
  isPetAgentSlot,
  runDownloadAction,
  setPetVisible,
  subscribeDownloadUpdates,
  summarizeDownloads,
  type ControlCenterSnapshot,
  type DownloadAction,
  type DownloadEntry,
} from "./launcherControlCenterModel";

function Icon({ children, size = 15 }: { children: ReactNode; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
      {children}
    </svg>
  );
}
type IconProps = { size?: number };
const IconGrid = ({ size = 17 }: IconProps) => (<Icon size={size}><rect x="3" y="3" width="7" height="7" rx="1.5" /><rect x="14" y="3" width="7" height="7" rx="1.5" /><rect x="3" y="14" width="7" height="7" rx="1.5" /><rect x="14" y="14" width="7" height="7" rx="1.5" /></Icon>);
const IconAi = ({ size = 15 }: IconProps) => (<Icon size={size}><path d="M4 17l5-5-5-5" /><path d="M11 18h9" /><path d="M18 2.5l.8 1.9 1.9.8-1.9.8-.8 1.9-.8-1.9-1.9-.8 1.9-.8z" /></Icon>);
const IconMusic = ({ size = 15 }: IconProps) => (<Icon size={size}><path d="M9 18V5l12-2v13" /><circle cx="6" cy="18" r="3" /><circle cx="18" cy="16" r="3" /></Icon>);
const IconSliders = ({ size = 15 }: IconProps) => (<Icon size={size}><path d="M4 21v-7" /><path d="M4 10V3" /><path d="M12 21v-9" /><path d="M12 8V3" /><path d="M20 21v-5" /><path d="M20 12V3" /><path d="M1 14h6" /><path d="M9 8h6" /><path d="M17 16h6" /></Icon>);
const IconPaw = ({ size = 15 }: IconProps) => (<Icon size={size}><circle cx="7" cy="8" r="1.8" /><circle cx="12" cy="5.5" r="1.8" /><circle cx="17" cy="8" r="1.8" /><path d="M12 20c-3 0-5.5-2-5.5-4.6 0-1.6 1.3-2.7 2.7-2.7 1 0 1.9.5 2.8 1.4.9-.9 1.8-1.4 2.8-1.4 1.4 0 2.7 1.1 2.7 2.7C17.5 18 15 20 12 20z" /></Icon>);
const IconGlobe = ({ size = 15 }: IconProps) => (<Icon size={size}><circle cx="12" cy="12" r="9" /><path d="M3 12h18" /><path d="M12 3c2.8 3 2.8 15 0 18" /><path d="M12 3c-2.8 3-2.8 15 0 18" /></Icon>);
const IconDownload = ({ size = 15 }: IconProps) => (<Icon size={size}><path d="M12 3v12" /><path d="M7 10l5 5 5-5" /><path d="M4 20h16" /></Icon>);
const IconRefresh = ({ size = 14 }: IconProps) => (<Icon size={size}><path d="M20 11a8 8 0 1 0-2.3 5.7" /><path d="M20 4v7h-7" /></Icon>);
const IconClose = ({ size = 14 }: IconProps) => (<Icon size={size}><path d="M6 6l12 12" /><path d="M18 6L6 18" /></Icon>);
const IconPlay = ({ size = 13 }: IconProps) => (<Icon size={size}><path d="M7 5l12 7-12 7z" /></Icon>);
const IconPause = ({ size = 13 }: IconProps) => (<Icon size={size}><path d="M9 5v14" /><path d="M15 5v14" /></Icon>);
const IconNext = ({ size = 13 }: IconProps) => (<Icon size={size}><path d="M5 5l9 7-9 7z" /><path d="M19 5v14" /></Icon>);
const IconStop = ({ size = 12 }: IconProps) => (<Icon size={size}><rect x="6" y="6" width="12" height="12" rx="1.5" /></Icon>);
const IconFolder = ({ size = 13 }: IconProps) => (<Icon size={size}><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" /></Icon>);
const IconCancel = ({ size = 13 }: IconProps) => (<Icon size={size}><path d="M6 6l12 12" /><path d="M18 6L6 18" /></Icon>);

/** Visibility-aware polling: 5s collapsed, 2.5s expanded; stops on unmount/hidden. */
export function useControlCenterStatus(expanded: boolean) {
  const windowActive = useWindowActive();
  const [status, setStatus] = useState<ControlCenterSnapshot | null>(null);
  const statusRef = useRef<ControlCenterSnapshot | null>(null);
  const expandedRef = useRef(expanded);
  expandedRef.current = expanded;
  const refresh = useCallback(() => {
    void fetchControlCenterSnapshot(statusRef.current, { probeProxyLatency: expandedRef.current })
      .then((next) => { statusRef.current = next; setStatus(next); })
      .catch(() => undefined);
  }, []);
  useEffect(() => {
    let cancelled = false;
    let timer: number | null = null;
    const clear = () => { if (timer !== null) { window.clearTimeout(timer); timer = null; } };
    const run = async () => {
      if (cancelled || !windowActive) return;
      try {
        const next = await fetchControlCenterSnapshot(statusRef.current, { probeProxyLatency: expanded });
        if (!cancelled && windowActive) { statusRef.current = next; setStatus(next); }
      } catch { /* keep last known snapshot; daemon may be restarting */ }
    };
    const schedule = () => {
      clear();
      if (cancelled || !windowActive) return;
      timer = window.setTimeout(() => {
        timer = null;
        void run().finally(() => { if (!cancelled && windowActive) schedule(); });
      }, expanded ? CONTROL_CENTER_POLL_EXPANDED_MS : CONTROL_CENTER_POLL_COLLAPSED_MS);
    };
    if (windowActive) {
      void run();
      schedule();
    }
    const offWindow = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload?.kind === "pet") {
        const next = payload.visible !== false;
        setStatus((current) => (current ? { ...current, pet: { ...current.pet, visible: next, available: true } } : current));
      }
    });
    // Pet V5：主进程状态单一真源广播 —— 显隐与真实显示窗同步，不等下一轮轮询。
    const offPetState = window.lunac?.onPetStateSync?.((payload) => {
      const visible = payload?.visible !== false;
      setStatus((current) => (current ? { ...current, pet: { ...current.pet, visible, available: true } } : current));
    });
    const offDownloads = subscribeDownloadUpdates((entries) => {
      const downloads = summarizeDownloads(entries);
      setStatus((current) => (current ? { ...current, downloads } : current));
    });
    return () => {
      cancelled = true;
      clear();
      offWindow?.();
      offPetState?.();
      offDownloads?.();
    };
  }, [expanded, windowActive]);
  return { status, refresh };
}

export interface LauncherControlCenterController {
  open: boolean; visible: boolean; status: ControlCenterSnapshot | null;
  refresh: () => void; toggle: () => void; close: () => void;
}

/** State + polling + Ctrl+. / Esc keyboard glue consumed by LauncherWindow. */
export function useLauncherControlCenter(blocked: boolean): LauncherControlCenterController {
  const [open, setOpen] = useState(false);
  const visible = open && !blocked;
  const { status, refresh } = useControlCenterStatus(visible);
  useEffect(() => { if (blocked) setOpen(false); }, [blocked]);
  const toggle = useCallback(() => { if (!blocked) setOpen((value) => !value); }, [blocked]);
  const close = useCallback(() => setOpen(false), []);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const isToggle = (event.ctrlKey || event.metaKey) && !event.altKey && (event.key === "." || event.code === "Period");
      if (isToggle && !blocked) {
        event.preventDefault(); event.stopPropagation(); setOpen((value) => !value); return;
      }
      if (event.key === "Escape" && visible) {
        event.preventDefault(); event.stopPropagation(); setOpen(false);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [blocked, visible]);
  return { open: visible, visible, status, refresh, toggle, close };
}

export interface LauncherControlTriggerProps {
  open: boolean; status: ControlCenterSnapshot | null; onToggle: () => void;
}

export function LauncherControlTrigger({ open, status, onToggle }: LauncherControlTriggerProps) {
  const active = countActiveControlCenterPlugins(status);
  const badges: Array<{ key: string; icon: ReactNode }> = [];
  if (status?.music.playing) badges.push({ key: "music", icon: <IconMusic size={8} /> });
  if ((status?.downloads.activeCount ?? 0) > 0) badges.push({ key: "downloads", icon: <IconDownload size={8} /> });
  if ((status?.ai.runningCount ?? 0) > 0) badges.push({ key: "ai", icon: <IconAi size={8} /> });
  if (badges.length < 3 && status?.proxy.enabled) badges.push({ key: "proxy", icon: <IconGlobe size={8} /> });
  return (
    <button type="button" className="lunac-cc-trigger" data-testid="launcher-control-center-toggle" data-active={open ? "true" : "false"} data-has-active={active > 0 ? "true" : "false"} aria-label="控制中心" aria-expanded={open} title="控制中心 (Ctrl+.)" onClick={onToggle}>
      <IconGrid />
      {active > 0 ? (
        <span className="lunac-cc-trigger__count" data-testid="control-center-active-count" aria-hidden="true">{active > 9 ? "9+" : active}</span>
      ) : null}
      {!open && badges.length > 0 ? (
        <span className="lunac-cc-trigger__micros" aria-hidden="true">
          {badges.slice(0, 3).map((badge) => <span key={badge.key} className="lunac-cc-trigger__micro" data-kind={badge.key}>{badge.icon}</span>)}
        </span>
      ) : null}
    </button>
  );
}

function downloadStateLabel(state: DownloadEntry["state"]): string {
  return state === "paused" ? "已暂停" : state === "completed" ? "已完成" : state === "failed" ? "失败" : state === "cancelled" ? "已取消" : "下载中";
}

/**
 * Slice F1：统一下载中心浮层。
 *
 * 复用 `FloatingDownloadCenter` 的视觉规范（`lunac-download-center__panel` /
 * `__head` / `__title` / `__summary` / `__tool` / `__list`），以覆盖层形式盖在
 * 控制中心抽屉之上，而不是把列表挤进 2 列 Bento 卡片里。
 */
export function LauncherDownloadPopover({
  downloads,
  busy,
  onAction,
  onClose,
}: {
  downloads: ControlCenterSnapshot["downloads"] | undefined;
  busy: string;
  onAction: (entry: DownloadEntry, action: DownloadAction) => void;
  onClose: () => void;
}) {
  const items = downloads?.items ?? [];
  const activeCount = downloads?.activeCount ?? 0;
  return (
    <section
      className="lunac-download-center__panel lunac-cc-download-popover"
      data-testid="control-center-downloads-popover"
      aria-label="下载中心"
    >
      <header className="lunac-download-center__head">
        <span className="lunac-download-center__title">下载中心</span>
        <span className="lunac-download-center__summary">
          {activeCount > 0 ? `${activeCount} 个进行中` : "暂无进行中的下载"}
        </span>
        <span className="lunac-download-center__spacer" />
        <button
          type="button"
          className="lunac-download-center__tool"
          aria-label="收起下载中心"
          title="收起"
          data-testid="control-center-downloads-close"
          onClick={onClose}
        >
          <IconClose size={13} />
        </button>
      </header>
      <div className="lunac-download-center__list">
        {items.length === 0 ? (
          <div className="lunac-download-center__empty">暂无下载任务</div>
        ) : (
          <ul className="lunac-download-center__rows">
            {items.map((entry) => {
              const active = entry.state === "downloading" || entry.state === "paused";
              return (
                <li
                  key={entry.id}
                  className="lunac-cc-download"
                  data-testid={`control-center-download-${entry.id}`}
                  data-state={entry.state}
                >
                  <span className="lunac-cc-download__name" title={entry.filename}>{entry.filename}</span>
                  <span className="lunac-cc-download__meta">
                    {entry.state === "downloading"
                      ? formatCompactSpeed(entry.speedBytesPerSec) || downloadStateLabel(entry.state)
                      : downloadStateLabel(entry.state)}
                  </span>
                  <span className="lunac-cc-download__actions">
                    {active ? (
                      <button
                        type="button"
                        className="lunac-cc-iconbtn"
                        aria-label={entry.state === "paused" ? "继续下载" : "暂停下载"}
                        title={entry.state === "paused" ? "继续" : "暂停"}
                        disabled={busy === `download-${entry.id}-${entry.state === "paused" ? "resume" : "pause"}`}
                        data-testid={`control-center-download-${entry.state === "paused" ? "resume" : "pause"}-${entry.id}`}
                        onClick={() => onAction(entry, entry.state === "paused" ? "resume" : "pause")}
                      >
                        {entry.state === "paused" ? <IconPlay /> : <IconPause />}
                      </button>
                    ) : null}
                    {active ? (
                      <button
                        type="button"
                        className="lunac-cc-iconbtn"
                        aria-label="取消下载"
                        title="取消"
                        data-testid={`control-center-download-cancel-${entry.id}`}
                        onClick={() => onAction(entry, "cancel")}
                      >
                        <IconCancel />
                      </button>
                    ) : null}
                    <button
                      type="button"
                      className="lunac-cc-iconbtn"
                      aria-label="打开所在文件夹"
                      title="打开所在文件夹"
                      data-testid={`control-center-download-reveal-${entry.id}`}
                      onClick={() => onAction(entry, "reveal")}
                    >
                      <IconFolder />
                    </button>
                  </span>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </section>
  );
}

function Switch({ checked, label, testId, onClick }: { checked: boolean; label: string; testId: string; onClick: () => void }) {
  return (
    <button type="button" role="switch" aria-checked={checked} aria-label={label} title={label} className="lunac-cc-switch" data-testid={testId} data-on={checked ? "true" : "false"} onClick={onClick}>
      <span className="lunac-cc-switch__thumb" />
    </button>
  );
}

function Btn({ testId, label, title, onClick, disabled, danger, children }: {
  testId: string; label?: string; title?: string; onClick: () => void; disabled?: boolean; danger?: boolean; children: ReactNode;
}) {
  return (
    <button type="button" className={danger ? "lunac-cc-btn lunac-cc-btn--danger" : "lunac-cc-btn"} data-testid={testId} aria-label={label} title={title ?? label} disabled={disabled} onClick={onClick}>
      {children}
    </button>
  );
}

function Tile({ id, icon, title, state, active, available = true, onHead, headLabel, expanded, className, children }: {
  id: string; icon: ReactNode; title: string; state: string; active: boolean; available?: boolean;
  onHead?: () => void; headLabel?: string; expanded?: boolean; className?: string; children: ReactNode;
}) {
  const head = (
    <>
      <span className="lunac-cc-tile__icon">{icon}</span>
      <span className="lunac-cc-tile__title">{title}</span>
      <span className="lunac-cc-tile__state">{state}</span>
    </>
  );
  return (
    <article className={`lunac-cc-tile${className ? ` ${className}` : ""}`} data-testid={`control-center-tile-${id}`} data-active={active ? "true" : "false"} data-available={available ? "true" : "false"} data-expanded={expanded === undefined ? undefined : expanded ? "true" : "false"}>
      {onHead ? (
        <button type="button" className="lunac-cc-tile__head lunac-cc-tile__head--link" data-testid={`control-center-${id}-open`} aria-label={headLabel ?? `打开${title}`} onClick={onHead}>{head}</button>
      ) : (
        <div className="lunac-cc-tile__head">{head}</div>
      )}
      {children}
    </article>
  );
}

export interface LauncherControlDrawerProps {
  status: ControlCenterSnapshot | null; onRefresh: () => void; onClose: () => void; onOpenWindow: (kind: string) => void;
}

export function LauncherControlDrawer({ status, onRefresh, onClose, onOpenWindow }: LauncherControlDrawerProps) {
  const [busy, setBusy] = useState("");
  const [downloadsOpen, setDownloadsOpen] = useState(false);
  const activeCount = countActiveControlCenterPlugins(status);
  const ai = status?.ai; const music = status?.music; const tuning = status?.tuning;
  const pet = status?.pet; const proxy = status?.proxy; const downloads = status?.downloads;
  const run = async (key: string, action: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(key);
    try { await action(); } catch { /* offline plugin / daemon: keep last snapshot */ }
    // 无论成功 / 失败都必须释放 busy，否则「显示桌宠」这类按钮会永久锁死。
    finally { setBusy(""); onRefresh(); }
  };
  const aiActive = (ai?.runningCount ?? 0) > 0;
  const musicActive = music?.playing === true;
  const tuningActive = tuning?.enabled === true || tuning?.globalEnabled === true;
  const petActive = pet?.visible === true;
  const petSession = pet?.running === true;
  const proxyActive = proxy?.enabled === true;
  const downloadsActive = (downloads?.activeCount ?? 0) > 0;
  const progress = downloads?.overallProgress;
  const progressWidth = progress === null || progress === undefined ? 35 : Math.max(0, Math.min(100, progress));

  const stopAi = () => run("ai-stop", async () => {
    const payload = await controlCenterRequest<{ slots?: Array<{ slot?: string; running?: boolean }> }>("/api/agent/slots");
    // 桌宠会话归「桌宠」卡片，AI 助手的停止按钮不碰它。
    const running = (payload.slots ?? [])
      .filter((slot) => slot.running && slot.slot && !isPetAgentSlot(String(slot.slot)))
      .map((slot) => String(slot.slot));
    await Promise.all(running.map((slot) => controlCenterRequest(`/api/agent/${encodeURIComponent(slot)}/stop`, "POST", {})));
  });
  const stopPet = () => run("pet-stop", () => controlCenterRequest("/api/agent/pet/interrupt", "POST", {}));
  const toggleMusic = () => run("music", async () => {
    if (musicActive) { await controlCenterRequest("/api/music/pause", "POST", {}); return; }
    try { await controlCenterRequest("/api/music/resume", "POST", {}); return; } catch { /* nothing loaded */ }
    const state = await controlCenterRequest<{ state?: { library?: { tracks?: Array<{ path?: string }> } } }>("/api/music/state");
    const first = (state.state?.library?.tracks ?? []).find((track) => typeof track.path === "string" && track.path)?.path;
    if (first) await controlCenterRequest("/api/music/play", "POST", { path: first });
  });
  const nextMusic = () => run("music-next", async () => {
    const [player, state] = await Promise.all([
      controlCenterRequest<{ data?: { path?: string } }>("/api/music/player-status"),
      controlCenterRequest<{ state?: { playback?: { path?: string }; library?: { tracks?: Array<{ path?: string }> } } }>("/api/music/state"),
    ]);
    const tracks = (state.state?.library?.tracks ?? []).map((track) => track.path).filter((path): path is string => typeof path === "string" && path.length > 0);
    if (tracks.length === 0) return;
    const current = (player.data?.path || state.state?.playback?.path) ?? "";
    const index = tracks.indexOf(current);
    await controlCenterRequest("/api/music/play", "POST", { path: tracks[(index + 1 + tracks.length) % tracks.length] ?? tracks[0] });
  });
  const openDownloads = (entry: DownloadEntry, action: DownloadAction) => run(`download-${entry.id}-${action}`, () => runDownloadAction(entry.id, action));
  const openPlugin = (target: string) => {
    onClose();
    onOpenWindow(target);
  };

  return (
    <div
      className="lunac-cc-overlay"
      data-testid="launcher-control-center-overlay"
      onClick={onClose}
    >
    <section
      className="lunac-cc-drawer"
      data-testid="launcher-control-center-drawer"
      aria-label="控制中心"
      onClick={(ev) => ev.stopPropagation()}
    >
      <header className="lunac-cc-drawer__head">
        <span className="lunac-cc-drawer__title"><IconGrid size={15} />控制中心</span>
        <span className="lunac-cc-drawer__summary" data-testid="control-center-summary">{status ? (activeCount > 0 ? `${activeCount} 项运行中` : "全部空闲") : "正在读取状态…"}</span>
        <span className="lunac-cc-drawer__spacer" />
        <button type="button" className="lunac-cc-drawer__tool" aria-label="刷新状态" title="刷新状态" data-testid="control-center-refresh" onClick={onRefresh}><IconRefresh /></button>
        <button type="button" className="lunac-cc-drawer__tool" aria-label="关闭控制中心" title="关闭 (Esc)" data-testid="control-center-close" onClick={onClose}><IconClose /></button>
      </header>
      <div className="lunac-cc-grid">
        <Tile id="ai" icon={<IconAi />} title="AI 助手" state={aiActive ? `运行中 ${ai?.runningCount ?? 0}` : ai?.available ? "空闲" : "离线"} active={aiActive} available={ai?.available === true}>
          <div className="lunac-cc-tile__body">
            <span className="lunac-cc-tile__meta">{(ai?.activeSessions ?? 0) > 0 ? `${ai?.activeSessions} 个活跃会话` : "暂无活跃会话"}</span>
            <span className="lunac-cc-tile__actions">
              <Btn testId="control-center-ai-open" onClick={() => openPlugin("chat")}>打开</Btn>
              {aiActive ? <Btn testId="control-center-ai-stop" danger disabled={busy === "ai-stop"} onClick={() => void stopAi()}><IconStop />停止</Btn> : null}
            </span>
          </div>
        </Tile>

        <Tile id="music" icon={<IconMusic />} title="音乐" state={musicActive ? "播放中" : "已暂停"} active={musicActive} available={music?.available === true} onHead={() => openPlugin("music")} headLabel="打开音乐插件">
          <div className="lunac-cc-tile__body">
            <span className="lunac-cc-tile__primary" title={music?.title || "未在播放"}>{musicActive ? music?.title || "未在播放" : "未在播放"}</span>
            <span className="lunac-cc-tile__meta" title={music?.artist || ""}>{musicActive && music?.artist ? music.artist : music?.available ? "音乐插件就绪" : "音乐插件离线"}</span>
            <span className="lunac-cc-tile__actions">
              <Btn testId="control-center-music-toggle" label={musicActive ? "暂停" : "播放"} disabled={busy === "music"} onClick={() => void toggleMusic()}>{musicActive ? <IconPause /> : <IconPlay />}</Btn>
              <Btn testId="control-center-music-next" label="下一首" disabled={busy === "music-next"} onClick={() => void nextMusic()}><IconNext /></Btn>
            </span>
          </div>
        </Tile>

        <Tile id="tuning" icon={<IconSliders />} title="音频调音" state={tuningActive ? "已开启" : "未开启"} active={tuningActive} available={tuning?.available === true} onHead={() => openPlugin("plugin:tuning")} headLabel="打开音频调音插件">
          <div className="lunac-cc-tile__body">
            <span className="lunac-cc-tile__primary" title={tuning?.deviceName || ""}>{tuning?.deviceName || (tuning?.globalEnabled ? "全局输出" : "系统默认设备")}</span>
            <span className="lunac-cc-tile__meta">{tuning?.globalEnabled ? "全局路由" : tuning?.enabled ? "DSP 已开启" : "DSP 已关闭"}</span>
            <span className="lunac-cc-tile__actions">
              <Switch checked={tuningActive} label="切换 DSP 调音" testId="control-center-tuning-toggle" onClick={() => void run("tuning", () => controlCenterRequest("/api/tuning/enabled", "POST", { enabled: !(tuning?.enabled ?? false) }))} />
            </span>
          </div>
        </Tile>

        <Tile id="pet" icon={<IconPaw />} title="桌宠" state={petSession ? "运行中" : petActive ? "显示中" : "已隐藏"} active={petActive || petSession} available={pet?.available === true}>
          <div className="lunac-cc-tile__body">
            <span className="lunac-cc-tile__meta">{petSession ? `桌宠会话 ${pet?.activeSessions ?? 1} 个运行中` : pet?.proactiveEnabled ? "主动搭话已开启" : "主动搭话已关闭"}</span>
            <span className="lunac-cc-tile__actions">
              <Switch checked={petActive} label={petActive ? "隐藏桌宠" : "显示桌宠"} testId="control-center-pet-toggle" onClick={() => void run("pet", () => setPetVisible(!petActive))} />
              {petSession ? <Btn testId="control-center-pet-stop" danger disabled={busy === "pet-stop"} onClick={() => void stopPet()}><IconStop />停止</Btn> : null}
              <Btn testId="control-center-pet-console" onClick={() => openPlugin("pet-console")}>桌宠控制台</Btn>
            </span>
          </div>
        </Tile>

        <Tile id="proxy" icon={<IconGlobe />} title="网络代理" state={proxyActive ? "已开启" : "已关闭"} active={proxyActive} available={proxy?.available === true} onHead={() => openPlugin("plugin:proxy")} headLabel="打开网络代理插件">
          <div className="lunac-cc-tile__body">
            <span className="lunac-cc-tile__primary" title={proxy?.nodeName || ""}>{proxyActive ? `${proxy?.nodeName || "代理节点"}${proxy?.latencyMs !== null && proxy?.latencyMs !== undefined ? ` · ${Math.round(proxy.latencyMs)} ms` : ""}` : "直连"}</span>
            <span className="lunac-cc-tile__meta">{proxyActive ? "代理已启用" : "代理已停用"}</span>
            <span className="lunac-cc-tile__actions">
              <Switch checked={proxyActive} label={proxyActive ? "停用网络代理" : "启用网络代理"} testId="control-center-proxy-toggle" onClick={() => void run("proxy", () => controlCenterRequest(proxyActive ? "/api/proxy/stop" : "/api/proxy/start", "POST", {}))} />
            </span>
          </div>
        </Tile>

        <Tile id="downloads" className="lunac-cc-tile--downloads" expanded={downloadsOpen} icon={<IconDownload />} title="全局下载中心" state={downloadsActive ? `${downloads?.activeCount ?? 0} 个进行中` : "无活跃下载"} active={downloadsActive}>
          <div className="lunac-cc-tile__body">
            <span className="lunac-cc-tile__primary">{downloadsActive ? formatCompactSpeed(downloads?.totalSpeedBps ?? 0) : downloads?.items.length ? `共 ${downloads.items.length} 项` : "暂无下载任务"}</span>
            {downloadsActive ? (
              <span className="lunac-cc-progress" data-testid="control-center-downloads-progress" data-indeterminate={progress === null || progress === undefined ? "true" : "false"} role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={progress ?? undefined}>
                <span className="lunac-cc-progress__fill" style={{ width: `${progressWidth}%` }} />
              </span>
            ) : null}
            <span className="lunac-cc-tile__actions">
              <Btn testId="control-center-downloads-toggle" onClick={() => setDownloadsOpen((value) => !value)}>{downloadsOpen ? "收起下载中心" : "打开下载中心"}</Btn>
            </span>
          </div>
        </Tile>
      </div>
      {downloadsOpen ? (
        <LauncherDownloadPopover
          downloads={downloads}
          busy={busy}
          onAction={(entry, action) => void openDownloads(entry, action)}
          onClose={() => setDownloadsOpen(false)}
        />
      ) : null}
    </section>
    </div>
  );
}
