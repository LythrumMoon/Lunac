/**
 * Unified custom popover select (FE-1 primitive 2/4).
 *
 * Native `<select>` is forbidden (forbidden §禁用 2 #13: the WebView2
 * transparent window never renders its popup), so every dropdown goes through
 * this one control: a trigger button plus a `role="listbox"` panel of
 * `role="option"` rows that opens up or down and aligns its edge to the trigger.
 *
 * Keyboard: Enter / Space / ArrowDown opens, ArrowUp / ArrowDown move the
 * active option, Enter picks it, Escape closes and returns focus to the trigger.
 * A pointer-down anywhere outside the root closes the popover.
 */

import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from "react";

export interface PopoverSelectOption {
  value: string;
  label: string;
  /** Optional secondary line (short hint, not a paragraph). */
  hint?: string;
  disabled?: boolean;
}

export interface PopoverSelectProps {
  value: string;
  options: readonly PopoverSelectOption[];
  onChange: (value: string) => void;
  /** Panel opens above or below the trigger. */
  direction?: "up" | "down";
  /** Which trigger edge the panel aligns to. */
  align?: "start" | "end";
  /** Optional trigger content override (defaults to the selected label). */
  renderTrigger?: ReactNode;
  placeholder?: string;
  disabled?: boolean;
  className?: string;
  ariaLabel?: string;
  id?: string;
}

export function PopoverSelect({
  value,
  options,
  onChange,
  direction = "down",
  align = "start",
  renderTrigger,
  placeholder = "请选择",
  disabled = false,
  className,
  ariaLabel,
  id,
}: PopoverSelectProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const listId = useId();

  const selectedIndex = useMemo(
    () => options.findIndex((option) => option.value === value),
    [options, value],
  );
  const selected = selectedIndex >= 0 ? options[selectedIndex] : null;
  const [activeIndex, setActiveIndex] = useState(() =>
    selectedIndex >= 0 ? selectedIndex : 0,
  );

  const close = useCallback((restoreFocus: boolean) => {
    setOpen(false);
    if (restoreFocus) {
      triggerRef.current?.focus();
    }
  }, []);

  // Keep the active row on the current value each time the panel opens.
  useEffect(() => {
    if (open) {
      setActiveIndex(selectedIndex >= 0 ? selectedIndex : 0);
    }
  }, [open, selectedIndex]);

  // Escape / outside pointer-down both close the popover.
  useEffect(() => {
    if (!open) {
      return;
    }
    const onPointerDown = (event: MouseEvent): void => {
      const node = rootRef.current;
      if (node && !node.contains(event.target as Node)) {
        close(false);
      }
    };
    const onKeyDown = (event: globalThis.KeyboardEvent): void => {
      if (event.key === "Escape") {
        event.preventDefault();
        close(true);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, close]);

  /** Move the active row, skipping disabled entries. */
  const moveActive = (step: number): void => {
    if (options.length === 0) {
      return;
    }
    let index = activeIndex;
    for (let attempt = 0; attempt < options.length; attempt += 1) {
      index = (index + step + options.length) % options.length;
      if (!options[index]?.disabled) {
        break;
      }
    }
    setActiveIndex(index);
    optionRefs.current[index]?.focus();
  };

  const pick = (option: PopoverSelectOption | undefined): void => {
    if (!option || option.disabled) {
      return;
    }
    onChange(option.value);
    close(true);
  };

  const handleTriggerKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>): void => {
    if (disabled) {
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!open) {
        setOpen(true);
        return;
      }
      moveActive(event.key === "ArrowDown" ? 1 : -1);
    }
  };

  const triggerLabel = selected?.label ?? placeholder;
  const rootClass = ["lunac-popover-select", className].filter(Boolean).join(" ");
  const panelClass = [
    "lunac-popover-select__panel",
    `lunac-popover-select__panel--${direction}`,
    `lunac-popover-select__panel--${align}`,
  ].join(" ");

  return (
    <div
      ref={rootRef}
      className={rootClass}
      data-open={open ? "true" : "false"}
      data-direction={direction}
      data-align={align}
    >
      <button
        ref={triggerRef}
        id={id}
        type="button"
        className="lunac-popover-select__trigger"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-label={ariaLabel}
        disabled={disabled}
        data-open={open ? "true" : "false"}
        onClick={() => setOpen((current) => !current)}
        onKeyDown={handleTriggerKeyDown}
      >
        <span className="lunac-popover-select__value">
          {renderTrigger ?? triggerLabel}
        </span>
        <span className="lunac-popover-select__caret" aria-hidden="true">
          <svg viewBox="0 0 12 12" width={12} height={12} focusable="false">
            <path
              d="M2.5 4.5 6 8l3.5-3.5"
              fill="none"
              stroke="currentColor"
              strokeWidth={1.4}
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        </span>
      </button>
      {open ? (
        <div
          id={listId}
          className={panelClass}
          role="listbox"
          aria-label={ariaLabel ?? triggerLabel}
          tabIndex={-1}
        >
          {options.map((option, index) => {
            const isSelected = option.value === value;
            const rowClass = [
              "lunac-popover-select__option",
              isSelected ? "lunac-popover-select__option--selected" : "",
            ]
              .filter(Boolean)
              .join(" ");
            return (
              <button
                key={option.value}
                ref={(node) => {
                  optionRefs.current[index] = node;
                }}
                type="button"
                role="option"
                aria-selected={isSelected}
                disabled={option.disabled}
                className={rowClass}
                data-active={index === activeIndex ? "true" : "false"}
                tabIndex={index === activeIndex ? 0 : -1}
                onClick={() => pick(option)}
                onKeyDown={(event) => {
                  // Arrow keys keep walking the list once focus sits on a row.
                  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                    event.preventDefault();
                    moveActive(event.key === "ArrowDown" ? 1 : -1);
                  }
                }}
                onMouseEnter={() => {
                  if (!option.disabled) {
                    setActiveIndex(index);
                  }
                }}
              >
                <span className="lunac-popover-select__option-label">{option.label}</span>
                {option.hint ? (
                  <span className="lunac-popover-select__option-hint">{option.hint}</span>
                ) : null}
              </button>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}
