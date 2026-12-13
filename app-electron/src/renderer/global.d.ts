export {};

declare global {
  interface Window {
    lunac?: {
      getDaemon(): Promise<{ port: number; token: string; pid: number } | null>;
      /** R3: report a renderer crash into `logs/crashes/` (path or null). */
      reportCrash?(payload: {
        plugin_id?: string;
        kind?: string;
        message?: string;
        location?: string;
        backtrace?: string;
      }): Promise<string | null>;
      readFilePreview?(
        path: string,
      ): Promise<{ kind: "text" | "image" | "binary"; content: string; size: number }>;
      /** Full text body for the preview workspace (1 MB cap, truncation flagged). */
      readFileText?(path: string): Promise<{
        kind: "text" | "binary" | "missing" | "directory";
        content: string;
        size: number;
        truncated: boolean;
      }>;
      getPendingExtensions?(): Promise<
        { id: string; name?: string; status?: string }[]
      >;
      onWindowVisibility(
        callback: (payload: { kind: string; visible: boolean }) => void,
      ): () => void;
      openWindow(kind: string): Promise<boolean>;
      hideLauncher?(): Promise<boolean>;
      closeWindow(kind: string): Promise<boolean>;
      toggleWindow(kind: string): Promise<boolean>;
      minimizeWindow?(kind: string): Promise<boolean>;
      togglePinWindow?(kind: string): Promise<boolean>;
      setWindowPinned?(kind: string, pinned: boolean): Promise<boolean>;
      isWindowPinned?(kind: string): Promise<boolean>;
      expandChatWindow?(expanded: boolean): Promise<boolean>;
      resizeMusicWindow?(mini: boolean): Promise<boolean>;
      openPetWindow?(config?: Record<string, unknown>): Promise<boolean>;
      closePetWindow?(): Promise<boolean>;
      /** Bounds / topmost / clickThrough / visible / model / image. */
      updatePetWindow?(patch: Record<string, unknown>): Promise<boolean>;
      /** B-PET-2: console → live display message (`play-motion` / `play-chain`). */
      dispatchPetMessage?(message: { type: string; id?: string }): Promise<boolean>;
      /** B-PET-3: open / focus the in-pet chatbar. */
      openPetChat?(): Promise<boolean>;
      onBenchmarkStream(callback: (delta: string) => void): () => void;
      /** Electron 32+ zero-copy absolute path for a File from drop / paste. */
      getPathForFile?(file: File): string;
      /**
       * Stage a path-less pasted image (a screenshot) under
       * `<data root>/cache/media/clipboard/` and return its absolute path, or
       * `null` when the bytes are unusable. Independent of the current workspace.
       */
      stageClipboardImage?(payload: { data: string; mime: string }): Promise<string | null>;
      platform: string;
      windowKind: string;
    };
  }
}
