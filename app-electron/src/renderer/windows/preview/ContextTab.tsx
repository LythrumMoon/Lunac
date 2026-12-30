/**
 * 上下文窗口可视化管理面板（Batch 7）。
 *
 * 四段结构：
 *   1. 顶部总览栏：SVG 环形占用率 + 已用/上限 + 缓存命中 + 原始/压缩/导出按钮 + 五大类分段进度条；
 *   2. 「已用上下文」比例色块卡片：按占比伸缩的横排色块（占比 0 的类别自动折叠）；
 *   3. 「随时间新增」柱状图：新增 / 总计 / 缓存 三视角切换；
 *   4. 「会话大户明细」：可展开分组 + 前 12 条明细 + 冻结前缀（配置与规则）。
 *
 * 所有数据来自宿主 props，缺省时退化为可读的空态；所有颜色走 CSS 变量。
 */

import { Fragment, useMemo, useState } from "react";
import { contextComposition } from "../chat/usageTelemetry";

export interface ContextTurnView {
  id?: string;
  role?: "user" | "assistant" | "system" | string;
  summary?: string;
  tokens?: number;
  durationMs?: number;
  /** B4: 该轮的完整用户输入原文（不截断）。 */
  userText?: string;
  /** B4: 该轮的完整助手回复原文（不截断）。 */
  assistantText?: string;
  /** B4: 兜底原文（宿主只有单段文本时使用）。 */
  rawText?: string;
}

export interface ContextTabData {
  sessionId?: string;
  messageCount?: number;
  provider?: string;
  model?: string;
  /** Host routing tier from `system:init`: clean_core / guided_core / desktop_full. */
  toolProfile?: string;
  /** Number of top-level tools advertised by `system:init`. */
  toolCount?: number;
  contextLimit?: number;
  totalTokens?: number;
  usagePercent?: number;
  inputTokens?: number;
  outputTokens?: number;
  reasoningTokens?: number;
  cacheReadTokens?: number;
  cacheCreationTokens?: number;
  /** 0..1 ratio of prompt tokens served from cache. */
  cacheHitRatio?: number;
  estimatedCost?: number;
  /** 本轮总消耗 = input + output + reasoning of the newest turn. */
  turnTotalTokens?: number;
  userMessages?: number;
  assistantMessages?: number;
  createdAt?: string | number;
  lastActiveAt?: string | number;
  /** Structured turns shown in the default view. */
  turns?: readonly ContextTurnView[];
  /** Raw message payloads rendered by the collapsible JSON view. */
  messages?: readonly unknown[];
  /** Context composition buckets. */
  systemPrefixTokens?: number;
  toolSchemaTokens?: number;
  historyTokens?: number;
  toolOutputTokens?: number;
}

/**
 * F3：上下文压缩的结构化结果。
 *
 * `idle` = 该会话此刻没有运行中的 agent 子进程 —— 不是失败，只是无可压缩的
 * 活会话；面板就地提示，绝不往对话流里插一条假的「压缩失败」助手气泡。
 */
export interface CompactContextResult {
  status: "dispatched" | "idle" | "failed";
  message: string;
}

export interface ContextTabProps {
  data?: ContextTabData;
  /** B5: 同步或异步都支持；异步完成后按钮才恢复可点。 */
  onCompact?: () => CompactContextResult | void | Promise<CompactContextResult | void>;
  onTrimToolOutputs?: () => void;
  onExport?: () => void;
}

function formatNumber(value?: number): string {
  if (value === undefined || !Number.isFinite(value)) {
    return "—";
  }
  return Math.max(0, Math.trunc(value)).toLocaleString("en-US");
}

function formatPercent(value?: number): string {
  if (value === undefined || !Number.isFinite(value)) {
    return "—";
  }
  return `${Math.min(100, Math.max(0, Math.round(value)))}%`;
}

/** Cache hit ratio; the host reports 0..1, an already-scaled value still works. */
function formatCacheRatio(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  const percent = value <= 1 ? value * 100 : value;
  return `${Number(percent.toFixed(1))}%`;
}

/** 缓存命中率的两位小数文本（总览栏专用）；不可用时返回 null。 */
function formatCacheHitPercent(value?: number): string | null {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return null;
  }
  const percent = value <= 1 ? value * 100 : value;
  return `${percent.toFixed(2)}%`;
}

/** 0..1 的缓存命中比；不可用时返回 null。 */
function cacheRatioValue(value?: number): number | null {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return null;
  }
  const ratio = value <= 1 ? value : value / 100;
  return Math.min(1, Math.max(0, ratio));
}

