/**
 * A1 - virtual spatial audio (7.1 binaural rendering) workbench.
 *
 * Renders the spatial enable switch, the live chain channel badge, a balanced
 * two-column workbench: a large draggable 360° speaker radar (left) and the
 * render mode / wet-dry blend / HRIR preset grid / single-row channel table
 * (right). The exported `VirtualSpeakerMiniRadar` stays available for the
 * existing consumers.
 */

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from "react";

import {
  audioStudioApi,
  type SpatialConfig,
  type SpatialMode,
  type SpatialPreset,
} from "../../api/audioStudioClient";
import { loadDaemonPickerEntries } from "../../api/daemonBridge";
import { FilePickerModal, type FilePickerListing } from "../chat/FilePickerModal";

import "../../styles/audioStudio.shared.css";
import "../../styles/audioStudio.spatial.css";

export interface SpatialAudioPaneProps {
  /** Injectable for tests; defaults to the real daemon adapter. */
  api?: typeof audioStudioApi;
  /** External config override (e.g. the tuning window's cached state). */
  config?: SpatialConfig;
  /** Called with the authoritative config after every successful write. */
  onConfigChange?: (config: SpatialConfig) => void;
}

interface SpeakerNode {
  key: string;
  label: string;
  angleDeg: number;
  lfe?: boolean;
}

/** Clockwise from front; 0deg points straight ahead of the listener. */
const SPEAKERS: readonly SpeakerNode[] = [
  { key: "fl", label: "FL", angleDeg: -30 },
  { key: "fr", label: "FR", angleDeg: 30 },
  { key: "fc", label: "FC", angleDeg: 0 },
  { key: "lfe", label: "LFE", angleDeg: 0, lfe: true },
  { key: "sl", label: "SL", angleDeg: -90 },
  { key: "sr", label: "SR", angleDeg: 90 },
  { key: "bl", label: "BL", angleDeg: -150 },
  { key: "br", label: "BR", angleDeg: 150 },
];

const MODE_OPTIONS: ReadonlyArray<{ value: SpatialMode; label: string }> = [
  { value: "stereo_virtual", label: "立体声虚拟环绕" },
  { value: "native_71", label: "原生 7.1 双耳" },
];

function loadEntries(path: string): Promise<FilePickerListing> {
  return loadDaemonPickerEntries(path);
}

function percent(value: number): number {
  return Math.round(Math.max(0, Math.min(1, value)) * 100);
}

function presetIdOf(preset: SpatialPreset): string {
  return preset.id || preset.path || preset.name;
}

const EMPTY_CONFIG: SpatialConfig = {
  enabled: false,
  mode: "stereo_virtual",
  hrirPath: null,
  presetId: "default",
  wetDry: 1,
};

/* ------------------------------------------------------------------ */
/* Spatial status read cache (shared with the utility column)          */
/* ------------------------------------------------------------------ */

export interface SpatialStatusSnapshot {
  /** 是否已经从 daemon 读到过权威配置。 */
  known: boolean;
  enabled: boolean;
  mode: SpatialMode;
}

const SPATIAL_STATUS_IDLE: SpatialStatusSnapshot = {
  known: false,
  enabled: false,
  mode: "stereo_virtual",
};

let spatialStatus = SPATIAL_STATUS_IDLE;
let spatialStatusRequested = false;
const spatialStatusSubscribers = new Set<() => void>();

/** 当前空间音效状态快照（只读；写入方唯一 = SpatialAudioPane 的配置写入链）。 */
export function readSpatialStatus(): SpatialStatusSnapshot {
  return spatialStatus;
}

export function subscribeSpatialStatus(listener: () => void): () => void {
  spatialStatusSubscribers.add(listener);
  return () => {
    spatialStatusSubscribers.delete(listener);
  };
}

/** 由权威配置写入快照；内容未变时不打扰订阅者。 */
export function publishSpatialStatus(config: SpatialConfig): void {
  if (
    spatialStatus.known &&
    spatialStatus.enabled === config.enabled &&
    spatialStatus.mode === config.mode
  ) {
    return;
  }
  spatialStatus = { known: true, enabled: config.enabled, mode: config.mode };
  spatialStatusSubscribers.forEach((listener) => listener());
}

/**
 * 右侧栏的只读同步：仅首次成功前发一次请求，成功后就由弹窗的配置写入链接管。
 * 失败时保持「未同步」并允许下次挂载重试。
 */
export async function refreshSpatialStatus(
  api: Pick<typeof audioStudioApi, "getSpatialPresets"> | null | undefined,
): Promise<void> {
  if (!api || spatialStatus.known || spatialStatusRequested) {
    return;
  }
  spatialStatusRequested = true;
  try {
    const result = await api.getSpatialPresets();
    publishSpatialStatus(result.config);
  } catch {
    spatialStatusRequested = false;
  }
}

