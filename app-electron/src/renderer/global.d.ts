export {};

declare global {
  interface Window {
    lunac?: {
      getDaemon(): Promise<{ port: number; token: string; pid: number } | null>;
      readFilePreview?(
        path: string,
      ): Promise<{ kind: "text" | "image" | "binary"; content: string; size: number }>;
      getPendingExtensions?(): Promise<
        { id: string; name?: string; status?: string }[]
      >;
      onWindowVisibility(
        callback: (payload: { kind: string; visible: boolean }) => void,
      ): () => void;
      openWindow(kind: string): Promise<boolean>;
      closeWindow(kind: string): Promise<boolean>;
      toggleWindow(kind: string): Promise<boolean>;
      minimizeWindow?(kind: string): Promise<boolean>;
      togglePinWindow?(kind: string): Promise<boolean>;
      isWindowPinned?(kind: string): Promise<boolean>;
      expandChatWindow?(expanded: boolean): Promise<boolean>;
      resizeMusicWindow?(mini: boolean): Promise<boolean>;
      onBenchmarkStream(callback: (delta: string) => void): () => void;
      platform: string;
      windowKind: string;
    };
  }
}