/** 767000 -> 767k；1000000 -> 1M。 */
function formatCompactTokens(value?: number): string {
  if (value === undefined || !Number.isFinite(value)) {
    return "—";
  }
  const abs = Math.abs(value);
  if (abs >= 1_000_000) {
    return `${Number((value / 1_000_000).toFixed(1))}M`;
  }
  if (abs >= 1_000) {
    return `${Math.round(value / 1_000)}k`;
  }
  return String(Math.trunc(value));
}

function formatCost(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  return `$${value.toFixed(value >= 1 ? 2 : 4)}`;
}

function formatTimestamp(value?: string | number): string {
  if (value === undefined || value === "") {
    return "—";
  }
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return String(value);
  }
  const pad = (part: number) => String(part).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(
    date.getHours(),
  )}:${pad(date.getMinutes())}`;
}

function formatDuration(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  if (value < 1000) {
    return `${Math.round(value)}ms`;
  }
  const seconds = value / 1000;
  if (seconds < 60) {
    return `${seconds.toFixed(1)}s`;
  }
  return `${Math.floor(seconds / 60)}m ${Math.round(seconds % 60)}s`;
}

function roleLabel(role?: string): string {
  if (role === "user") {
    return "用户";
  }
  if (role === "assistant") {
    return "助手";
  }
  if (role === "system") {
    return "系统";
  }
  return role || "消息";
}

/** Host routing tiers as the user-facing names; unknown values stay verbatim. */
const TOOL_PROFILE_LABELS: Record<string, string> = {
  clean_core: "CleanCore",
  guided_core: "GuidedCore",
  desktop_full: "DesktopFull",
};

function formatToolProfile(profile?: string, toolCount?: number): string {
  const key = (profile ?? "").trim();
  if (!key) {
    return "—";
  }
  const label = TOOL_PROFILE_LABELS[key.toLowerCase()] ?? key;
  if (toolCount === undefined || !Number.isFinite(toolCount) || toolCount < 0) {
    return label;
  }
  return `${label} · ${Math.trunc(toolCount)} 工具`;
}

type CategoryKind = "terminal" | "files" | "thinking" | "messages" | "system";
type DetailKind = "terminal" | "files" | "thinking" | "messages";
type ChartView = "new" | "total" | "cache";

const CATEGORY_LABEL: Record<CategoryKind, string> = {
  terminal: "终端",
  files: "文件",
  thinking: "思考",
  messages: "消息",
  system: "系统与工具",
};

const CATEGORY_ORDER: readonly CategoryKind[] = [
  "terminal",
  "files",
  "thinking",
  "messages",
  "system",
];

const DETAIL_ORDER: readonly DetailKind[] = ["terminal", "files", "thinking", "messages"];

const CHART_VIEWS: readonly { key: ChartView; label: string }[] = [
  { key: "new", label: "新增" },
  { key: "total", label: "总计" },
  { key: "cache", label: "缓存" },
];

/** 工具输出里归到「文件」读取的占比；用来把 toolOutputTokens 拆成 终端 / 文件 两类。 */
const FILE_READ_SHARE = 0.35;

/** 每组最多展示多少条明细。 */
const MAX_DETAIL_ITEMS = 12;

const COMMAND_HINT =
  /^(?:\$|>|npm |npx |pnpm |yarn |git |node |python |pwsh |powershell |cmd |cargo |go )/i;
const PATH_HINT =
  /(?:[A-Za-z]:\\|\/[\w.-]+\/|\b[\w.-]+\.(?:ts|tsx|js|jsx|mjs|cjs|json|md|css|scss|py|rs|go|java|yml|yaml|toml|sh|ps1|html)\b)/;

const RING_RADIUS = 26;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

function clampPercent(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }
  return Math.min(100, Math.max(0, value));
}

/** 单行化后的短标签，避免明细行被整段原文撑爆。 */
function shortLabel(text: string): string {
  const line = text.split(/\r?\n/).find((part) => part.trim().length > 0) ?? text;
  const trimmed = line.trim();
  return trimmed.length > 96 ? `${trimmed.slice(0, 95)}…` : trimmed;
}

function rawTextOf(turn: ContextTurnView): string {
  return [turn.userText, turn.assistantText, turn.rawText]
    .filter((part): part is string => Boolean(part))
    .join("\n\n");
}

/** 把一轮归到「终端 / 文件 / 思考 / 消息」之一（无显式分类字段时的确定性推断）。 */
function classifyTurn(turn: ContextTurnView, label: string): DetailKind {
  const role = (turn.role ?? "").toLowerCase();
  if (role === "tool") {
    return "terminal";
  }
  if (COMMAND_HINT.test(label)) {
    return "terminal";
  }
  if (PATH_HINT.test(label)) {
    return "files";
  }
  if (role === "assistant") {
    return "thinking";
  }
  return "messages";
}

interface HeavyItem {
  key: string;
  label: string;
  tokens: number;
  text: string;
}

/** 类别图标（纯 SVG，无 emoji）。 */
function CategoryIcon({ kind }: { kind: CategoryKind }) {
  return (
    <svg
      className="lunac-context-tab__icon"
      viewBox="0 0 16 16"
      width="14"
      height="14"
      aria-hidden="true"
      focusable="false"
    >
      {kind === "terminal" ? (
        <path
          d="M2.5 4.5l3 3-3 3M8.5 11h5"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.4"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      ) : null}
      {kind === "files" ? (
        <path
          d="M4 2.5h5l3 3v8H4zM9 2.5v3h3"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.3"
          strokeLinejoin="round"
        />
      ) : null}
      {kind === "thinking" ? (
        <path
          d="M8 2.5a4 4 0 00-2.3 7.3V12h4.6V9.8A4 4 0 008 2.5zM6.2 13.5h3.6"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.3"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      ) : null}
      {kind === "messages" ? (
        <path
          d="M2.5 4.5h11v6.5h-6l-3 2.2v-2.2h-2z"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.3"
          strokeLinejoin="round"
        />
      ) : null}
      {kind === "system" ? (
        <path
          d="M8 2.5l4.5 2v3.6c0 2.4-1.8 4.2-4.5 5.2-2.7-1-4.5-2.8-4.5-5.2V4.5zM6.2 8l1.4 1.4 2.4-2.6"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.3"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      ) : null}
    </svg>
  );
}

export function ContextTab({ data = {}, onCompact, onTrimToolOutputs, onExport }: ContextTabProps) {
  const [view, setView] = useState<"structured" | "raw">("structured");
  const [exportNote, setExportNote] = useState("");
  const [compacting, setCompacting] = useState(false);
  /** B4: 已展开原文的轮次 key 集合（就地展开，不动其他轮）。 */
  const [openRaw, setOpenRaw] = useState<Record<string, boolean>>({});
  const [copyNote, setCopyNote] = useState<Record<string, string>>({});
  const [chartView, setChartView] = useState<ChartView>("new");
  const [openGroups, setOpenGroups] = useState<Partial<Record<DetailKind, boolean>>>({});

  const toggleRaw = (key: string) =>
    setOpenRaw((prev) => ({ ...prev, [key]: !prev[key] }));

  const toggleGroup = (kind: DetailKind) =>
    setOpenGroups((prev) => ({ ...prev, [kind]: !prev[kind] }));

  const copyRaw = (key: string, text: string) => {
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) {
      setCopyNote((prev) => ({ ...prev, [key]: "复制失败" }));
      return;
    }
    void clipboard
      .writeText(text)
      .then(() => setCopyNote((prev) => ({ ...prev, [key]: "已复制" })))
      .catch(() => setCopyNote((prev) => ({ ...prev, [key]: "复制失败" })));
  };

  const triggerCompact = async () => {
    if (!onCompact || compacting) {
      return;
    }
    setCompacting(true);
    setExportNote("正在发送上下文压缩请求…");
    try {
      // F3：宿主现在会把结构化结果交回来（无需改对话流即可就地提示）。
      const result = await onCompact();
      if (result && typeof result === "object" && typeof result.message === "string") {
        setExportNote(result.message || "已发送上下文压缩请求");
      } else {
        setExportNote("已发送上下文压缩请求");
      }
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error ?? "");
      setExportNote(reason ? `压缩请求失败：${reason}` : "压缩请求失败");
    } finally {
      setCompacting(false);
    }
  };

  // The host reports the four buckets; when it only knows the total (an older
  // session restored without composition), split that total rather than leaving
  // the bar stuck at 0 next to a non-zero 词元总数.
  const buckets = useMemo<readonly [number, number, number, number]>(() => {
    const reported: [number, number, number, number] = [
      Math.max(0, Math.trunc(data.systemPrefixTokens ?? 0)),
      Math.max(0, Math.trunc(data.toolSchemaTokens ?? 0)),
      Math.max(0, Math.trunc(data.historyTokens ?? 0)),
      Math.max(0, Math.trunc(data.toolOutputTokens ?? 0)),
    ];
    const reportedTotal = reported.reduce((sum, value) => sum + value, 0);
    if (reportedTotal > 0) {
      return reported;
    }
    const fallback = contextComposition({ contextTokens: data.totalTokens ?? 0 });
    return [
      fallback.systemPrefixTokens,
      fallback.toolSchemaTokens,
      fallback.historyTokens,
      fallback.toolOutputTokens,
    ] as const;
  }, [
    data.systemPrefixTokens,
    data.toolSchemaTokens,
    data.historyTokens,
    data.toolOutputTokens,
    data.totalTokens,
  ]);

  const composition = [
    { kind: "system", label: "系统前缀", tokens: buckets[0] },
    { kind: "tools", label: "工具架构", tokens: buckets[1] },
    { kind: "history", label: "对话历史", tokens: buckets[2] },
    { kind: "outputs", label: "工具输出", tokens: buckets[3] },
  ];
  const compositionTotal = composition.reduce((sum, item) => sum + item.tokens, 0);

  /** 顶部总览：占用率 / 已用 / 上限。 */
  const occupancyPercent = useMemo(() => {
    if (data.usagePercent !== undefined && Number.isFinite(data.usagePercent)) {
      return clampPercent(data.usagePercent);
    }
    if (data.totalTokens !== undefined && data.contextLimit) {
      return clampPercent((data.totalTokens / data.contextLimit) * 100);
    }
    return undefined;
  }, [data.usagePercent, data.totalTokens, data.contextLimit]);

  const occupancyLevel =
    occupancyPercent === undefined
      ? "calm"
      : occupancyPercent >= 90
        ? "danger"
        : occupancyPercent >= 75
          ? "warn"
          : "calm";

  /**
   * 五大类构成。四桶被重新归入用户视角：
   *   系统与工具 = 系统前缀 + 工具架构；终端 / 文件 = 工具输出按经验占比拆分；
   *   思考 = 历史里的推理块；消息 = 其余历史。总和恒等于 compositionTotal。
   */
  const categories = useMemo(() => {
    const [systemPrefix, toolSchema, history, outputs] = buckets;
    const thinking = Math.min(history, Math.max(0, Math.trunc(data.reasoningTokens ?? 0)));
    const messages = Math.max(0, history - thinking);
    const files = Math.round(outputs * FILE_READ_SHARE);
    const terminal = Math.max(0, outputs - files);
    const tokensByKind: Record<CategoryKind, number> = {
      terminal,
      files,
      thinking,
      messages,
      system: systemPrefix + toolSchema,
    };
    const total = CATEGORY_ORDER.reduce((sum, kind) => sum + tokensByKind[kind], 0);
    const items = CATEGORY_ORDER.map((kind) => ({
      kind,
      label: CATEGORY_LABEL[kind],
      tokens: tokensByKind[kind],
      percent: total > 0 ? (tokensByKind[kind] / total) * 100 : 0,
    }));
    return { total, items };
  }, [buckets, data.reasoningTokens]);

  /** 「随时间新增」柱状图：新增 / 总计 / 缓存 三视角。 */
  const chart = useMemo(() => {
    const turns = data.turns ?? [];
    const ratio = cacheRatioValue(data.cacheHitRatio);
    const cacheRead = Math.max(0, Math.trunc(data.cacheReadTokens ?? 0));
    let cumulative = 0;
    const base = turns.map((turn, index) => {
      const tokens = Math.max(0, Math.trunc(turn.tokens ?? 0));
      cumulative += tokens;
      return { index, tokens, cumulative };
    });
    const totalIncrement = cumulative;
    const points = base.map((point) => {
      let cache = 0;
      if (ratio !== null) {
        cache = Math.round(point.tokens * ratio);
      } else if (cacheRead > 0 && totalIncrement > 0) {
        cache = Math.round((cacheRead * point.tokens) / totalIncrement);
      }
      return { ...point, cache };
    });
    return { points, total: totalIncrement };
  }, [data.turns, data.cacheHitRatio, data.cacheReadTokens]);

  const chartValues = chart.points.map((point) =>
    chartView === "new" ? point.tokens : chartView === "total" ? point.cumulative : point.cache,
  );
  const chartMax = chartValues.length > 0 ? Math.max(1, ...chartValues) : 0;

  /** 「会话大户明细」分组（每组最多前 12 条）。 */
  const heavyGroups = useMemo(() => {
    const grouped: Record<DetailKind, HeavyItem[]> = {
      terminal: [],
      files: [],
      thinking: [],
      messages: [],
    };
    (data.turns ?? []).forEach((turn, index) => {
      const tokens = Math.max(0, Math.trunc(turn.tokens ?? 0));
      const label = shortLabel(
        turn.summary || turn.userText || turn.assistantText || turn.rawText || "（无摘要）",
      );
      const kind = classifyTurn(turn, label);
      grouped[kind].push({
        key: `item:${turn.id ?? index}`,
        label,
        tokens,
        text: rawTextOf(turn),
      });
    });
    return DETAIL_ORDER.map((kind) => {
      const category = categories.items.find((item) => item.kind === kind);
      const items = [...grouped[kind]]
        .sort((left, right) => right.tokens - left.tokens)
        .slice(0, MAX_DETAIL_ITEMS);
      return {
        kind,
        label: CATEGORY_LABEL[kind],
        tokens: category?.tokens ?? 0,
        percent: category?.percent ?? 0,
        items,
      };
    });
  }, [data.turns, categories]);

  const rawJson = useMemo(() => {
    const payload = data.messages ?? data.turns ?? [];
    try {
      return JSON.stringify(payload, null, 2);
    } catch {
      return "[]";
    }
  }, [data.messages, data.turns]);

  const metrics: ReadonlyArray<[string, string]> = [
    ["会话 ID", data.sessionId || "—"],
    // 消息数 = user + assistant messages. The turn count lives in 结构化轮次.
    [
      "消息数",
      formatNumber(
        data.messageCount ??
          (data.userMessages !== undefined || data.assistantMessages !== undefined
            ? (data.userMessages ?? 0) + (data.assistantMessages ?? 0)
            : undefined),
      ),
    ],
    ["提供商", data.provider || "—"],
    ["模型", data.model || "—"],
    ["路由档位", formatToolProfile(data.toolProfile, data.toolCount)],
    ["上下文限制", formatNumber(data.contextLimit)],
    // 词元总数 is the current CONTEXT-WINDOW occupancy, not the turn's spend.
    ["词元总数", formatNumber(data.totalTokens)],
    ["使用率", formatPercent(data.usagePercent)],
    ["本轮总消耗", formatNumber(data.turnTotalTokens)],
    ["输入", formatNumber(data.inputTokens)],
    ["输出", formatNumber(data.outputTokens)],
    ["推理", formatNumber(data.reasoningTokens)],
    ["缓存读取", formatNumber(data.cacheReadTokens)],
    ["缓存写入", formatNumber(data.cacheCreationTokens)],
    ["缓存命中", formatCacheRatio(data.cacheHitRatio)],
    ["预估费用", formatCost(data.estimatedCost)],
    ["用户消息", formatNumber(data.userMessages)],
    ["助手消息", formatNumber(data.assistantMessages)],
    ["创建时间", formatTimestamp(data.createdAt)],
    ["最后活动", formatTimestamp(data.lastActiveAt)],
  ];

  const exportSession = () => {
    if (onExport) {
      onExport();
      return;
    }
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) {
      setExportNote("暂无可用的导出通道");
      return;
    }
    void clipboard
      .writeText(rawJson)
      .then(() => setExportNote("已复制到剪贴板"))
      .catch(() => setExportNote("导出失败"));
  };

  const cacheHitText = formatCacheHitPercent(data.cacheHitRatio);
  const visibleCategories = categories.items.filter((item) => item.tokens > 0);
  const frozenTokens = buckets[0] + buckets[1];
  const dynamicTokens = Math.max(0, compositionTotal - frozenTokens);
  const ringRatio = occupancyPercent === undefined ? 0 : occupancyPercent / 100;

  return (
    <section className="lunac-context-tab" data-testid="context-tab" aria-label="上下文">
      <header className="lunac-context-tab__head">
        <div>
          <div className="lunac-context-tab__title">上下文</div>
          <div className="lunac-context-tab__subtitle">
            {data.sessionId ? `会话 ${data.sessionId}` : "当前会话的上下文占用与构成"}
          </div>
        </div>
      </header>

      {/* 2C：概览 / 更多明细 / 逐轮原文 全部放进同一全宽纵向容器，
          保证左右边缘严格对齐（不再各自带 margin 造成参差错位）。 */}
      <div className="lunac-context-tab__body">
      {/* 1. 顶部总览栏 */}
      <div className="lunac-context-tab__overview" data-testid="context-overview">
        <div className="lunac-context-tab__overview-main">
          <div
            className="lunac-context-tab__ring-wrap"
            data-level={occupancyLevel}
            data-testid="context-occupancy-ring"
          >
            <svg className="lunac-context-tab__ring" viewBox="0 0 64 64" aria-hidden="true">
              <circle
                className="lunac-context-tab__ring-track"
                cx="32"
                cy="32"
                r={RING_RADIUS}
              />
              <circle
                className="lunac-context-tab__ring-value"
                cx="32"
                cy="32"
                r={RING_RADIUS}
                strokeDasharray={RING_CIRCUMFERENCE}
                strokeDashoffset={RING_CIRCUMFERENCE * (1 - ringRatio)}
                transform="rotate(-90 32 32)"
              />
            </svg>
            <span className="lunac-context-tab__ring-label" data-testid="context-occupancy-percent">
              {formatPercent(occupancyPercent)}
            </span>
          </div>

          <div className="lunac-context-tab__overview-figures">
            <div className="lunac-context-tab__occupancy" data-testid="context-occupancy-usage">
              {formatCompactTokens(data.totalTokens)}
              <span className="lunac-context-tab__occupancy-sep"> / </span>
              {formatCompactTokens(data.contextLimit)}
            </div>
            <div className="lunac-context-tab__overview-meta">
              <span className="lunac-context-tab__overview-caption">已用 / 上限</span>
              {cacheHitText ? (
                <span className="lunac-context-tab__cache-hit" data-testid="context-cache-hit">
                  缓存命中 {cacheHitText}
                </span>
              ) : null}
            </div>
          </div>

          <div
            className="lunac-context-tab__actions lunac-context-tab__overview-actions"
            data-testid="context-action-bar"
          >
            <button
              type="button"
              className="lunac-context-tab__action"
              data-testid="context-raw-view-button"
              data-active={view === "raw" ? "true" : "false"}
              aria-pressed={view === "raw"}
              aria-label={view === "raw" ? "结构化" : "Raw JSON"}
              onClick={() => setView((prev) => (prev === "raw" ? "structured" : "raw"))}
            >
              原始
            </button>
            <button
              type="button"
              className="lunac-context-tab__action"
              data-testid="context-compact-button"
              aria-label="触发上下文压缩"
              disabled={compacting || !onCompact}
              aria-busy={compacting}
              onClick={() => void triggerCompact()}
            >
              {compacting ? "压缩中…" : "压缩"}
            </button>
            <button
              type="button"
              className="lunac-context-tab__action lunac-context-tab__action--primary"
              data-testid="context-export-button"
              aria-label="导出会话"
              onClick={exportSession}
            >
              导出
            </button>
          </div>
        </div>

        <div className="lunac-context-tab__ratio-bar" aria-hidden="true">
          {visibleCategories.map((item) => (
            <span
              key={item.kind}
              className="lunac-context-tab__ratio-seg"
              data-kind={item.kind}
              style={{ width: `${item.percent}%` }}
            />
          ))}
        </div>

        {exportNote ? (
          <span className="lunac-context-tab__note" role="status">
            {exportNote}
          </span>
        ) : null}
      </div>

      {/* 2. 已用上下文比例色块卡片 */}
      <div className="lunac-context-tab__cards" data-testid="context-category-cards">
        {visibleCategories.length > 0 ? (
          visibleCategories.map((item) => (
            <div
              className="lunac-context-tab__card"
              key={item.kind}
              data-kind={item.kind}
              data-testid={`context-category-${item.kind}`}
              style={{ flexGrow: Math.max(item.percent, 1) }}
            >
              <span className="lunac-context-tab__card-top">
                <CategoryIcon kind={item.kind} />
                <span className="lunac-context-tab__card-name">{item.label}</span>
              </span>
              <span className="lunac-context-tab__card-pct">
                {`${Number(item.percent.toFixed(1))}%`}
              </span>
              <span className="lunac-context-tab__card-tokens">
                {formatNumber(item.tokens)} 词元
              </span>
            </div>
          ))
        ) : (
          <div className="lunac-context-tab__empty">暂无上下文占用数据</div>
        )}
      </div>

      {/* F3：次要明细全部收进一个默认收起的折叠块 —— 页面主体只剩
          「顶部总览 / 占比网格 / 原始消息 JSON」三块，不再堆叠六段。 */}
      <details className="lunac-context-tab__more" data-testid="context-more">
        <summary>
          更多明细 · 趋势 / 会话大户 / 构成 / 指标
        </summary>
      {/* 3. 随时间新增柱状图 */}
      <div className="lunac-context-tab__chart" data-testid="context-chart">
        <div className="lunac-context-tab__section-head">
          <span>随时间新增</span>
          <div className="lunac-context-tab__pills" role="group" aria-label="柱状图视角">
            {CHART_VIEWS.map((option) => (
              <button
                key={option.key}
                type="button"
                className="lunac-context-tab__pill"
                data-testid={`context-chart-view-${option.key}`}
                data-active={chartView === option.key ? "true" : "false"}
                aria-pressed={chartView === option.key}
                onClick={() => setChartView(option.key)}
              >
                {option.label}
              </button>
            ))}
          </div>
        </div>
        {chart.points.length > 0 ? (
          <>
            <div className="lunac-context-tab__chart-bars">
              {chart.points.map((point, index) => (
                <span
                  className="lunac-context-tab__bar"
                  key={point.index}
                  data-testid="context-chart-bar"
                  title={`#${index + 1} · ${formatNumber(chartValues[index])}`}
                >
                  <span
                    className="lunac-context-tab__bar-fill"
                    data-kind={chartView}
                    style={{
                      height: `${Math.max(2, (chartValues[index] / chartMax) * 100)}%`,
                    }}
                  />
                </span>
              ))}
            </div>
            <div className="lunac-context-tab__chart-foot">
              <span>#1</span>
              <span data-testid="context-chart-peak">
                峰值 {chartView === "new" ? "+" : ""}
                {formatCompactTokens(chartMax)}
              </span>
              <span data-testid="context-chart-total">
                #{chart.points.length} · 累计 {formatCompactTokens(chart.total)}
              </span>
            </div>
          </>
        ) : (
          <div className="lunac-context-tab__empty">暂无轮次数据</div>
        )}
      </div>

      {/* 4. 会话大户明细 */}
      <div className="lunac-context-tab__groups" data-testid="context-groups">
        <div className="lunac-context-tab__section-head">
          <span>会话大户明细</span>
          <span className="lunac-context-tab__section-meta">
            {formatNumber(categories.total)} 词元
          </span>
          <button
            type="button"
            className="lunac-context-tab__action"
            data-testid="context-trim-outputs-button"
            aria-label="裁剪大工具输出"
            onClick={() => onTrimToolOutputs?.()}
          >
            清理冗余输出
          </button>
        </div>
        {heavyGroups.map((group) => {
          const expanded = Boolean(openGroups[group.kind]);
          return (
            <div className="lunac-context-tab__group" key={group.kind} data-kind={group.kind}>
              <button
                type="button"
                className="lunac-context-tab__group-head"
                data-testid={`context-group-toggle-${group.kind}`}
                aria-expanded={expanded}
                onClick={() => toggleGroup(group.kind)}
              >
                <span className="lunac-context-tab__group-name">
                  <CategoryIcon kind={group.kind} />
                  {group.label}
                </span>
                <span className="lunac-context-tab__group-bar" aria-hidden="true">
                  <span
                    className="lunac-context-tab__group-bar-fill"
                    style={{ width: `${clampPercent(group.percent)}%` }}
                  />
                </span>
                <span className="lunac-context-tab__group-tokens">
                  {formatNumber(group.tokens)}
                </span>
                <span className="lunac-context-tab__group-pct">
                  {`${Number(group.percent.toFixed(1))}%`}
                </span>
              </button>
              {expanded ? (
                <div
                  className="lunac-context-tab__group-body"
                  data-testid={`context-group-items-${group.kind}`}
                >
                  {group.items.length > 0 ? (
                    group.items.map((item) => {
                      const itemExpanded = Boolean(openRaw[item.key]);
                      return (
                        <Fragment key={item.key}>
                          <div className="lunac-context-tab__group-item">
                            <span className="lunac-context-tab__group-item-label" title={item.label}>
                              {item.label}
                            </span>
                            <span className="lunac-context-tab__group-item-tokens">
                              {formatNumber(item.tokens)}
                            </span>
                            {item.text ? (
                              <button
                                type="button"
                                className="lunac-context-tab__action"
                                data-testid="context-item-toggle-raw"
                                data-group={group.kind}
                                aria-expanded={itemExpanded}
                                onClick={() => toggleRaw(item.key)}
                              >
                                {itemExpanded ? "收起原文" : "查看原文"}
                              </button>
                            ) : null}
                          </div>
                          {itemExpanded && item.text ? (
                            <div className="lunac-context-tab__raw">
                              <pre>{item.text}</pre>
                            </div>
                          ) : null}
                        </Fragment>
                      );
                    })
                  ) : (
                    <div className="lunac-context-tab__empty">暂无明细条目</div>
                  )}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>

      {/* 配置与规则：冻结前缀 */}
      <div className="lunac-context-tab__frozen" data-testid="context-frozen-prefix">
        <div className="lunac-context-tab__section-head">
          <span>配置与规则</span>
          <span className="lunac-context-tab__section-meta">
            {formatNumber(frozenTokens)} 词元 · 冻结前缀
          </span>
        </div>
        <div className="lunac-context-tab__frozen-row" data-testid="context-frozen-system">
          <span>系统提示词</span>
          <span className="lunac-context-tab__frozen-value">{formatNumber(buckets[0])}</span>
        </div>
        <div className="lunac-context-tab__frozen-row" data-testid="context-frozen-tools">
          <span>工具目录</span>
          <span className="lunac-context-tab__frozen-value">{formatNumber(buckets[1])}</span>
        </div>
        <div className="lunac-context-tab__note">
          只读固定前缀不随会话增长；动态会话上下文 {formatNumber(dynamicTokens)} 词元
        </div>
      </div>

      {/* 宿主上报的四桶构成（保留原有精确数值） */}
      <div className="lunac-context-tab__composition" data-testid="context-composition">
        <div className="lunac-context-tab__section-head">
          <span>上下文构成</span>
          <span className="lunac-context-tab__section-meta">
            {formatNumber(compositionTotal)} 词元
          </span>
        </div>
        <div className="lunac-context-tab__stack" aria-hidden="true">
          {composition.map((item) => (
            <span
              key={item.kind}
              className="lunac-context-tab__stack-seg"
              data-kind={item.kind}
              style={{
                width: `${compositionTotal > 0 ? (item.tokens / compositionTotal) * 100 : 0}%`,
              }}
            />
          ))}
        </div>
        <div className="lunac-context-tab__legend">
          {composition.map((item) => (
            <span className="lunac-context-tab__legend-item" key={item.kind}>
              <span
                className="lunac-context-tab__legend-dot"
                data-kind={item.kind}
                aria-hidden="true"
              />
              <span>{item.label}</span>
              <span className="lunac-context-tab__legend-value">
                {formatNumber(item.tokens)}
              </span>
            </span>
          ))}
        </div>
      </div>

      {/* 会话指标（次要信息，默认折叠） */}
      <details className="lunac-context-tab__raw" data-testid="context-metrics">
        <summary>会话指标</summary>
        <div className="lunac-context-tab__grid" data-testid="context-metric-grid">
          {metrics.map(([label, value]) => (
            <div className="lunac-context-tab__metric" key={label}>
              <span className="lunac-context-tab__metric-label">{label}</span>
              <span className="lunac-context-tab__metric-value" title={value}>
                {value}
              </span>
            </div>
          ))}
        </div>
      </details>
      </details>

      {view === "structured" ? (
        <details className="lunac-context-tab__raw" data-testid="context-turns">
          <summary>
            逐轮原文 · {formatNumber(data.turns?.length ?? 0)} 轮
          </summary>
          {data.turns && data.turns.length > 0 ? (
            data.turns.map((turn, index) => {
              const key = turn.id ?? `turn-${index}`;
              const rawParts = [
                turn.userText ? { label: "用户", text: turn.userText } : null,
                turn.assistantText ? { label: "助手", text: turn.assistantText } : null,
                turn.rawText ? { label: "原文", text: turn.rawText } : null,
              ].filter(Boolean) as { label: string; text: string }[];
              const rawCopy = rawParts.map((part) => part.text).join("\n\n");
              const expanded = Boolean(openRaw[key]);
              return (
                <Fragment key={key}>
                  <div className="lunac-context-tab__turn" data-testid="context-turn">
                    <span className="lunac-context-tab__turn-role">{roleLabel(turn.role)}</span>
                    <span className="lunac-context-tab__turn-text">
                      {turn.summary || "（无摘要）"}
                    </span>
                    <span className="lunac-context-tab__turn-meta">
                      {formatNumber(turn.tokens)} · {formatDuration(turn.durationMs)}
                    </span>
                  </div>
                  {rawParts.length > 0 ? (
                    <div data-testid="context-turn-raw">
                      <button
                        type="button"
                        className="lunac-context-tab__action"
                        data-testid="context-turn-toggle-raw"
                        aria-expanded={expanded}
                        onClick={() => toggleRaw(key)}
                      >
                        {expanded ? "收起原文" : "查看原文"}
                      </button>
                      {expanded ? (
                        <>
                          <button
                            type="button"
                            className="lunac-context-tab__action"
                            data-testid="context-turn-copy-raw"
                            onClick={() => copyRaw(key, rawCopy)}
                          >
                            复制原文
                          </button>
                          {copyNote[key] ? (
                            <span className="lunac-context-tab__note" role="status">
                              {copyNote[key]}
                            </span>
                          ) : null}
                          <div className="lunac-context-tab__raw">
                            {rawParts.map((part) => (
                              <div key={part.label}>
                                <span className="lunac-context-tab__turn-role">
                                  {part.label}
                                </span>
                                <pre>{part.text}</pre>
                              </div>
                            ))}
                          </div>
                        </>
                      ) : null}
                    </div>
                  ) : null}
                </Fragment>
              );
            })
          ) : (
            <div className="lunac-context-tab__empty">暂无轮次数据</div>
          )}
        </details>
      ) : (
        <details className="lunac-context-tab__raw" data-testid="context-raw-json" open>
          <summary>原始消息 JSON</summary>
          <pre>{rawJson}</pre>
        </details>
      )}
      </div>
    </section>
  );
}
