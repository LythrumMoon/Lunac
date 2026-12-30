/**
 * Wave 5C：模型路由 / 视觉槽 / 容灾链的共享工具与控件。
 *
 * 「角色用途标签」与「容灾降级目标」都收敛进「编辑模型」弹窗，映射关系如下
 * （与 `config/ai/routing.json` 的 `routing` 字段 100% 向下兼容）：
 *   - `主对话`     → `tiers.deep`
 *   - `力工后台`   → `tiers.balanced` + `tiers.fast`
 *   - `视觉看屏`   → `/api/ai/models` 的 `visionModelId`
 *   - `仅容灾备选` → 进入有序 `fallbackChain`
 *   - 容灾降级目标 → `fallbackChain` 里紧跟该模型之后的那一环（触发 429/5xx/超时后接手）
 *
 * 下拉一律用项目自绘的 `.lunac-dropdown` 控件（WebView2 不渲染原生 select 弹层）。
 */

import { useEffect, useRef, useState } from "react";

import {
  DaemonClient,
  EMPTY_MODEL_ROUTING,
  type ModelRoutingConfig,
  type ModelRoutingSnapshot,
} from "../../api/daemonClient";
import type { DaemonHandshake } from "../../api/types";
import type { ModelProfile } from "./modelPresets";

export const FOLLOW_CURRENT = "跟随当前模型";

export interface ModelOption {
  id: string;
  label: string;
  meta: string;
}

export function optionsFrom(models: readonly ModelProfile[]): ModelOption[] {
  const seen = new Set<string>();
  const options: ModelOption[] = [];
  for (const model of models) {
    const id = (model.id ?? "").trim();
    if (!id || seen.has(id)) {
      continue;
    }
    seen.add(id);
    const name = (model.name ?? "").trim();
    const modelId = (model.model ?? "").trim();
    options.push({
      id,
      label: name || modelId || id,
      meta: [model.provider, modelId].filter(Boolean).join(" · "),
    });
  }
  return options;
}

export function labelFor(options: readonly ModelOption[], id: string): string {
  if (!id) {
    return FOLLOW_CURRENT;
  }
  return options.find((option) => option.id === id)?.label ?? id;
}

/** 从 Electron preload 的 daemon 握手取一个客户端；拿不到（纯渲染 / 未连接）返回 null。 */
export async function resolveModelClient(): Promise<DaemonClient | null> {
  if (typeof window === "undefined") {
    return null;
  }
  const host = (window as unknown as {
    lunac?: { getDaemon?: () => Promise<DaemonHandshake | null> };
  }).lunac;
  const getDaemon = host?.getDaemon;
  if (typeof getDaemon !== "function") {
    return null;
  }
  try {
    const handshake = await getDaemon();
    return handshake ? new DaemonClient({ handshake }) : null;
  } catch {
    return null;
  }
}

export function emptyRouting(): ModelRoutingConfig {
  return {
    tiers: { ...EMPTY_MODEL_ROUTING.tiers },
    fallbackChain: [...EMPTY_MODEL_ROUTING.fallbackChain],
    budget: { ...EMPTY_MODEL_ROUTING.budget },
  };
}

/* ---------------------------------------------------------------- 角色标签 */

export type ModelRoleTagId = "chat" | "vision" | "worker" | "fallback";

export interface ModelRoleTag {
  id: ModelRoleTagId;
  /** 徽章 / 胶囊上的短名。 */
  label: string;
  /** 悬停提示里的完整说明。 */
  hint: string;
}

export const MODEL_ROLE_TAGS: readonly ModelRoleTag[] = [
  { id: "chat", label: "主对话", hint: "主力对话模型（角色路由的规划/深槽）" },
  { id: "vision", label: "视觉看屏", hint: "截屏分析、桌宠看屏与桌面视觉兜底" },
  { id: "worker", label: "力工后台", hint: "按步骤执行与后台杂活（标题总结、压缩、轻检索）" },
  { id: "fallback", label: "仅容灾备选", hint: "加入容灾降级链，只在主模型失败时接手" },
];

export function hasRoleTag(
  modelId: string,
  tag: ModelRoleTagId,
  config: ModelRoutingConfig | null,
  visionModelId: string,
): boolean {
  switch (tag) {
    case "chat":
      return config?.tiers.deep === modelId;
    case "worker":
      return config?.tiers.balanced === modelId || config?.tiers.fast === modelId;
    case "vision":
      return Boolean(visionModelId) && visionModelId === modelId;
    case "fallback":
      return config?.fallbackChain.includes(modelId) === true;
    default:
      return false;
  }
}

/** 该模型命中的角色标签，按 `MODEL_ROLE_TAGS` 顺序返回（列表徽章与弹窗胶囊共用）。 */
export function roleTagsFor(
  modelId: string,
  config: ModelRoutingConfig | null,
  visionModelId: string,
): ModelRoleTag[] {
  return MODEL_ROLE_TAGS.filter((tag) => hasRoleTag(modelId, tag.id, config, visionModelId));
}

/* -------------------------------------------------------------- 容灾降级链 */

/**
 * 该模型的容灾降级目标（空 = 未指定）。
 *
 * 主对话模型（`primary`）不进容灾链，它的降级目标就是链首 `chain[0]`；
 * 其余模型只有在链里、且后面还排着别人才有降级目标。
 */
export function fallbackTargetOf(
  chain: readonly string[],
  modelId: string,
  primary = false,
): string {
  const index = chain.indexOf(modelId);
  if (index >= 0) {
    return chain[index + 1] ?? "";
  }
  return primary ? chain[0] ?? "" : "";
}

