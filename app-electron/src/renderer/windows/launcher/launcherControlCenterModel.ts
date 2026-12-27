/**
 * Pure data / transport layer for the Launcher Control Center drawer.
 * Uses only real Lunac endpoints / preload methods (daemon routes + Batch 3 downloads bridge).
 */
export interface ControlCenterAiStatus { runningCount: number; activeSessions: number; available: boolean }
export interface ControlCenterMusicStatus { playing: boolean; title: string; artist: string; available: boolean }
export interface ControlCenterTuningStatus { enabled: boolean; globalEnabled: boolean; deviceName: string; available: boolean }
export interface ControlCenterPetStatus { visible: boolean; proactiveEnabled: boolean; available: boolean; running: boolean; activeSessions: number }
export interface ControlCenterProxyStatus { enabled: boolean; nodeName: string; latencyMs: number | null; available: boolean }
export type DownloadEntry = LunacDownloadEntry;
export type DownloadAction = LunacDownloadAction;
export interface ControlCenterDownloadsStatus { activeCount: number; totalSpeedBps: number; overallProgress: number | null; items: DownloadEntry[] }
export interface ControlCenterSnapshot {
  ai: ControlCenterAiStatus; music: ControlCenterMusicStatus; tuning: ControlCenterTuningStatus;
  pet: ControlCenterPetStatus; proxy: ControlCenterProxyStatus; downloads: ControlCenterDownloadsStatus;
}

export const CONTROL_CENTER_DRAWER_HEIGHT = 260;
export const CONTROL_CENTER_POLL_COLLAPSED_MS = 5000;
export const CONTROL_CENTER_POLL_EXPANDED_MS = 2500;
export const CONTROL_CENTER_FETCH_TIMEOUT_MS = 2500;
/** Window targets that map back to `LauncherHost`'s builtin result ids. */
export const CONTROL_CENTER_RESULT_IDS: Readonly<Record<string, string>> = {
  chat: "plugin:chat", music: "plugin:music", "pet-console": "plugin:pet", "plugin:proxy": "plugin:proxy",
};

/** `0 B/s`, `512 B/s`, `1.5 MB/s`, `12 MB/s` — compact enough for a 2-col tile. */
export function formatCompactSpeed(bps: number): string {
  if (!Number.isFinite(bps) || bps <= 0) return "0 B/s";
  const units = ["B/s", "KB/s", "MB/s", "GB/s"];
  let value = bps;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit += 1; }
  const rounded = unit === 0 || value >= 100 ? Math.round(value) : Math.round(value * 10) / 10;
  return `${rounded} ${units[unit]}`;
}

export function countActiveControlCenterPlugins(status: ControlCenterSnapshot | null): number {
  if (!status) return 0;
  return [status.ai.runningCount > 0, status.music.playing, status.tuning.enabled || status.tuning.globalEnabled,
    status.pet.visible, status.proxy.enabled, status.downloads.activeCount > 0].filter(Boolean).length;
}

/** Safe JSON fetch with an abort timeout; callers decide whether to swallow. */
export async function fetchJson<T>(url: string, init: RequestInit = {}, timeoutMs = CONTROL_CENTER_FETCH_TIMEOUT_MS): Promise<T> {
  const controller = typeof AbortController === "undefined" ? null : new AbortController();
  const timer = controller === null ? null : setTimeout(() => controller.abort(), timeoutMs);
  try {
    const headers: Record<string, string> = {
      Accept: "application/json",
      ...(init.body !== undefined ? { "Content-Type": "application/json" } : {}),
      ...((init.headers as Record<string, string> | undefined) ?? {}),
    };
    const response = await fetch(url, { ...init, headers, ...(controller ? { signal: controller.signal } : {}) });
    if (!response.ok) throw new Error(`control center request failed: ${response.status}`);
    const text = await response.text();
    return (text ? JSON.parse(text) : {}) as T;
  } finally {
    if (timer !== null) clearTimeout(timer);
  }
}

type LunacFetchBridge = {
  getJson?: <T>(route: string) => Promise<T>;
  postJson?: <T>(route: string, body: unknown) => Promise<T>;
  getDaemon?: () => Promise<{ port?: number; token?: string; url?: string } | null>;
};

