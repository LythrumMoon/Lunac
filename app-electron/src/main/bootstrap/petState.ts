/**
 * Pet live-state ledger and pet window open / update / close operations.
 */
import { BrowserWindow } from "electron";
import { type PetWindowConfig } from "../petWindow";
import { getPetController, postPetConfig, postPetRoute } from "./petWindowHost";
import { petHostUrl, sanitizePetConfig } from "./petConfig";
import { bootState } from "./state";


/**
 * Batch 20: tells the Pet Console that the display window appeared / vanished,
 * so the 「显示桌宠」 pill always matches the real display window (it used to
 * stay lit after the pet was hidden from the display window's own menu).
 */
/**
 * Pet V5：桌宠实时状态单一真源。
 *
 * 显隐 / 位置尺寸 / 变换 / 循环动作全部先落在这一份内存快照里，再统一广播
 * `lunac:pet-state-sync` 给控制台与显示窗，同时落盘到 daemon（`POST /api/pet/config`）。
 */
export interface PetLiveState {
  visible: boolean;
  /** 环形菜单 / 右键菜单也能切穿透，随实时状态一起广播给控制台。 */
  clickThrough?: boolean;
  winX?: number;
  winY?: number;
  winW?: number;
  winH?: number;
  scale?: number;
  rotation?: number;
  offsetX?: number;
  offsetY?: number;
  activeLoopMotionId?: string;
  activeLoopChainId?: string;
  updatedAt: number;
}

const PET_LIVE_KEYS = [
  "winX",
  "winY",
  "winW",
  "winH",
  "scale",
  "rotation",
  "offsetX",
  "offsetY",
  "activeLoopMotionId",
  "activeLoopChainId",
] as const;

const petLiveState: PetLiveState = { visible: false, updatedAt: 0 };

/** 当前实时快照：`visible` 永远取自真实显示窗是否活着。 */
export function petLiveSnapshot(): PetLiveState {
  const controller = bootState.petController;
  const snapshot: PetLiveState = {
    ...petLiveState,
    visible: Boolean(controller?.isOpen),
  };
  // 只有显示窗活着时控制器里的穿透态才是权威值；隐藏期间不覆盖控制台自己的。
  if (controller?.isOpen) {
    snapshot.clickThrough = controller.currentConfig.clickThrough === true;
  }
  return snapshot;
}

/** 广播给所有渲染进程（控制台 / 显示窗 / 启动器控制中心）。 */
export function broadcastPetState(): void {
  const payload = petLiveSnapshot();
  for (const win of BrowserWindow.getAllWindows()) {
    if (win.isDestroyed()) {
      continue;
    }
    try {
      win.webContents.send("lunac:pet-state-sync", payload);
    } catch {
      // 正在销毁的窗口：忽略即可，其它窗口照样收到。
    }
  }
}

/**
 * 写入最新值并广播；`persist` 为真时把本次确有变化的字段落盘到 daemon。
 * `host.html` 自己已经 `POST /api/pet/config` 过的回写走 `persist = false`。
 */
export function publishPetState(patch: Partial<PetLiveState>, persist = true): void {
  const changes: Record<string, unknown> = {};
  for (const key of PET_LIVE_KEYS) {
    const value = patch[key];
    if (value === undefined) {
      continue;
    }
    petLiveState[key] = value as never;
    changes[key] = value;
  }
  petLiveState.updatedAt = Date.now();
  broadcastPetState();
  if (persist && Object.keys(changes).length > 0) {
    void postPetConfig(changes).catch(() => undefined);
  }
}

/** 隐藏 / 退出桌宠时要把运行中的 `pet` 活跃会话停掉，不留后台空转。 */
/** 把控制器配置里属于「单一真源」的字段挑出来，用于广播。 */
export function petStateFields(config: PetWindowConfig): Partial<PetLiveState> {
  const fields: Partial<PetLiveState> = {};
  for (const key of PET_LIVE_KEYS) {
    const value = (config as unknown as Record<string, unknown>)[key];
    if (typeof value === "number" || typeof value === "string") {
      fields[key] = value as never;
    }
  }
  return fields;
}

/**
 * 切片 1：隐藏 / 退出前的全量快照。
 *
 * 真实窗口 `bounds` 优先于内存里的 `winX/winY/winW/winH`（缩放过程中二者可能不同步），
 * 变换与循环动作从实时快照 `petLiveState` 取最新的，再回退到控制器配置。关窗之前
 * 拓这一份，重新显示时才能原样还原、不被默认值洗掉。
 */
