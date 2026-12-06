export {};

declare global {
  interface Window {
    lunac?: {
      getDaemon(): Promise<{ port: number; token: string; pid: number } | null>;
      getPendingExtensions?(): Promise<
        { id: string; name?: string; status?: string }[]
      >;
      onWindowVisibility(
        callback: (payload: { kind: string; visible: boolean }) => void,
      ): () => void;
      openWindow(kind: string): Promise<boolean>;
      closeWindow(kind: string): Promise<boolean>;
      toggleWindow(kind: string): Promise<boolean>;
      expandChatWindow?(expanded: boolean): Promise<boolean>;
      resizeMusicWindow?(mini: boolean): Promise<boolean>;
      onBenchmarkStream(callback: (delta: string) => void): () => void;
      platform: string;
      windowKind: string;
    };
  }
}