/** Existing daemon request path: injected bridge -> getDaemon handshake -> fetch. */
export async function controlCenterRequest<T = unknown>(route: string, method: "GET" | "POST" = "GET", body?: unknown): Promise<T> {
  const bridge = typeof window === "undefined" ? undefined : (window.lunac as unknown as LunacFetchBridge | undefined);
  if (method === "GET" && typeof bridge?.getJson === "function") return (await bridge.getJson<T>(route)) as T;
  if (method === "POST" && typeof bridge?.postJson === "function") return (await bridge.postJson<T>(route, body ?? {})) as T;
  const handshake = await bridge?.getDaemon?.();
  const base = typeof handshake?.url === "string" && handshake.url ? handshake.url.replace(/\/$/, "")
    : typeof handshake?.port === "number" ? `http://127.0.0.1:${handshake.port}` : "";
  if (!base) throw new Error("lunac daemon offline");
  const auth = handshake?.token ? { Authorization: `Bearer ${handshake.token}` } : undefined;
  return fetchJson<T>(`${base}${route}`, { method, ...(body !== undefined ? { body: JSON.stringify(body) } : {}), headers: auth });
}

type DownloadResult = { ok: boolean; error?: string };
type DownloadsBridge = {
  listDownloads?: () => Promise<DownloadEntry[]>;
  onDownloadsUpdated?: (cb: (entries: DownloadEntry[]) => void) => () => void;
  downloadsAction?: (payload: { id: string; action: DownloadAction }) => Promise<DownloadResult>;
  downloads?: {
    list?: () => Promise<DownloadEntry[]>; onChange?: (cb: (entries: DownloadEntry[]) => void) => () => void;
    action?: (payload: { id: string; action: DownloadAction }) => Promise<DownloadResult>;
  };
};
function downloadsBridge(): DownloadsBridge | undefined {
  return typeof window === "undefined" ? undefined : (window.lunac as unknown as DownloadsBridge | undefined);
}

export function subscribeDownloadUpdates(callback: (entries: DownloadEntry[]) => void): () => void {
  const bridge = downloadsBridge();
  const wrap = (entries: DownloadEntry[]) => callback(Array.isArray(entries) ? entries : []);
  try {
    if (typeof bridge?.onDownloadsUpdated === "function") return bridge.onDownloadsUpdated(wrap);
    if (typeof bridge?.downloads?.onChange === "function") return bridge.downloads.onChange(wrap);
  } catch { /* torn-down preload bridge behaves like no subscription */ }
  return () => {};
}

export async function listControlCenterDownloads(): Promise<DownloadEntry[]> {
  const bridge = downloadsBridge();
  try {
    const list = bridge?.listDownloads?.bind(bridge) ?? bridge?.downloads?.list?.bind(bridge.downloads);
    if (typeof list === "function") {
      const entries = await list();
      return Array.isArray(entries) ? entries : [];
    }
  } catch { /* offline bridge: keep empty / last snapshot */ }
  return [];
}

export function summarizeDownloads(items: readonly DownloadEntry[]): ControlCenterDownloadsStatus {
  const list = Array.isArray(items) ? [...items] : [];
  const active = list.filter((item) => item.state === "downloading" || item.state === "paused");
  const totalSpeedBps = active.reduce((sum, item) =>
    item.state === "downloading" && Number.isFinite(item.speedBytesPerSec) ? sum + Math.max(0, item.speedBytesPerSec) : sum, 0);
  const withTotal = active.filter((item) => Number.isFinite(item.totalBytes) && item.totalBytes > 0);
  const totalBytes = withTotal.reduce((sum, item) => sum + item.totalBytes, 0);
  const receivedBytes = withTotal.reduce((sum, item) => sum + Math.min(item.totalBytes, Math.max(0, item.receivedBytes)), 0);
  const overallProgress = totalBytes > 0 ? Math.round((receivedBytes / totalBytes) * 1000) / 10 : null;
  const rank = (state: DownloadEntry["state"]) => (state === "downloading" ? 0 : state === "paused" ? 1 : 2);
  list.sort((a, b) => rank(a.state) - rank(b.state) || (b.updatedAt || 0) - (a.updatedAt || 0));
  return { activeCount: active.length, totalSpeedBps, overallProgress, items: list };
}