function petSnapshotPayload(): Partial<PetLiveState> {
  const controller = bootState.petController;
  if (!controller) {
    return {};
  }
  const snapshot: Partial<PetLiveState> = petStateFields(controller.currentConfig);
  for (const key of PET_LIVE_KEYS) {
    const value = petLiveState[key];
    if (typeof value === "number" || typeof value === "string") {
      snapshot[key] = value as never;
    }
  }
  const bounds = controller.currentBounds();
  if (bounds) {
    snapshot.winX = Math.round(bounds.x);
    snapshot.winY = Math.round(bounds.y);
    snapshot.winW = Math.round(bounds.width);
    snapshot.winH = Math.round(bounds.height);
  }
  return snapshot;
}

/** 切片 1：退出前把快照落盘（fire-and-forget，退出路径绝不阻塞）。 */
export function persistPetSnapshot(): void {
  const snapshot = petSnapshotPayload();
  if (Object.keys(snapshot).length === 0) {
    return;
  }
  void postPetConfig({ ...snapshot }).catch(() => undefined);
}

export async function stopPetSession(): Promise<void> {
  const handshake = bootState.daemon?.handshake ?? null;
  if (!handshake) {
    return;
  }
  const post = (route: string): Promise<Response> =>
    fetch(`http://127.0.0.1:${handshake.port}${route}`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${handshake.token}`,
      },
      body: JSON.stringify({}),
    });
  try {
    const response = await post("/api/agent/pet/interrupt");
    if (response.ok) {
      return;
    }
    await post("/api/agent/pet/stop");
  } catch {
    // daemon 重启中：下一次隐藏再补。
  }
}

/**
 * Hides the display window because the user asked for it (tray item, pet
 * context menu, console button) — never from `before-quit`, where persisting
 * `visible: false` would make the pet start hidden on the next launch.
 */
export function hidePetByUser(): void {
  // 切片 1：关窗**之前**先把真实 bounds + 变换 / 循环动作抓成快照，连同
  // `visible: false` 一次落盘 —— 重新显示时只读不写，直接按 daemon 的权威配置还原。
  const snapshot = petSnapshotPayload();
  bootState.petController?.close();
  publishPetState({ ...snapshot, visible: false }, false);
  // Slice B2：桌宠藏起来了，感知线程立刻退回低功耗（不再攒主动事件 / 瞥视）。
  void postPetRoute("/api/pet/proactive/visibility", { visible: false });
  void postPetConfig({ ...snapshot, visible: false }).catch(() => undefined);
  void stopPetSession();
}

/**
 * Batch 13：进入 `pet-console` 时第一时间把模型显示窗拉起来。
 *
 * 只有在控制器已经知道「要显示什么」（`model` / `image` 非空）且配置里
 * `visible !== false` 且显示窗还没开着时才开：控制台首次加载完配置后会再
 * 兜底一次（`PetConsole.tsx` 的 mount 读取），这里负责「用户上次就开着」的
 * 那批场景，不再等控制台发 `openPetWindow`。
 */
export function ensurePetWindowForConsole(): boolean {
  const controller = bootState.petController;
  if (!controller || controller.isOpen) {
    return false;
  }
  const config = controller.currentConfig;
  if (config.visible === false) {
    return false;
  }
  const hasModel = Boolean((config.model ?? "").trim());
  const hasImage = Boolean((config.image ?? "").trim());
  if (!hasModel && !hasImage) {
    return false;
  }
  return openPetWindow();
}

export function openPetWindow(rawConfig?: unknown): boolean {
  const controller = getPetController();
  const config = sanitizePetConfig(rawConfig);
  // 块 ②：无论是否传入 `rawConfig`，都无条件合并 `visible: true` —— 打开桌宠
  // 永远意味着「显示」，绝不能被 daemon / 内存里残留的旧 `visible: false` 拦住
  // （否则隐藏后再次唤出只会建窗不 show，看起来就是唤不出）。
  controller.updateConfig({ ...config, visible: true });
  // Batch 13：区分「新建窗口」与「重新显示已存在的隐藏窗口」。
  // 新建窗口只靠 `did-finish-load` + 页面 `ready` 握手推一次配置 —— 刚创建时
  // 再补一发 `rebindAfterShow()` 会打断首次 `applyModel`（双次重挂 → 黑色剪影）。
  // 已存在且原本隐藏的窗口，由 `open()` → `applyVisibility` 触发一次防抖重绑定。
  const alreadyOpen = controller.isOpen;
  const window = controller.open(petHostUrl(bootState.daemon?.handshake ?? null));
  publishPetState(petStateFields(controller.currentConfig), false);
  if (controller.currentConfig.visible !== false) {
    // Slice B2：显示窗真的亮起来了，才把可见态同步给 Rust 低功耗感知线程。
    void postPetRoute("/api/pet/proactive/visibility", { visible: true });
    void postPetConfig({ visible: true }).catch(() => undefined);
  }
  // 切片 1：显示桌宠时从权威 `/api/pet/config` **只读**回填全量配置，把隐藏前的
  // scale / rotation / offsetX / offsetY / params / hotkeys / motions 与窗口位置
  // 尺寸原样还原，不重置成默认值。
  void readPetConfigFromDaemon().then((stored) => {
    if (!stored) {
      return;
    }
    const patch: PetWindowConfig = { ...stored, visible: true };
    // 空字符串不覆盖已有形象：显式 `clearModel: true` 才允许清空。
    if (!(patch.model ?? "").trim()) {
      delete patch.model;
    }
    if (!(patch.image ?? "").trim()) {
      delete patch.image;
    }
    const merged = controller.updateConfig(patch);
    publishPetState(petStateFields(merged), false);
    if (controller.isOpen) {
      controller.pushConfig();
    }
  });
  if (alreadyOpen) {
    return true;
  }
  const target = window as unknown as {
    once?: (event: "did-finish-load", listener: () => void) => void;
  };
  target.once?.("did-finish-load", () => controller.pushConfig(window));
  controller.pushConfig(window);
  return true;
}

/**
 * 切片 1：从 daemon 的权威 `/api/pet/config` 读回完整配置（**只读不写**）。
 * 重新显示桌宠时用它还原全量字段 —— 隐藏期间内存快照即使残缺，也不会把用户
 * 调好的参数洗成默认值。
 */
async function readPetConfigFromDaemon(): Promise<PetWindowConfig | null> {
  const handshake = bootState.daemon?.handshake ?? null;
  if (!handshake) {
    return null;
  }
  try {
    const response = await fetch(`http://127.0.0.1:${handshake.port}/api/pet/config`, {
      headers: { Authorization: `Bearer ${handshake.token}` },
    });
    if (!response.ok) {
      return null;
    }
    const payload = (await response.json()) as { config?: unknown } | null;
    const stored = sanitizePetConfig(payload?.config);
    return Object.keys(stored).length > 0 ? stored : null;
  } catch {
    // daemon 重启中：沿用内存里已有的配置。
    return null;
  }
}