/* ------------------------------------------------------------------ */
/* Virtual speaker radar (exported, embedded by TuningWindow)          */
/* ------------------------------------------------------------------ */

export interface VirtualSpeakerNode {
  id: string;
  label: string;
  /** Degrees clockwise from straight ahead; negative is the left channel. */
  azimuthDeg: number;
  /** 0..1 fraction of the radar radius; 1 sits on the outer ring. */
  distance: number;
  solo: boolean;
  muted: boolean;
}

export interface VirtualSpeakerMiniRadarProps {
  /** Controlled active node id; omit to let the radar track it internally. */
  activeNodeId?: string | null;
  /** Fired on node click / drag end (`null` = the「全部」reset chip). */
  onSelectNode?: (node: VirtualSpeakerNode | null) => void;
}

const RADAR_STORAGE_KEY = "lunac.spatial.virtualSpeakers.v1";
const RADAR_VIEW = 168;
const RADAR_CENTER = 84;
const RADAR_RADIUS = 62;
const RADAR_MIN_DISTANCE = 0.2;

/** Seeds the radar from the 7.1 ring (LFE carries no azimuth, so it is skipped). */
const RADAR_DEFAULT_NODES: readonly VirtualSpeakerNode[] = SPEAKERS.filter(
  (speaker) => !speaker.lfe,
).map((speaker) => ({
  id: speaker.key,
  label: speaker.label,
  azimuthDeg: speaker.angleDeg,
  distance: Math.abs(speaker.angleDeg) > 60 ? 0.86 : 0.76,
  solo: false,
  muted: false,
}));

/** Instances share one layout, so every commit notifies the other radars. */
const radarSubscribers = new Set<() => void>();

function notifyRadarSubscribers(): void {
  radarSubscribers.forEach((listener) => listener());
}

function normalizeAzimuth(value: number): number {
  let deg = value % 360;
  if (deg > 180) {
    deg -= 360;
  }
  if (deg <= -180) {
    deg += 360;
  }
  return deg;
}

function clampRadarDistance(value: number): number {
  return Math.max(RADAR_MIN_DISTANCE, Math.min(1, value));
}

function radarPoint(node: { azimuthDeg: number; distance: number }): { x: number; y: number } {
  const radians = (node.azimuthDeg * Math.PI) / 180;
  const radius = clampRadarDistance(node.distance) * RADAR_RADIUS;
  // Screen coordinates: negative Y is "in front", X grows to the right.
  return {
    x: RADAR_CENTER + Math.sin(radians) * radius,
    y: RADAR_CENTER - Math.cos(radians) * radius,
  };
}

function formatAzimuth(azimuthDeg: number): string {
  return `${azimuthDeg > 0 ? "+" : ""}${azimuthDeg}°`;
}

function readSpeakerNodes(): VirtualSpeakerNode[] {
  const fallback = RADAR_DEFAULT_NODES.map((node) => ({ ...node }));
  try {
    const raw = window.localStorage?.getItem(RADAR_STORAGE_KEY);
    if (!raw) {
      return fallback;
    }
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return fallback;
    }
    const nodes: VirtualSpeakerNode[] = [];
    for (const item of parsed) {
      if (typeof item !== "object" || item === null) {
        continue;
      }
      const record = item as Record<string, unknown>;
      const id = typeof record.id === "string" ? record.id.trim() : "";
      const label = typeof record.label === "string" ? record.label.trim() : "";
      const azimuth = Number(record.azimuthDeg);
      const distance = Number(record.distance);
      if (!id || !label || !Number.isFinite(azimuth) || !Number.isFinite(distance)) {
        continue;
      }
      nodes.push({
        id,
        label,
        azimuthDeg: Math.round(normalizeAzimuth(azimuth)),
        distance: clampRadarDistance(distance),
        solo: record.solo === true,
        muted: record.muted === true,
      });
    }
    return nodes.length > 0 ? nodes : fallback;
  } catch {
    return fallback;
  }
}

function persistSpeakerNodes(nodes: readonly VirtualSpeakerNode[]): void {
  try {
    window.localStorage?.setItem(RADAR_STORAGE_KEY, JSON.stringify(nodes));
  } catch {
    /* Storage disabled: the radar keeps working from in-memory state. */
  }
}

