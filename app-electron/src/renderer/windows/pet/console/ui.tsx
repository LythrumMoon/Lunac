/**
 * 桌宠控制台共用基础件：内联 SVG 图标（无 emoji）与卡片 / 开关 / 下拉 / 滑杆。
 *
 * 阶段 1 · 域 A · 切片 A1b：从 `windows/pet/PetConsole.tsx` 原样迁出。
 */

import type { ReactNode } from "react";

import { petBridge, clamp, fillPercent } from "./types";
import type { PetConfigState } from "./types";

/* ------------------------------------------------------------------ */
/* Inline SVG icon set (no emoji anywhere in this window)              */
/* ------------------------------------------------------------------ */

export function Glyph({ children }: { children: ReactNode }) {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

export const PencilIcon = () => (
  <Glyph>
    <path d="M4 20h4l10-10-4-4L4 16v4z" />
    <path d="M13.5 6.5l4 4" />
  </Glyph>
);

export const PlayIcon = () => (
  <Glyph>
    <path d="M8 5.5l10 6.5-10 6.5z" fill="currentColor" />
  </Glyph>
);

export const StopIcon = () => (
  <Glyph>
    <rect x="7" y="7" width="10" height="10" rx="1.5" fill="currentColor" />
  </Glyph>
);

export const LoopIcon = () => (
  <Glyph>
    <path d="M4 9h13a3 3 0 0 1 0 6h-2" />
    <path d="M7 6L4 9l3 3" />
    <path d="M20 15H7a3 3 0 0 1 0-6h2" />
    <path d="M17 18l3-3-3-3" />
  </Glyph>
);

export const TrashIcon = () => (
  <Glyph>
    <path d="M4 7h16" />
    <path d="M9 7V5h6v2" />
    <path d="M6 7l1 13h10l1-13" />
    <path d="M10 11v6M14 11v6" />
  </Glyph>
);

export const PlusIcon = () => (
  <Glyph>
    <path d="M12 5v14M5 12h14" />
  </Glyph>
);

export const EyeIcon = ({ off = false }: { off?: boolean }) => (
  <Glyph>
    <path d="M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6-10-6-10-6z" />
    <circle cx="12" cy="12" r="2.6" />
    {off ? <path d="M4 20L20 4" /> : null}
  </Glyph>
);

export const CursorIcon = ({ off = false }: { off?: boolean }) => (
  <Glyph>
    <path d="M6 3l12 8-5 1.6-2 5.4z" fill="currentColor" stroke="none" />
    {off ? <path d="M4 20L20 4" /> : null}
  </Glyph>
);

/** B-PET-3: opens the in-pet chatbar (dialogue bubble, not an emoji). */
export const ChatIcon = () => (
  <Glyph>
    <path d="M4 5h16v11H9l-5 4z" />
    <path d="M8 9h8M8 12.5h5" />
  </Glyph>
);

export const CaretIcon = () => (
  <Glyph>
    <path d="M6 9l6 6 6-6" />
  </Glyph>
);

/* ------------------------------------------------------------------ */
/* Small building blocks                                               */
/* ------------------------------------------------------------------ */

export function ToggleSwitch({
  on,
  label,
  hideLabel = false,
  onChange,
}: {
  on: boolean;
  label?: string;
  hideLabel?: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <button
      type="button"
      className="lunac-pet-switch"
      role="switch"
      aria-checked={on}
      aria-label={label}
      data-on={on ? "true" : "false"}
      onClick={() => onChange(!on)}
    >
      <span className="lunac-pet-switch__track" aria-hidden="true">
        <span className="lunac-pet-switch__knob" />
      </span>
      {label && !hideLabel ? <span className="lunac-pet-switch__text">{label}</span> : null}
    </button>
  );
}

export function PillToggle({
  active,
  label,
  icon,
  onClick,
}: {
  active: boolean;
  label: string;
  icon: ReactNode;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className="lunac-pet-pill"
      role="switch"
      aria-checked={active}
      aria-label={label}
      data-active={active ? "true" : "false"}
      onClick={onClick}
    >
      {icon}
      <span>{label}</span>
    </button>
  );
}

/** `role="listbox"` dropdown button + popover; never a native `<select>`. */
export function Dropdown({
  label,
  ariaLabel,
  value,
  options,
  open,
  onToggle,
  onPick,
}: {
  label: string;
  ariaLabel: string;
  value: string;
  options: ReadonlyArray<{ id: string; label: string }>;
  open: boolean;
  onToggle: () => void;
  onPick: (id: string) => void;
}) {
  return (
    <div className="lunac-pet-dropdown">
      <button
        type="button"
        className="lunac-pet-dropdown__trigger"
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open ? "true" : "false"}
        onClick={onToggle}
      >
        <span className="lunac-pet-dropdown__value">{label}</span>
        <span className="lunac-pet-dropdown__caret">
          <CaretIcon />
        </span>
      </button>
      {open ? (
        <ul className="lunac-pet-dropdown__list" role="listbox" aria-label={`${ariaLabel}选项`}>
          {options.map((option) => (
            <li
              key={option.id || "__none"}
              role="option"
              aria-selected={option.id === value ? "true" : "false"}
              className="lunac-pet-dropdown__option"
              onClick={() => onPick(option.id)}
            >
              {option.label}
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

export function RangeSlider({
  label,
  value,
  min,
  max,
  step,
  digits,
  onChange,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  digits: number;
  onChange: (next: number) => void;
}) {
  return (
    <div className="lunac-pet-field">
      <span className="lunac-pet-field__label">{label}</span>
      <input
        className="lunac-pet-range"
        type="range"
        aria-label={label}
        min={min}
        max={max}
        step={step}
        value={value}
        style={{ ["--lunac-pet-fill" as string]: fillPercent(value, min, max) }}
        onChange={(event) => onChange(Number(event.target.value))}
      />
      <input
        className="lunac-pet-input lunac-pet-input--num"
        type="number"
        aria-label={`${label}数值`}
        min={min}
        max={max}
        step={step}
        value={value.toFixed(digits)}
        onChange={(event) => {
          const next = Number(event.target.value);
          if (Number.isFinite(next)) {
            onChange(clamp(next, min, max));
          }
        }}
      />
    </div>
  );
}

export function Card({
  title,
  children,
  testId,
}: {
  title: string;
  children: ReactNode;
  testId?: string;
}) {
  return (
    <div className="lunac-pet-card" data-testid={testId}>
      <div className="lunac-pet-card__head">
        <h3 className="lunac-pet-card__title">{title}</h3>
      </div>
      {children}
    </div>
  );
}

export function TopTransformPanel({
  config,
  onChange,
  onImport,
}: {
  config: PetConfigState;
  onChange: (patch: PetConfigState) => void;
  onImport: () => void;
}) {
  const scale = config.scale ?? 1;
  const rotation = config.rotation ?? 0;
  const offsetX = config.offsetX ?? 0;
  const offsetY = config.offsetY ?? 0;
  return (
    <div className="lunac-pet-panel">
      <div className="lunac-pet-panel__row">
        <span className="lunac-pet-panel__label">模型文件夹</span>
        <input
          className="lunac-pet-input"
          aria-label="模型文件夹"
          placeholder="选择 Live2D 模型文件夹"
          value={config.model ?? ""}
          onChange={(event) => onChange({ model: event.target.value })}
        />
        <button type="button" className="lunac-pet-btn lunac-pet-btn--primary" onClick={onImport}>
          导入
        </button>
      </div>
      <div className="lunac-pet-panel__row">
        <span className="lunac-pet-panel__summary">
          {`${config.model || "未选择模型"} 缩放 ${scale.toFixed(2)} 旋转 ${rotation}°`}
        </span>
        <div className="lunac-pet-panel__toggles">
          <PillToggle
            active={config.visible !== false}
            label="显示桌宠"
            icon={<EyeIcon off={config.visible === false} />}
            onClick={() => onChange({ visible: config.visible === false })}
          />
          <PillToggle
            active={config.clickThrough === true}
            label="鼠标穿透"
            icon={<CursorIcon off={config.clickThrough !== true} />}
            onClick={() => onChange({ clickThrough: config.clickThrough !== true })}
          />
          <button
            type="button"
            className="lunac-pet-pill"
            aria-label="对话"
            onClick={() => {
              const bridge = petBridge();
              const opened = bridge?.openPetChat?.();
              if (opened) {
                opened.catch(() => undefined);
                return;
              }
              const dispatched = bridge?.dispatchPetMessage?.({ type: "chat-open" });
              if (dispatched) {
                dispatched.catch(() => undefined);
              }
            }}
          >
            <ChatIcon />
            <span>对话</span>
          </button>
        </div>
      </div>
      <div className="lunac-pet-grid">
        <RangeSlider
          label="缩放"
          value={scale}
          min={0.4}
          max={8}
          step={0.01}
          digits={2}
          onChange={(next) => onChange({ scale: next })}
        />
        <RangeSlider
          label="旋转"
          value={rotation}
          min={-180}
          max={180}
          step={1}
          digits={0}
          onChange={(next) => onChange({ rotation: next })}
        />
        <RangeSlider
          label="水平偏移"
          value={offsetX}
          min={-1000}
          max={1000}
          step={1}
          digits={0}
          onChange={(next) => onChange({ offsetX: next })}
        />
        <RangeSlider
          label="垂直偏移"
          value={offsetY}
          min={-1000}
          max={1000}
          step={1}
          digits={0}
          onChange={(next) => onChange({ offsetY: next })}
        />
      </div>
    </div>
  );
}
