import type { BufferProfile, GlobalOutputDevice, TuningPreset } from "./types";
import type { TuningConsole } from "./useTuningConsole";
import type { TuningRouting } from "./useGlobalRouting";

/** 由 TuningWindow 派生并随上下文下发的展示字段。 */
export interface TuningPaneDerived {
  engineLabel: string;
  statusLabel: string;
  curveSampleRate: number;
  activeCustomPreset: TuningPreset | null;
  activeBufferProfile: BufferProfile;
  physicalOutputs: GlobalOutputDevice[];
  selectedDevice: GlobalOutputDevice | null;
}

/** 视图分区拿到的完整调音台上下文：核心状态机 + 全局路由。 */
export type TuningPaneContext = TuningConsole & TuningRouting & TuningPaneDerived;
