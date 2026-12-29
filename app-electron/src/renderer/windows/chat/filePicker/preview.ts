/**
 * Preview payload state plus the optional renderer preview bridge.
 */

export interface PreviewState {
  status: "idle" | "loading" | "ready" | "empty";
  kind: "image" | "text" | "binary";
  content: string;
}

export const IDLE_PREVIEW: PreviewState = { status: "idle", kind: "text", content: "" };

export type ReadPreview = (
  path: string,
) => Promise<{ kind: "text" | "image" | "binary"; content: string; size: number }>;

export function previewReader(): ReadPreview | undefined {
  const host = window.lunac as { readFilePreview?: ReadPreview } | undefined;
  return host?.readFilePreview;
}