const RADAR_WRAP_STYLE: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: 8,
  minWidth: 0,
};
const RADAR_READOUT_STYLE: CSSProperties = {
  margin: 0,
  fontSize: 11,
  color: "var(--lunac-text-muted)",
  textAlign: "center",
};
const RADAR_ACTIONS_STYLE: CSSProperties = {
  display: "flex",
  flexWrap: "wrap",
  alignItems: "center",
  gap: 6,
  minWidth: 0,
};
const RADAR_LIST_STYLE: CSSProperties = {
  display: "grid",
  gridTemplateColumns: "repeat(auto-fill, minmax(136px, 1fr))",
  gap: 4,
  minWidth: 0,
};
const RADAR_ROW_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: 4,
  minWidth: 0,
};
const RADAR_ROW_PICK_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "baseline",
  justifyContent: "space-between",
  gap: 6,
  flex: "1 1 auto",
  minWidth: 0,
};

function radarPillStyle(active: boolean): CSSProperties {
  return {
    padding: "4px 8px",
    borderRadius: 999,
    border:
      "var(--lunac-border-width) solid " +
      (active ? "rgba(var(--lunac-accent-rgb), 0.6)" : "var(--lunac-border)"),
    background: active ? "rgba(var(--lunac-accent-rgb), 0.18)" : "var(--lunac-surface-raised)",
    color: active ? "var(--lunac-text)" : "var(--lunac-text-muted)",
    fontFamily: "inherit",
    fontSize: 11,
    lineHeight: 1.2,
    cursor: "pointer",
    minWidth: 0,
    textAlign: "left",
  };
}

function radarFlagStyle(active: boolean, danger: boolean): CSSProperties {
  const rgb = danger ? "--lunac-danger-rgb" : "--lunac-accent-rgb";
  return {
    flex: "0 0 auto",
    width: 20,
    height: 20,
    padding: 0,
    borderRadius: 999,
    border:
      "var(--lunac-border-width) solid " +
      (active ? `rgba(var(${rgb}), 0.6)` : "var(--lunac-border)"),
    background: active ? `rgba(var(${rgb}), 0.2)` : "transparent",
    color: active ? "var(--lunac-text)" : "var(--lunac-text-muted)",
    fontFamily: "inherit",
    fontSize: 10,
    fontWeight: 600,
    lineHeight: 1,
    cursor: "pointer",
  };
}

/* ------------------------------------------------------------------ */
/* Shared radar state: one hook feeds the stage, the table and the      */
/* legacy compact radar.                                                */
/* ------------------------------------------------------------------ */

export interface SpeakerRadarController {
  nodes: VirtualSpeakerNode[];
  activeId: string | null;
  activeNode: VirtualSpeakerNode | null;
  selectNode: (node: VirtualSpeakerNode | null) => void;
  patchNode: (id: string, patch: Partial<VirtualSpeakerNode>) => void;
  addSpeaker: () => void;
  removeSpeaker: (id: string) => void;
  resetLayout: () => void;
}

interface SpeakerRadarControls extends SpeakerRadarController {
  dragId: string | null;
  svgRef: RefObject<SVGSVGElement | null>;
  handleNodePointerDown: (event: ReactPointerEvent<SVGGElement>, node: VirtualSpeakerNode) => void;
  handleSvgPointerMove: (event: ReactPointerEvent<SVGSVGElement>) => void;
  handleSvgPointerUp: (event: ReactPointerEvent<SVGSVGElement>) => void;
}

