// ── Endpoint builders (single source of truth) ────────────────────
//
// These mirror the desktop host (`app-flutter/rust/src/agent.rs::agent_endpoint`)
// so the extension and the app talk to exactly the same URL for a given
// `apiUrl`. The host strips a trailing `/v1` before appending `/anthropic`;
// without the same rule, providers whose default URL ends in `/v1`
// (Moonshot, Qwen, …) produced `/v1/anthropic/v1/messages` — a 404.
//
// `agent.exe` itself appends `/v1/messages` to whatever we pass in
// `LUNAC_AGENT_BASE_URL`, so these helpers return the *base*, not the final URL.

/** Trailing slashes only (`"https://x/v1/"` -> `"https://x/v1"`). */
function trimSlash(url: string): string {
  return url.trim().replace(/\/+$/, "");
}

/** Drop one trailing `/v1` segment, but never reduce a URL to a bare host-less stub. */
function stripVersionSuffix(url: string): string {
  if (!url.endsWith("/v1")) {
    return url;
  }
  const rest = url.slice(0, -3);
  return rest.includes("://") ? rest : url;
}

/**
 * Base URL for `LUNAC_AGENT_BASE_URL`.
 *
 * - `anthropic`: the Messages API lives at `<base>/v1/messages`, so pass the
 *   provider root (with any trailing `/v1` removed to avoid `/v1/v1/...`).
 * - everything else: the agent speaks the Anthropic-compatible route exposed
 *   by the provider at `<root>/anthropic`.
 */
export function agentBaseUrl(provider: string, apiUrl: string): string {
  const base = trimSlash(apiUrl);
  if (!base) {
    return "";
  }
  const root = stripVersionSuffix(base);
  return provider === "anthropic" ? root : `${root}/anthropic`;
}

/** Final Messages API URL for the Chat Participant path (Anthropic format). */
export function anthropicMessagesUrl(apiUrl: string): string {
  const base = trimSlash(apiUrl);
  return `${stripVersionSuffix(base)}/v1/messages`;
}

/** Final Chat Completions URL (OpenAI-compatible format). */
export function openAiChatCompletionsUrl(apiUrl: string): string {
  const url = trimSlash(apiUrl);
  if (url.endsWith("/chat/completions")) {
    return url;
  }
  const last = url.split("/").pop() || "";
  if (last.length >= 2 && /^v\d+$/i.test(last)) {
    return `${url}/chat/completions`;
  }
  return `${url}/v1/chat/completions`;
}
