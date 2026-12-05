export {};

declare global {
  interface Window {
    lunac?: {
      getDaemon(): Promise<{ port: number; token: string; pid: number } | null>;
      onWindowVisibility(
        callback: (payload: { kind: string; visible: boolean }) => void,
      ): () => void;
      platform: string;
      windowKind: string;
    };
  }
}
