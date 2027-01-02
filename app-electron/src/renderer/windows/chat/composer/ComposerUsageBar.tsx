/**
 * 底栏双槽进度条：左侧缓存命中率 / 本轮用量胶囊，右侧上下文占用。
 */

import type { RefObject } from "react";
import {
  CONTEXT_CAPSULE_LABEL,
  USAGE_CAPSULE_LABEL,
  USAGE_DETAIL_ENTRY_LABEL,
} from "./composerProps";
import type { UsageDetails } from "./types";
import {
  formatCacheHitRatio,
  formatEstimatedCost,
  formatTokenCount,
  formatUsageDuration,
  formatUsageTokens,
} from "./usageFormat";

export interface ComposerUsageBarProps {
  cacheHitPercent: number;
  turnTotal: number;
  hasTurnUsage: boolean;
  usageUsed: number;
  usageDetails?: UsageDetails;
  contextPercent: number;
  contextUsed: number;
  contextLimit: number;
  popoverOpen: boolean;
  slotRef: RefObject<HTMLDivElement | null>;
  capsuleRef: RefObject<HTMLButtonElement | null>;
  onToggle: () => void;
  onClose: () => void;
  onOpenUsageSettings?: () => void;
  onOpenContextTab?: () => void;
  contextTabActive?: boolean;
}

export function ComposerUsageBar({
  cacheHitPercent,
  turnTotal,
  hasTurnUsage,
  usageUsed,
  usageDetails,
  contextPercent,
  contextUsed,
  contextLimit,
  popoverOpen,
  slotRef,
  capsuleRef,
  onToggle,
  onClose,
  onOpenUsageSettings,
  onOpenContextTab,
  contextTabActive = false,
}: ComposerUsageBarProps) {
  return (
      <div
        className="lunac-input-card__dualslot"
        data-testid="composer-usage-bar"
        data-percent={cacheHitPercent}
        aria-label={`缓存命中率 ${cacheHitPercent}%`}
        title={`本轮总消耗 ${formatTokenCount(turnTotal)} · 缓存命中率 ${cacheHitPercent}% · 上下文窗口占用 ${formatTokenCount(contextUsed)} / ${formatTokenCount(contextLimit)}（${contextPercent}%）`}
      >
        <div
          className="lunac-input-card__slot lunac-input-card__slot--left"
          data-testid="composer-usage-left"
          data-percent={cacheHitPercent}
          data-mode={hasTurnUsage ? "turn" : "context"}
          ref={slotRef}
        >
          <button
            type="button"
            ref={capsuleRef}
            className="lunac-input-card__usage-capsule lunac-input-card__usage-capsule--left"
            data-testid="composer-usage-capsule-left"
            data-active={popoverOpen ? "true" : "false"}
            aria-label={`用量 缓存命中率 ${formatCacheHitRatio(usageDetails?.cacheHitRatio)} · 总 Tokens ${formatTokenCount(hasTurnUsage ? turnTotal : usageUsed)}`}
            aria-expanded={popoverOpen}
            onClick={onToggle}
          >
            {USAGE_CAPSULE_LABEL}
          </button>
          <div
            className="lunac-input-card__usage-track"
            role="progressbar"
            aria-label="缓存命中率"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={cacheHitPercent}
          >
            <span
              className="lunac-input-card__usage-fill"
              style={{ width: `${cacheHitPercent}%` }}
            />
          </div>
          <span
            className="lunac-input-card__usage-cache"
            data-testid="composer-usage-left-cache"
            title={`缓存命中率 ${formatCacheHitRatio(usageDetails?.cacheHitRatio)}`}
          >
            {formatCacheHitRatio(usageDetails?.cacheHitRatio)}
          </span>
          <span
            className="lunac-input-card__usage-count"
            data-testid="composer-usage-left-count"
            title={
              hasTurnUsage
                ? `本轮总消耗 ${formatTokenCount(turnTotal)}（输入 + 输出 + 推理）`
                : `当前上下文窗口占用 ${formatTokenCount(usageUsed)}`
            }
          >
            {formatTokenCount(hasTurnUsage ? turnTotal : usageUsed)}
          </span>
          {popoverOpen ? (
            <div
              className="lunac-input-card__usage-popover"
              data-testid="composer-usage-popover"
              role="dialog"
              aria-label="用量明细"
            >
              <div className="lunac-input-card__usage-popover-title">本轮用量</div>
              <div
                className="lunac-input-card__usage-popover-total"
                data-testid="composer-usage-popover-total"
              >
                <span className="lunac-input-card__usage-popover-label">本轮总消耗</span>
                <span className="lunac-input-card__usage-popover-value">
                  {formatUsageTokens(hasTurnUsage ? turnTotal : usageDetails ? 0 : undefined)}
                </span>
              </div>
              <div className="lunac-input-card__usage-popover-grid">
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">输入</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.inputTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">输出</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.outputTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">推理</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.reasoningTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">缓存读取</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.cacheReadTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">缓存写入</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.cacheCreationTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">缓存命中</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatCacheHitRatio(usageDetails?.cacheHitRatio)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">预估费用</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatEstimatedCost(usageDetails?.estimatedCost)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">耗时</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageDuration(usageDetails?.durationMs)}
                  </span>
                </span>
              </div>
              <button
                type="button"
                className="lunac-input-card__usage-popover-entry"
                data-testid="composer-usage-detail-entry"
                onClick={() => {
                  onClose();
                  onOpenUsageSettings?.();
                }}
              >
                {USAGE_DETAIL_ENTRY_LABEL}
              </button>
            </div>
          ) : null}
        </div>
        <div
          className="lunac-input-card__slot lunac-input-card__slot--middle"
          data-testid="composer-usage-middle"
          aria-hidden="true"
        />
        <div
          className="lunac-input-card__slot lunac-input-card__slot--right"
          data-testid="composer-usage-right"
          data-percent={contextPercent}
        >
          <span className="lunac-input-card__usage-count">
            {formatTokenCount(contextUsed)}
            <span className="lunac-input-card__usage-limit">
              {" / "}
              {formatTokenCount(contextLimit)}
            </span>
          </span>
          <span className="lunac-input-card__usage-percent">{contextPercent}%</span>
          <div
            className="lunac-input-card__usage-track"
            role="progressbar"
            aria-label="上下文占用"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={contextPercent}
          >
            <span
              className="lunac-input-card__usage-fill"
              style={{ width: `${contextPercent}%` }}
            />
          </div>
          <button
            type="button"
            className="lunac-input-card__usage-capsule lunac-input-card__usage-capsule--right"
            data-testid="composer-usage-capsule-right"
            data-active={contextTabActive ? "true" : "false"}
            aria-label="打开上下文标签页"
            aria-pressed={contextTabActive}
            title="打开上下文"
            onClick={() => onOpenContextTab?.()}
          >
            {CONTEXT_CAPSULE_LABEL}
          </button>
        </div>
      </div>
  );
}