function useSpeakerRadar({
  activeNodeId,
  onSelectNode,
}: VirtualSpeakerMiniRadarProps): SpeakerRadarControls {
  const [nodes, setNodes] = useState<VirtualSpeakerNode[]>(() => readSpeakerNodes());
  const [internalActiveId, setInternalActiveId] = useState<string | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const nodesRef = useRef<VirtualSpeakerNode[]>(nodes);
  const dragRef = useRef<string | null>(null);
  const writingRef = useRef(false);

  const activeId = activeNodeId !== undefined ? activeNodeId : internalActiveId;
  const activeNode = nodes.find((node) => node.id === activeId) ?? null;

  useEffect(() => {
    const listener = () => {
      if (writingRef.current || dragRef.current) {
        return;
      }
      const next = readSpeakerNodes();
      nodesRef.current = next;
      setNodes(next);
    };
    radarSubscribers.add(listener);
    return () => {
      radarSubscribers.delete(listener);
    };
  }, []);

  const commit = useCallback((next: VirtualSpeakerNode[]) => {
    nodesRef.current = next;
    setNodes(next);
    writingRef.current = true;
    persistSpeakerNodes(next);
    notifyRadarSubscribers();
    writingRef.current = false;
  }, []);

  const selectNode = useCallback(
    (node: VirtualSpeakerNode | null) => {
      if (activeNodeId === undefined) {
        setInternalActiveId(node ? node.id : null);
      }
      onSelectNode?.(node);
    },
    [activeNodeId, onSelectNode],
  );

  const patchNode = useCallback(
    (id: string, patch: Partial<VirtualSpeakerNode>) => {
      commit(nodesRef.current.map((node) => (node.id === id ? { ...node, ...patch } : node)));
    },
    [commit],
  );

  const handleAdd = useCallback(() => {
    const used = new Set(nodesRef.current.map((node) => node.id));
    let index = nodesRef.current.length + 1;
    let id = `sp-${index}`;
    while (used.has(id)) {
      index += 1;
      id = `sp-${index}`;
    }
    const created: VirtualSpeakerNode = {
      id,
      label: `S${index}`,
      azimuthDeg: Math.round(normalizeAzimuth(index * 45)),
      distance: 0.82,
      solo: false,
      muted: false,
    };
    commit([...nodesRef.current, created]);
  }, [commit]);

  const handleRemove = useCallback(
    (id: string) => {
      if (nodesRef.current.length <= 1) {
        return;
      }
      const next = nodesRef.current.filter((node) => node.id !== id);
      commit(next);
      if (activeId === id) {
        selectNode(next.length > 0 ? next[0] : null);
      }
    },
    [activeId, commit, selectNode],
  );

  const resetLayout = useCallback(() => {
    commit(RADAR_DEFAULT_NODES.map((node) => ({ ...node })));
    selectNode(null);
  }, [commit, selectNode]);

  const handleNodePointerDown = useCallback(
    (event: ReactPointerEvent<SVGGElement>, node: VirtualSpeakerNode) => {
      event.preventDefault();
      dragRef.current = node.id;
      setDragId(node.id);
      svgRef.current?.setPointerCapture?.(event.pointerId);
      selectNode(node);
    },
    [selectNode],
  );

  const moveDraggedNode = useCallback((clientX: number, clientY: number) => {
    const id = dragRef.current;
    const svg = svgRef.current;
    if (!id || !svg) {
      return;
    }
    const rect = svg.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) {
      return;
    }
    const x = ((clientX - rect.left) / rect.width) * RADAR_VIEW;
    const y = ((clientY - rect.top) / rect.height) * RADAR_VIEW;
    const dx = x - RADAR_CENTER;
    const dy = y - RADAR_CENTER;
    const distance = clampRadarDistance(Math.hypot(dx, dy) / RADAR_RADIUS);
    const azimuthDeg = Math.round(normalizeAzimuth((Math.atan2(dx, -dy) * 180) / Math.PI));
    const next = nodesRef.current.map((node) =>
      node.id === id ? { ...node, azimuthDeg, distance } : node,
    );
    nodesRef.current = next;
    setNodes(next);
  }, []);

  const handleSvgPointerMove = useCallback(
    (event: ReactPointerEvent<SVGSVGElement>) => {
      if (!dragRef.current) {
        return;
      }
      moveDraggedNode(event.clientX, event.clientY);
    },
    [moveDraggedNode],
  );

  const handleSvgPointerUp = useCallback(
    (event: ReactPointerEvent<SVGSVGElement>) => {
      const id = dragRef.current;
      if (!id) {
        return;
      }
      dragRef.current = null;
      setDragId(null);
      svgRef.current?.releasePointerCapture?.(event.pointerId);
      writingRef.current = true;
      persistSpeakerNodes(nodesRef.current);
      notifyRadarSubscribers();
      writingRef.current = false;
      const dragged = nodesRef.current.find((node) => node.id === id) ?? null;
      if (dragged) {
        selectNode(dragged);
      }
    },
    [selectNode],
  );

  return {
    activeId,
    activeNode,
    addSpeaker: handleAdd,
    dragId,
    handleNodePointerDown,
    handleSvgPointerMove,
    handleSvgPointerUp,
    nodes,
    patchNode,
    removeSpeaker: handleRemove,
    resetLayout,
    selectNode,
    svgRef,
  };
}

function radarReadout(activeNode: VirtualSpeakerNode | null): string {
  return activeNode
    ? `${activeNode.label} · 方位 ${formatAzimuth(activeNode.azimuthDeg)} · 距离 ${Math.round(
        activeNode.distance * 100,
      )}%`
    : "当前目标：全部声道";
}

