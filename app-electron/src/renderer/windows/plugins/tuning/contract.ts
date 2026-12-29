import { type AudioStudioApi } from "../../../api/audioStudioClient";
import { type TuningApi, type TuningPreset, type TuningProbe, type TuningState } from "./types";

export interface TuningWindowProps {
  initialState?: TuningState;
  presets?: TuningPreset[];
  probe?: TuningProbe | null;
  api?: TuningApi | null;
  autoConnect?: boolean;
  embedded?: boolean;
  onChange?: (state: TuningState) => void;
  onCommit?: (state: TuningState) => void;
  onSavePreset?: (name: string) => void;
  onApplyPreset?: (id: string) => void;
  onProbe?: () => void | TuningProbe | Promise<TuningProbe>;
  onClose?: () => void;
  /** Read a headphone FR text file for the frequency response graph. */
  onPickFrFile?: () => string | null | Promise<string | null>;
  /**
   * A1-A4 daemon adapter for the spatial / mic / soundboard sub-tabs. Defaults
   * to the real `audioStudioApi`; tests inject a mock here.
   */
  studioApi?: Partial<AudioStudioApi>;
}