export async function runDownloadAction(id: string, action: DownloadAction): Promise<void> {
  const bridge = downloadsBridge();
  const fn = bridge?.downloadsAction?.bind(bridge) ?? bridge?.downloads?.action?.bind(bridge.downloads);
  if (typeof fn === "function") {
    const result = await fn({ id, action });
    if (result && result.ok === false) throw new Error(result.error ?? "download action failed");
    return;
  }
  await controlCenterRequest("/api/downloads/action", "POST", { id, action });
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? (value as Record<string, unknown>) : {};
}
function musicMeta(path: string): { title: string; artist: string } {
  if (!path) return { title: "", artist: "" };
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  const file = parts.pop() ?? "";
  return { title: file.replace(/\.[^.]+$/, "") || file, artist: parts.pop() ?? "" };
}
function activeNodeName(linksText: string, activeIndex: number): string {
  const link = linksText.split(/\r?\n/).map((line) => line.trim())
    .filter((line) => line && !line.startsWith("#"))[activeIndex] ?? "";
  if (!link) return "";
  const hash = link.lastIndexOf("#");
  if (hash >= 0 && hash < link.length - 1) return link.slice(hash + 1).trim();
  return `${link.split("://")[0]?.trim() || "node"} ${activeIndex + 1}`;
}

type AgentSlotInfo = { slot: string; running: boolean; sessionId: string };

/** 桌宠槽位（`pet` 及 `pet-*`）单独归类，不混进「AI 助手」卡片的统计。 */
export function isPetAgentSlot(slot: string): boolean {
  return slot === "pet" || slot.startsWith("pet-");
}

async function readAgentSlots(): Promise<AgentSlotInfo[] | null> {
  try {
    const payload = await controlCenterRequest<{
      slots?: Array<{ slot?: string; running?: boolean; sessionId?: string }>;
    }>("/api/agent/slots");
    return (payload.slots ?? [])
      .filter((entry) => entry && typeof entry.slot === "string")
      .map((entry) => ({
        slot: String(entry.slot),
        running: entry.running === true,
        sessionId: typeof entry.sessionId === "string" ? entry.sessionId : "",
      }));
  } catch {
    return null;
  }
}

async function readAiStatus(slots: AgentSlotInfo[] | null): Promise<ControlCenterAiStatus> {
  const historyPayload = await controlCenterRequest<{ sessions?: Array<{ id?: string; status?: string }> }>(
    "/api/chat/history",
  ).catch(() => null);
  if (slots === null && !historyPayload) {
    return { runningCount: 0, activeSessions: 0, available: false };
  }
  const petSessionIds = new Set(
    (slots ?? []).filter((entry) => isPetAgentSlot(entry.slot)).map((entry) => entry.sessionId).filter(Boolean),
  );
  const runningCount = (slots ?? []).filter((entry) => entry.running && !isPetAgentSlot(entry.slot)).length;
  const activeSessions = (historyPayload?.sessions ?? []).filter(
    (session) => (session?.status === "running" || session?.status === "waiting_approval")
      && !(typeof session?.id === "string" && petSessionIds.has(session.id)),
  ).length;
  return { runningCount, activeSessions: activeSessions || runningCount, available: true };
}

async function readMusicStatus(): Promise<ControlCenterMusicStatus> {
  try {
    const payload = await controlCenterRequest<{ data?: { playing?: boolean; path?: string } }>("/api/music/player-status");
    const data = payload.data ?? {};
    const meta = musicMeta(typeof data.path === "string" ? data.path : "");
    return { playing: data.playing === true, title: meta.title, artist: meta.artist, available: true };
  } catch {
    return { playing: false, title: "", artist: "", available: false };
  }
}