/** 360° 可拖拽声场雷达（只画圆环 + 节点，尺寸交给 CSS 舞台）。 */
function RadarSvg({ radar }: { radar: SpeakerRadarControls }) {
  const {
    activeId,
    dragId,
    handleNodePointerDown,
    handleSvgPointerMove,
    handleSvgPointerUp,
    nodes,
    svgRef,
  } = radar;
  return (
    <svg
      ref={svgRef}
      className="lunac-audio-studio__radar"
      viewBox={`0 0 ${RADAR_VIEW} ${RADAR_VIEW}`}
      role="img"
      aria-label="虚拟扬声器声场雷达"
      onPointerMove={handleSvgPointerMove}
      onPointerUp={handleSvgPointerUp}
      onPointerCancel={handleSvgPointerUp}
    >
      <circle
        className="lunac-audio-studio__ring-track"
        cx={RADAR_CENTER}
        cy={RADAR_CENTER}
        r={RADAR_RADIUS}
      />
      <circle
        className="lunac-audio-studio__ring-track-inner"
        cx={RADAR_CENTER}
        cy={RADAR_CENTER}
        r={RADAR_RADIUS * 0.62}
      />
      <circle
        className="lunac-audio-studio__ring-track-inner"
        cx={RADAR_CENTER}
        cy={RADAR_CENTER}
        r={RADAR_RADIUS * 0.32}
      />
      <line
        x1={RADAR_CENTER - RADAR_RADIUS}
        y1={RADAR_CENTER}
        x2={RADAR_CENTER + RADAR_RADIUS}
        y2={RADAR_CENTER}
        stroke="rgba(var(--lunac-accent-rgb), 0.12)"
        strokeWidth={1}
      />
      <line
        x1={RADAR_CENTER}
        y1={RADAR_CENTER - RADAR_RADIUS}
        x2={RADAR_CENTER}
        y2={RADAR_CENTER + RADAR_RADIUS}
        stroke="rgba(var(--lunac-accent-rgb), 0.12)"
        strokeWidth={1}
      />
      <g className="lunac-audio-studio__head">
        <circle cx={RADAR_CENTER} cy={RADAR_CENTER} r={11} />
        <path d={`M ${RADAR_CENTER - 4} ${RADAR_CENTER + 3} a 4 4 0 0 0 8 0`} />
      </g>
      <text
        className="lunac-audio-studio__ring-caption"
        x={RADAR_CENTER}
        y={RADAR_CENTER - RADAR_RADIUS - 6}
        textAnchor="middle"
      >
        前
      </text>
      {nodes.map((node) => {
        const point = radarPoint(node);
        const active = node.id === activeId;
        return (
          <g
            key={node.id}
            className="lunac-audio-studio__speaker"
            data-active={active}
            data-dragging={node.id === dragId}
            style={{
              cursor: "pointer",
              touchAction: "none",
              opacity: node.muted ? 0.45 : 1,
            }}
            onPointerDown={(event) => handleNodePointerDown(event, node)}
          >
            <circle cx={point.x} cy={point.y} r={11} />
            <text x={point.x} y={point.y + 3} textAnchor="middle">
              {node.label}
            </text>
            {node.solo ? (
              <circle
                cx={point.x}
                cy={point.y}
                r={14}
                fill="none"
                stroke="rgba(var(--lunac-accent-rgb), 0.55)"
                strokeWidth={1}
              />
            ) : null}
            {node.muted ? (
              <line
                x1={point.x - 7}
                y1={point.y + 7}
                x2={point.x + 7}
                y2={point.y - 7}
                stroke="var(--lunac-danger)"
                strokeWidth={1.2}
                strokeLinecap="round"
              />
            ) : null}
          </g>
        );
      })}
    </svg>
  );
}

/** 单行扬声器通道表：`FL | -30° | 76% | S | M | 删`，行内轻量滚动。 */
function SpeakerChannelTable({ radar }: { radar: SpeakerRadarController }) {
  const { activeId, nodes, patchNode, removeSpeaker, selectNode } = radar;
  return (
    <div className="lunac-audio-studio__channel-table" aria-label="扬声器通道表">
      <div
        className="lunac-audio-studio__channel-row lunac-audio-studio__channel-row--head"
        aria-hidden="true"
      >
        <span>声道</span>
        <span>方位</span>
        <span>距离</span>
        <span>S</span>
        <span>M</span>
        <span>删</span>
      </div>
      {nodes.map((node) => {
        const active = node.id === activeId;
        return (
          <div
            key={node.id}
            className="lunac-audio-studio__channel-row"
            data-active={active ? "true" : "false"}
          >
            <button
              type="button"
              className="lunac-audio-studio__channel-pick"
              aria-pressed={active}
              aria-label={`切换到 ${node.label} 声道`}
              data-active={active ? "true" : "false"}
              onClick={() => selectNode(node)}
            >
              <span className="lunac-audio-studio__channel-name">{node.label}</span>
              <span className="lunac-audio-studio__channel-num">
                {formatAzimuth(node.azimuthDeg)}
              </span>
              <span className="lunac-audio-studio__channel-num">
                {Math.round(node.distance * 100)}%
              </span>
            </button>
            <button
              type="button"
              className="lunac-audio-studio__channel-flag"
              aria-pressed={node.solo}
              aria-label={`独奏 ${node.label}`}
              title="独奏"
              data-active={node.solo ? "true" : "false"}
              onClick={() =>
                patchNode(node.id, {
                  solo: !node.solo,
                  muted: !node.solo ? false : node.muted,
                })
              }
            >
              S
            </button>
            <button
              type="button"
              className="lunac-audio-studio__channel-flag"
              aria-pressed={node.muted}
              aria-label={`静音 ${node.label}`}
              title="静音"
              data-active={node.muted ? "true" : "false"}
              data-danger="true"
              onClick={() =>
                patchNode(node.id, {
                  muted: !node.muted,
                  solo: !node.muted ? false : node.solo,
                })
              }
            >
              M
            </button>
            <button
              type="button"
              className="lunac-audio-studio__channel-flag"
              aria-label={`移除扬声器 ${node.label}`}
              title="移除扬声器"
              disabled={nodes.length <= 1}
              onClick={() => removeSpeaker(node.id)}
            >
              删
            </button>
          </div>
        );
      })}
    </div>
  );
}