export function updatePetWindow(rawPatch?: unknown): boolean {
  const patch = sanitizePetConfig(rawPatch);
  if (Object.keys(patch).length === 0) {
    return false;
  }
  const controller = getPetController();
  const shouldAutoOpen =
    (patch.model !== undefined || patch.image !== undefined) && !controller.isOpen;
  const config = controller.updateConfig(patch);
  publishPetState(petStateFields(config), false);
  if (shouldAutoOpen) {
    return openPetWindow(config);
  }
  // Incremental updates never trigger a model reload: dragging a debug slider
  // or nudging scale / rotation / offsets only sends the changed values.
  const onlyTransform =
    patch.model === undefined &&
    patch.image === undefined &&
    patch.hotkeys === undefined &&
    patch.extraMotions === undefined &&
    patch.clickThrough === undefined &&
    patch.topmost === undefined &&
    patch.visible === undefined &&
    patch.winW === undefined &&
    patch.winH === undefined &&
    patch.winX === undefined &&
    patch.winY === undefined;
  if (onlyTransform && patch.params && Object.keys(patch.params).length > 0) {
    controller.setParam(patch.params);
  }
  if (onlyTransform) {
    controller.setTransform(patch);
    return true;
  }
  controller.pushConfig();
  return true;
}

/**
 * B-PET-3: opens the Live2D window if needed and focuses its `#chatbar`. The
 * controller also disables click-through until the page reports `chat-close`.
 */
export function openPetChat(): boolean {
  const controller = getPetController();
  if (!controller.isOpen) {
    openPetWindow();
  }
  return controller.openChat();
}

/**
 * B-PET-2: forwards a Pet Console action (`play-motion` / `play-chain`) to the
 * live display window. A closed window simply returns `false` — the console
 * still keeps its own progress state.
 */
export function dispatchPetMessage(raw?: unknown): boolean {
  if (!raw || typeof raw !== "object") {
    return false;
  }
  const source = raw as Record<string, unknown>;
  const type = typeof source.type === "string" ? source.type.trim() : "";
  if (!type) {
    return false;
  }
  const id = typeof source.id === "string" ? source.id : undefined;
  // Batch 21: `{ type: "say", text }` — the bubble body for a proactive message.
  const text = typeof source.text === "string" ? source.text : undefined;
  if (!bootState.petController?.isOpen) {
    return false;
  }
  return bootState.petController.dispatch({ type, id, text });
}
