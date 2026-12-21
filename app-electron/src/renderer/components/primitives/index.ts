/**
 * Barrel for the four FE-1 base interaction primitives.
 *
 * Every renderer surface that needs a numeric field, a dropdown, a themed
 * background stack or a "click -> progress in place" button imports from here
 * instead of re-growing its own one-off copy.
 */

export {
  DraftNumberInput,
  clampDraftNumber,
  formatDraftNumber,
  parseDraftNumber,
} from "./DraftNumberInput";
export type { DraftNumberInputProps } from "./DraftNumberInput";

export { PopoverSelect } from "./PopoverSelect";
export type { PopoverSelectOption, PopoverSelectProps } from "./PopoverSelect";

export { BackdropSurface } from "./BackdropSurface";
export type { BackdropSurfaceProps } from "./BackdropSurface";

export { ActionProgressButton } from "./ActionProgressButton";
export type {
  ActionProgressButtonAction,
  ActionProgressButtonProps,
} from "./ActionProgressButton";