/**
 * Compact circular sound-field radar: click a node to retarget the tuning
 * channel, drag it to rewrite azimuth / distance, `S` solos, `M` mutes.
 * Kept for backwards compatibility; the dialog uses the stage + table split.
 */
export function VirtualSpeakerMiniRadar({
  activeNodeId,
  onSelectNode,
}: VirtualSpeakerMiniRadarProps) {
  const radar = useSpeakerRadar({ activeNodeId, onSelectNode });
  const { activeId, activeNode, addSpeaker, selectNode } = radar;
  const nodes = radar.nodes;
  return (
    <div style={RADAR_WRAP_STYLE}>
      <RadarSvg radar={radar} />

      <p style={RADAR_READOUT_STYLE}>{radarReadout(activeNode)}</p>

      <div style={RADAR_ACTIONS_STYLE}>
        <button
          type="button"
          className="lunac-audio-studio__chip"
          aria-pressed={activeId === null}
          style={radarPillStyle(activeId === null)}
          onClick={() => selectNode(null)}
        >
          全部
        </button>
        <button
          type="button"
          className="lunac-audio-studio__button"
          style={{ padding: "4px 10px", fontSize: 11 }}
          onClick={addSpeaker}
        >
          + 新增扬声器
        </button>
      </div>

      <div style={RADAR_LIST_STYLE}>
        {nodes.map((node) => (
          <div key={node.id} style={RADAR_ROW_STYLE}>
            <button
              type="button"
              className="lunac-audio-studio__chip"
              aria-pressed={node.id === activeId}
              aria-label={`切换到 ${node.label} 声道`}
              style={{ ...radarPillStyle(node.id === activeId), ...RADAR_ROW_PICK_STYLE }}
              onClick={() => selectNode(node)}
            >
              <span>{node.label}</span>
              <span>
                {formatAzimuth(node.azimuthDeg)} · {Math.round(node.distance * 100)}%
              </span>
            </button>
            <button
              type="button"
              className="lunac-audio-studio__chip"
              aria-pressed={node.solo}
              aria-label={`独奏 ${node.label}`}
              title="独奏"
              style={radarFlagStyle(node.solo, false)}
              onClick={() =>
                radar.patchNode(node.id, {
                  solo: !node.solo,
                  muted: !node.solo ? false : node.muted,
                })
              }
            >
              S
            </button>
            <button
              type="button"
              className="lunac-audio-studio__chip"
              aria-pressed={node.muted}
              aria-label={`静音 ${node.label}`}
              title="静音"
              style={radarFlagStyle(node.muted, true)}
              onClick={() =>
                radar.patchNode(node.id, {
                  muted: !node.muted,
                  solo: !node.muted ? false : node.solo,
                })
              }
            >
              M
            </button>
            <button
              type="button"
              className="lunac-audio-studio__chip"
              aria-label={`移除扬声器 ${node.label}`}
              style={radarFlagStyle(false, false)}
              disabled={nodes.length <= 1}
              onClick={() => radar.removeSpeaker(node.id)}
            >
              删
            </button>
          </div>
        ))}
      </div>
    </div>
  );
}

