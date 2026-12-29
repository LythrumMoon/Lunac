/**
 * Minimal daemon bridge for the picker's own actions (open / reveal / copy /
 * move / delete / native pick). It rides `daemonBridge`, so a packaged window
 * resolves the loopback handshake and sends the Bearer token instead of a bare
 * relative `fetch`.
 */

import { daemonPostJson } from "../../../api/daemonBridge";

export interface DaemonResponse {
  ok?: boolean;
  error?: string;
  code?: string;
  status?: number;
  path?: string;
  paths?: string[];
  [key: string]: unknown;
}

/**
 * Minimal daemon bridge for the picker's own actions (open / reveal / copy /
 * move / delete / native pick). It rides `daemonBridge`, so a packaged window
 * resolves the loopback handshake and sends the Bearer token instead of a bare
 * relative `fetch`.
 */
export async function postDaemon(
  route: string,
  body: Record<string, unknown>,
): Promise<DaemonResponse> {
  try {
    const payload = await daemonPostJson<DaemonResponse>(route, body);
    return payload ?? { ok: true };
  } catch (cause) {
    // Non-2xx answers stay ordinary `{ok:false}` results so the caller's
    // PERMISSION_DENIED / 403 handling keeps working unchanged.
    const status =
      typeof (cause as { status?: unknown }).status === "number"
        ? ((cause as { status: number }).status)
        : undefined;
    const body = (cause as { body?: unknown }).body;
    const payload =
      body && typeof body === "object" ? (body as DaemonResponse) : ({} as DaemonResponse);
    if (status === undefined) {
      throw cause;
    }
    const code =
      (typeof (cause as { code?: unknown }).code === "string"
        ? (cause as { code: string }).code
        : undefined) ??
      payload.code ??
      "HTTP_ERROR";
    return { ...payload, ok: false, status, code };
  }
}