/**
 * 把 `modelId → targetId` 这条降级关系写进有序链：
 * 主对话模型只把备选顶到链首（自己不进链），其余模型则把 `modelId`
 * 紧跟 `targetId` 之前排到链尾。`targetId` 为空 = 摘掉这条关系。
 */
export function withFallbackTarget(
  chain: readonly string[],
  modelId: string,
  targetId: string,
  primary = false,
): string[] {
  const rest = chain.filter((entry) => entry !== modelId && entry !== targetId);
  if (!targetId || targetId === modelId) {
    return chain.filter((entry) => entry !== modelId);
  }
  return primary ? [targetId, ...rest] : [...rest, modelId, targetId];
}

/**
 * 把弹窗里选好的「用途标签 + 容灾降级目标」折算回 `routing` 配置。
 * 未涉及的模型与其顺序保持不动。
 */
export function withModelRoleTags(input: {
  config: ModelRoutingConfig | null;
  modelId: string;
  tags: readonly ModelRoleTagId[];
  fallbackTarget: string;
}): ModelRoutingConfig {
  const base = input.config ?? emptyRouting();
  const { modelId } = input;
  const has = (tag: ModelRoleTagId) => input.tags.includes(tag);
  const tiers = { ...base.tiers };

  if (has("chat")) {
    tiers.deep = modelId;
  } else if (tiers.deep === modelId) {
    delete tiers.deep;
  }
  for (const tier of ["balanced", "fast"] as const) {
    if (has("worker")) {
      tiers[tier] = modelId;
    } else if (tiers[tier] === modelId) {
      delete tiers[tier];
    }
  }

  const withoutSelf = base.fallbackChain.filter((entry) => entry !== modelId);
  const chained = has("fallback") ? [...withoutSelf, modelId] : withoutSelf;
  // 主对话模型（且没勾「仅容灾备选」）不进容灾链，只把备选顶到链首。
  const primary = has("chat") && !has("fallback");
  const fallbackChain = withFallbackTarget(
    chained,
    modelId,
    input.fallbackTarget.trim(),
    primary,
  );

  return {
    ...base,
    tiers,
    fallbackChain,
    budget: { ...base.budget },
  };
}

/** 容灾降级目标下拉选项：除了自己之外的已保存模型。 */
export function fallbackOptionsFrom(
  models: readonly ModelProfile[],
  modelId: string,
): ModelOption[] {
  return optionsFrom(models).filter((option) => option.id !== modelId);
}

/* -------------------------------------------------------------- 主题下拉框 */

export interface RoutePickerProps {
  label: string;
  value: string;
  options: readonly ModelOption[];
  includeEmpty?: boolean;
  emptyLabel?: string;
  emptyMeta?: string;
  disabled?: boolean;
  onChange: (id: string) => void;
}

/** 自绘下拉（按钮 + listbox），与 `.lunac-dropdown` 视觉一体，禁用原生 select。 */
export function RoutePicker({
  label,
  value,
  options,
  includeEmpty = false,
  emptyLabel = FOLLOW_CURRENT,
  emptyMeta = "不启用该档的显式分流",
  disabled = false,
  onChange,
}: RoutePickerProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    return () => document.removeEventListener("mousedown", onPointerDown);
  }, [open]);

  const choose = (id: string) => {
    onChange(id);
    setOpen(false);
  };
  const visible = value ? labelFor(options, value) : emptyLabel;

  return (
    <div className="lunac-dropdown lunac-routing-picker" ref={rootRef}>
      <button
        type="button"
        className="lunac-dropdown__trigger"
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen((current) => !current)}
      >
        <span>{visible}</span>
        <svg
          width="12"
          height="12"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M6 9l6 6 6-6" />
        </svg>
      </button>
      {open ? (
        <ul
          className="lunac-dropdown__menu lunac-routing-picker__menu"
          role="listbox"
          aria-label={label}
        >
          {includeEmpty ? (
            <li
              role="option"
              aria-label={emptyLabel}
              aria-selected={value === ""}
              tabIndex={0}
              className="lunac-dropdown__option"
              data-active={value === "" ? "true" : "false"}
              onClick={() => choose("")}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  choose("");
                }
              }}
            >
              <span className="lunac-routing-option__label">{emptyLabel}</span>
              <span className="lunac-routing-option__meta">{emptyMeta}</span>
            </li>
          ) : null}
          {options.map((option) => {
            const active = option.id === value;
            return (
              <li
                key={option.id}
                role="option"
                aria-label={option.label}
                aria-selected={active}
                tabIndex={0}
                className="lunac-dropdown__option"
                data-active={active ? "true" : "false"}
                onClick={() => choose(option.id)}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    choose(option.id);
                  }
                }}
              >
                <span className="lunac-routing-option__label">{option.label}</span>
                {option.meta ? (
                  <span className="lunac-routing-option__meta">{option.meta}</span>
                ) : null}
              </li>
            );
          })}
        </ul>
      ) : null}
    </div>
  );
}

/* ------------------------------------------------------------ 路由配置读写 */

export interface RoutingSnapshotResult {
  client: DaemonClient | null;
  snapshot: ModelRoutingSnapshot | null;
}

export async function readRoutingConfig(client: DaemonClient): Promise<ModelRoutingSnapshot> {
  return client.modelRouting();
}

export async function writeRoutingConfig(
  client: DaemonClient,
  config: ModelRoutingConfig,
): Promise<ModelRoutingSnapshot> {
  return client.saveModelRouting(config);
}