export function SpatialAudioPane({
  api = audioStudioApi,
  config: configProp,
  onConfigChange,
}: SpatialAudioPaneProps) {
  const [presets, setPresets] = useState<SpatialPreset[]>([]);
  const [config, setConfig] = useState<SpatialConfig>(configProp ?? EMPTY_CONFIG);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [lastDir, setLastDir] = useState<string | undefined>(undefined);
  const radar = useSpeakerRadar({});

  useEffect(() => {
    if (configProp) {
      setConfig(configProp);
      publishSpatialStatus(configProp);
    }
  }, [configProp]);

  useEffect(() => {
    let active = true;
    setLoading(true);
    api
      .getSpatialPresets()
      .then((result) => {
        if (!active) {
          return;
        }
        setPresets(result.presets);
        if (!configProp) {
          setConfig(result.config);
        }
        publishSpatialStatus(result.config);
        setError(null);
      })
      .catch(() => {
        if (active) {
          setError("读取空间音效预设失败，请确认守护进程在线后重试。");
        }
      })
      .finally(() => {
        if (active) {
          setLoading(false);
        }
      });
    return () => {
      active = false;
    };
  }, [api, configProp]);

  const applyPatch = useCallback(
    async (patch: Partial<SpatialConfig>) => {
      setConfig((current) => ({ ...current, ...patch }));
      setBusy(true);
      try {
        const next = await api.setSpatialConfig(patch);
        setConfig(next);
        publishSpatialStatus(next);
        setError(null);
        onConfigChange?.(next);
      } catch {
        setError("保存空间音效设置失败，请稍后重试。");
      } finally {
        setBusy(false);
      }
    },
    [api, onConfigChange],
  );

  const handleImport = useCallback(
    async (path: string) => {
      setLastDir(path.replace(/[\\/][^\\/]*$/, ""));
      const name = path.split(/[\\/]/).filter(Boolean).pop() ?? path;
      const imported: SpatialPreset = {
        id: path,
        name,
        description: "本地导入的 HRIR 脉冲响应",
        channels: 2,
        path,
        builtin: false,
      };
      setPresets((current) => [...current.filter((item) => item.path !== path), imported]);
      await applyPatch({ hrirPath: path, presetId: path });
    },
    [applyPatch],
  );

  const activePreset = useMemo(
    () => presets.find((item) => presetIdOf(item) === config.presetId) ?? null,
    [presets, config.presetId],
  );

  const modeLabel = config.mode === "native_71" ? "原生 7.1 双耳" : "立体声虚拟环绕";
  const chainLabel = config.mode === "native_71" ? "7.1 ch → 2.0 双耳" : "2.0 ch → 2.0 环绕";
  const wetDryPercent = percent(config.wetDry);

  return (
    <section className="lunac-audio-studio lunac-audio-studio--spatial" aria-label="空间音效 7.1">
      <header className="lunac-audio-studio__header">
        <div className="lunac-audio-studio__heading">
          <h3 className="lunac-audio-studio__title">空间音效 7.1 &amp; 扬声器配置</h3>
          <p className="lunac-audio-studio__subtitle">
            HRIR 双耳卷积，把多声道声场折叠进任意一副立体声耳机
          </p>
        </div>
        <div className="lunac-audio-studio__header-actions">
          <span
            className="lunac-audio-studio__badge lunac-audio-studio__badge--chain"
            data-tone={config.enabled ? "success" : "muted"}
            data-testid="spatial-chain-badge"
          >
            {chainLabel}
          </span>
          <span
            className="lunac-audio-studio__badge"
            data-tone={config.enabled ? "success" : "muted"}
          >
            {config.enabled ? "已启用" : "已关闭"}
          </span>
          <button
            type="button"
            className="lunac-audio-studio__toggle"
            role="switch"
            aria-checked={config.enabled}
            aria-label="空间音效开关"
            disabled={busy}
            onClick={() => void applyPatch({ enabled: !config.enabled })}
          >
            <span className="lunac-audio-studio__toggle-track" aria-hidden="true">
              <span className="lunac-audio-studio__toggle-thumb" />
            </span>
            <span className="lunac-audio-studio__toggle-label">空间音效开关</span>
          </button>
        </div>
      </header>

      {error ? (
        <p className="lunac-audio-studio__error" role="alert">
          {error}
        </p>
      ) : null}

      <div className="lunac-audio-studio__workbench">
        <div className="lunac-audio-studio__stage">
          <div className="lunac-audio-studio__card-head">
            <span className="lunac-audio-studio__card-title">声场雷达</span>
            <span className="lunac-audio-studio__card-meta">{modeLabel}</span>
          </div>

          <div className="lunac-audio-studio__stage-canvas">
            <RadarSvg radar={radar} />
          </div>

          <p className="lunac-audio-studio__stage-readout">{radarReadout(radar.activeNode)}</p>

          <div className="lunac-audio-studio__stage-actions">
            <button
              type="button"
              className="lunac-audio-studio__button lunac-audio-studio__stage-action"
              aria-pressed={radar.activeId === null}
              data-active={radar.activeId === null ? "true" : "false"}
              onClick={() => radar.selectNode(null)}
            >
              全部
            </button>
            <button
              type="button"
              className="lunac-audio-studio__button lunac-audio-studio__stage-action"
              onClick={radar.addSpeaker}
            >
              + 新增扬声器
            </button>
            <button
              type="button"
              className="lunac-audio-studio__button lunac-audio-studio__stage-action"
              onClick={radar.resetLayout}
            >
              重置 7.1
            </button>
          </div>
        </div>

        <div className="lunac-audio-studio__side">
          <div className="lunac-audio-studio__side-top">
            <div className="lunac-audio-studio__side-row">
              <fieldset className="lunac-audio-studio__field">
                <legend className="lunac-audio-studio__field-label">渲染模式</legend>
                <div
                  className="lunac-audio-studio__segmented"
                  role="radiogroup"
                  aria-label="渲染模式"
                >
                  {MODE_OPTIONS.map((option) => (
                    <button
                      key={option.value}
                      type="button"
                      role="radio"
                      aria-checked={config.mode === option.value}
                      className="lunac-audio-studio__segment"
                      data-active={config.mode === option.value}
                      disabled={busy}
                      onClick={() => void applyPatch({ mode: option.value })}
                    >
                      {option.label}
                    </button>
                  ))}
                </div>
              </fieldset>

              <div className="lunac-audio-studio__field">
                <div className="lunac-audio-studio__field-row">
                  <label className="lunac-audio-studio__field-label" htmlFor="lunac-spatial-wetdry">
                    Wet / Dry 混合
                  </label>
                  <span className="lunac-audio-studio__field-value">{wetDryPercent}%</span>
                </div>
                <input
                  id="lunac-spatial-wetdry"
                  className="lunac-audio-studio__range"
                  type="range"
                  min={0}
                  max={100}
                  step={1}
                  value={wetDryPercent}
                  disabled={busy}
                  aria-valuetext={`${wetDryPercent}%`}
                  onChange={(event) => {
                    const next = Number(event.currentTarget.value) / 100;
                    setConfig((current) => ({ ...current, wetDry: next }));
                  }}
                  onPointerUp={(event) => {
                    void applyPatch({ wetDry: Number(event.currentTarget.value) / 100 });
                  }}
                  onKeyUp={(event) => {
                    void applyPatch({ wetDry: Number(event.currentTarget.value) / 100 });
                  }}
                />
                <div className="lunac-audio-studio__range-scale" aria-hidden="true">
                  <span>0%</span>
                  <span>100%</span>
                </div>
              </div>
            </div>

            <div className="lunac-audio-studio__section-head">
              <span className="lunac-audio-studio__card-title">HRIR 预设</span>
              <span className="lunac-audio-studio__card-meta">
                {activePreset?.name ?? "内置默认"} · {activePreset ? activePreset.channels : 2} ch
              </span>
              <button
                type="button"
                className="lunac-audio-studio__button lunac-audio-studio__button--compact"
                style={{ marginLeft: "auto" }}
                disabled={busy}
                onClick={() => setPickerOpen(true)}
              >
                导入 HRIR (.wav)
              </button>
            </div>

            <div className="lunac-audio-studio__preset-scroll">
              {loading ? (
                <p className="lunac-audio-studio__hint" role="status">
                  正在读取预设列表…
                </p>
              ) : presets.length === 0 ? (
                <p className="lunac-audio-studio__hint">
                  还没有可用的 HRIR 脉冲库：内置默认卷积照常工作，导入本地 .wav 即可获得更精确的方位感。
                </p>
              ) : (
                <div className="lunac-audio-studio__preset-grid" role="list">
                  {presets.map((preset) => {
                    const id = presetIdOf(preset);
                    return (
                      <button
                        key={id}
                        type="button"
                        role="listitem"
                        className="lunac-audio-studio__preset"
                        data-active={config.presetId === id}
                        disabled={busy}
                        title={preset.path ?? preset.description}
                        onClick={() => void applyPatch({ presetId: id, hrirPath: preset.path })}
                      >
                        <span className="lunac-audio-studio__preset-name">{preset.name}</span>
                        <span className="lunac-audio-studio__preset-meta">
                          {preset.builtin ? "内置" : "已导入"} · {preset.channels} 声道
                        </span>
                        {preset.description ? (
                          <span className="lunac-audio-studio__preset-desc">
                            {preset.description}
                          </span>
                        ) : null}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          </div>

          <div className="lunac-audio-studio__side-bottom">
            <div className="lunac-audio-studio__section-head">
              <span className="lunac-audio-studio__card-title">扬声器通道</span>
              <span className="lunac-audio-studio__card-meta">{radar.nodes.length} 个节点</span>
            </div>
            <SpeakerChannelTable radar={radar} />
          </div>
        </div>
      </div>

      <FilePickerModal
        open={pickerOpen}
        title="导入 HRIR 脉冲响应"
        initialPath={lastDir}
        loadEntries={loadEntries}
        directoryMode={false}
        multiSelect={false}
        allowFolders={false}
        pickMode="file"
        onClose={() => setPickerOpen(false)}
        onAttach={(entries) => {
          const entry = entries[0];
          setPickerOpen(false);
          if (entry?.path) {
            void handleImport(entry.path);
          }
        }}
      />
    </section>
  );
}

export default SpatialAudioPane;