async function readTuningStatus(): Promise<ControlCenterTuningStatus> {
  const [stateRes, globalRes] = await Promise.allSettled([
    controlCenterRequest<{ state?: { enabled?: boolean } }>("/api/tuning/state"),
    controlCenterRequest<unknown>("/api/tuning/global/status"),
  ]);
  const enabled = stateRes.status === "fulfilled" && stateRes.value?.state?.enabled === true;
  const raw = globalRes.status === "fulfilled" ? asRecord(globalRes.value) : {};
  const source = asRecord(raw.status && typeof raw.status === "object" ? raw.status : raw);
  const globalEnabled = source.mode === "global";
  const rawDevices = Array.isArray(source.outputDevices) ? source.outputDevices : Array.isArray(source.output_devices) ? source.output_devices : [];
  const devices = rawDevices as Array<{ id?: string; name?: string }>;
  const selected = typeof source.selectedOutput === "string" ? source.selectedOutput
    : typeof source.selected_output === "string" ? source.selected_output : "";
  const match = devices.find((device) => device?.id === selected);
  const deviceName = (match?.name ?? selected)
    || (typeof source.cableOutputName === "string" ? source.cableOutputName
      : typeof source.cable_output_name === "string" ? source.cable_output_name : "");
  return { enabled, globalEnabled, deviceName, available: stateRes.status === "fulfilled" || globalRes.status === "fulfilled" };
}

async function readPetStatus(slots: AgentSlotInfo[] | null): Promise<ControlCenterPetStatus> {
  let visible = false;
  let proactiveEnabled = false;
  let available = false;
  try {
    const payload = await controlCenterRequest<{ config?: { visible?: boolean }; proactive?: { enabled?: boolean } }>("/api/pet/status");
    visible = payload.config?.visible !== false;
    proactiveEnabled = payload.proactive?.enabled === true;
    available = true;
  } catch {
    /* daemon 重启中：桌宠卡片保持最后已知状态 */
  }
  const petSlots = (slots ?? []).filter((entry) => isPetAgentSlot(entry.slot));
  const running = petSlots.filter((entry) => entry.running).length;
  return { visible, proactiveEnabled, available, running: running > 0, activeSessions: running };
}

async function readProxyStatus(previousLatency: number | null, probeLatency: boolean): Promise<ControlCenterProxyStatus> {
  try {
    const payload = await controlCenterRequest<{
      state?: { config?: { linksText?: string; active?: number }; status?: { running?: boolean } };
    }>("/api/proxy/state");
    const config = payload.state?.config ?? {};
    const enabled = payload.state?.status?.running === true;
    const activeIndex = typeof config.active === "number" ? config.active : 0;
    const nodeName = activeNodeName(typeof config.linksText === "string" ? config.linksText : "", activeIndex);
    let latencyMs = enabled ? previousLatency : null;
    if (probeLatency && enabled && nodeName) {
      try {
        const probe = await controlCenterRequest<{ probe?: { ok?: boolean; ms?: number } }>(
          "/api/proxy/delay", "POST", { index: activeIndex },
        );
        latencyMs = probe.probe?.ok === true && typeof probe.probe.ms === "number" ? Math.round(probe.probe.ms) : null;
      } catch { latencyMs = null; }
    }
    return { enabled, nodeName, latencyMs, available: true };
  } catch {
    return { enabled: false, nodeName: "", latencyMs: null, available: false };
  }
}

/** Read all six plugin statuses in parallel; never rejects. */
export async function fetchControlCenterSnapshot(
  previous: ControlCenterSnapshot | null = null,
  options: { probeProxyLatency?: boolean } = {},
): Promise<ControlCenterSnapshot> {
  const [slots, music, tuning, proxy, items] = await Promise.all([
    readAgentSlots(), readMusicStatus(), readTuningStatus(),
    readProxyStatus(previous?.proxy.latencyMs ?? null, options.probeProxyLatency === true),
    listControlCenterDownloads(),
  ]);
  const [ai, pet] = await Promise.all([readAiStatus(slots), readPetStatus(slots)]);
  return { ai, music, tuning, pet, proxy, downloads: summarizeDownloads(items) };
}

/** Persist `visible` and show/hide the real Live2D display window. */
export async function setPetVisible(visible: boolean): Promise<void> {
  const bridge = typeof window === "undefined" ? undefined : (window.lunac as unknown as {
    openPetWindow?: (config?: Record<string, unknown>) => Promise<boolean>;
    closePetWindow?: () => Promise<boolean>;
  } | undefined);
  await Promise.allSettled([
    controlCenterRequest("/api/pet/config", "POST", { visible }),
    visible ? bridge?.openPetWindow?.({ visible: true }) : bridge?.closePetWindow?.(),
  ]);
}
