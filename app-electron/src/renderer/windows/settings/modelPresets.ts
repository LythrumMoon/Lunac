/**
 * Model provider presets + command import parsing for the standalone model
 * dialog. Everything here is pure so the modal and its unit tests share the
 * exact same defaults.
 */

export interface ModelProfile {
  id: string;
  name: string;
  provider: string;
  model: string;
  url?: string;
  key?: string;
  vision?: boolean;
  thinkingEffort?: string;
}

export interface ModelsSnapshot {
  savedModels: ModelProfile[];
  activeModelId: string;
  thinkingEffort: string;
}

export interface ModelProviderPreset {
  id: string;
  label: string;
  baseUrl: string;
  models: string[];
}

export const MODEL_PROVIDER_PRESETS: readonly ModelProviderPreset[] = [
  {
    id: "openai",
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    models: [
      "gpt-4o",
      "gpt-4o-mini",
      "gpt-4.1",
      "gpt-4.1-mini",
      "o3",
      "o3-mini",
      "o4-mini",
      "gpt-4-turbo",
    ],
  },
  {
    id: "anthropic",
    label: "Anthropic",
    baseUrl: "https://api.anthropic.com",
    models: [
      "claude-sonnet-4-5",
      "claude-opus-4-5",
      "claude-3-7-sonnet",
      "claude-3-5-sonnet",
      "claude-3-5-haiku",
    ],
  },
  {
    id: "deepseek",
    label: "DeepSeek",
    baseUrl: "https://api.deepseek.com/v1",
    models: [
      "deepseek-chat",
      "deepseek-reasoner",
      "deepseek-v4.1-flash",
      "deepseek-v3",
    ],
  },
  {
    id: "gemini",
    label: "Google Gemini",
    baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai",
    models: [
      "gemini-2.5-pro",
      "gemini-2.5-flash",
      "gemini-2.0-flash",
      "gemini-1.5-pro",
    ],
  },
  {
    id: "openrouter",
    label: "OpenRouter",
    baseUrl: "https://openrouter.ai/api/v1",
    models: [
      "openai/gpt-4o",
      "anthropic/claude-sonnet-4",
      "google/gemini-2.5-pro",
      "deepseek/deepseek-chat",
      "qwen/qwen3-coder",
    ],
  },
  {
    id: "dashscope",
    label: "Aliyun DashScope / 阿里云百炼",
    baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    models: [
      "qwen-max",
      "qwen-plus",
      "qwen-turbo",
      "qwen3-coder-plus",
      "qwen2.5-72b-instruct",
    ],
  },
  {
    id: "zhipu",
    label: "Zhipu GLM / 智谱",
    baseUrl: "https://open.bigmodel.cn/api/paas/v4",
    models: ["glm-4.5", "glm-4-plus", "glm-4-air", "glm-4-flash"],
  },
  {
    id: "moonshot",
    label: "Moonshot Kimi",
    baseUrl: "https://api.moonshot.cn/v1",
    models: ["kimi-k2", "moonshot-v1-128k", "moonshot-v1-32k", "moonshot-v1-8k"],
  },
  {
    id: "siliconflow",
    label: "SiliconFlow / 硅基流动",
    baseUrl: "https://api.siliconflow.cn/v1",
    models: [
      "deepseek-ai/DeepSeek-V3",
      "Qwen/Qwen2.5-72B-Instruct",
      "deepseek-ai/DeepSeek-R1",
    ],
  },
  {
    id: "ollama",
    label: "Ollama Local",
    baseUrl: "http://127.0.0.1:11434/v1",
    models: ["qwen2.5-coder", "llama3.3", "deepseek-r1", "qwen2.5:7b"],
  },
] as const;

/** Match a provider by id, display label, or base URL (case-insensitive). */
export function findProviderPreset(value: string): ModelProviderPreset | undefined {
  const text = value.trim().toLowerCase();
  if (!text) {
    return undefined;
  }
  return MODEL_PROVIDER_PRESETS.find(
    (preset) =>
      preset.id.toLowerCase() === text ||
      preset.label.toLowerCase() === text ||
      preset.baseUrl.toLowerCase() === text,
  );
}

/** Match a base URL against any known preset (used for auto-fill decisions). */
export function presetForUrl(value: string): ModelProviderPreset | undefined {
  const text = value.trim().toLowerCase().replace(/\/+$/, "");
  if (!text) {
    return undefined;
  }
  return MODEL_PROVIDER_PRESETS.find(
    (preset) => preset.baseUrl.toLowerCase().replace(/\/+$/, "") === text,
  );
}

/** Suggested model IDs for the current provider (empty = show all popular). */
export function suggestedModels(provider: string): string[] {
  const preset = findProviderPreset(provider);
  if (preset) {
    return [...preset.models];
  }
  if (!provider.trim()) {
    return MODEL_PROVIDER_PRESETS.flatMap((entry) => entry.models);
  }
  return [];
}

export interface ModelDraft {
  name: string;
  provider: string;
  model: string;
  url: string;
  key: string;
}

export const EMPTY_MODEL_DRAFT: ModelDraft = {
  name: "",
  provider: "",
  model: "",
  url: "",
  key: "",
};

function take(record: Record<string, unknown>, keys: string[]): string {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }
  return "";
}

function providerFromUrl(url: string): string {
  const preset = presetForUrl(url);
  return preset?.id ?? "";
}

function firstUrl(text: string): string {
  const match = text.match(/https?:\/\/[^\s"'\\]+/i);
  if (!match) {
    return "";
  }
  return match[0]
    .replace(/[),.;]+$/, "")
    .replace(/\/chat\/completions\/?$/i, "")
    .replace(/\/models\/?$/i, "")
    .replace(/\/messages\/?$/i, "");
}

function bearerKey(text: string): string {
  const bearer = text.match(/Authorization\s*:\s*Bearer\s+([A-Za-z0-9._\-]+)/i);
  if (bearer) {
    return bearer[1];
  }
  const apiKey = text.match(/(?:x-api-key|api[-_]?key)\s*[:=]\s*["']?([A-Za-z0-9._\-]+)/i);
  return apiKey ? apiKey[1] : "";
}

function modelFromCommand(text: string): string {
  const jsonModel = text.match(/"model"\s*:\s*"([^"]+)"/i);
  if (jsonModel) {
    return jsonModel[1];
  }
  const flagModel = text.match(/(?:--model|-m)\s+["']?([A-Za-z0-9._/:@\-]+)/i);
  return flagModel ? flagModel[1] : "";
}

function jsonConfig(text: string): ModelDraft | null {
  const trimmed = text.trim();
  if (!trimmed.startsWith("{")) {
    return null;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }
  const record = parsed as Record<string, unknown>;
  const nested =
    record.model && typeof record.model === "object" && !Array.isArray(record.model)
      ? (record.model as Record<string, unknown>)
      : record;
  const url = take(nested, ["base_url", "baseUrl", "url", "endpoint", "api_base"]);
  const key = take(nested, ["api_key", "apiKey", "key", "token"]);
  const model = take(nested, ["model", "model_id", "modelId", "id"]);
  const provider = take(nested, ["provider", "provider_id", "providerId"]) || providerFromUrl(url);
  const name = take(nested, ["name", "label", "display_name"]) || model;
  if (!model && !url && !key) {
    return null;
  }
  return { name, provider, model, url, key };
}

/**
 * Parse curl / OpenAI CLI / Anthropic CLI / JSON config snippets into the draft.
 * Unknown fields are left untouched by the caller.
 */
export function parseCommandImport(text: string): Partial<ModelDraft> {
  const raw = text.trim();
  if (!raw) {
    return {};
  }
  const fromJson = jsonConfig(raw);
  if (fromJson) {
    return fromJson;
  }
  const url = firstUrl(raw);
  const key = bearerKey(raw);
  const model = modelFromCommand(raw);
  const provider = providerFromUrl(url);
  const nameMatch = raw.match(/--name\s+["']?([^"'\s]+)/i);
  return {
    ...(nameMatch ? { name: nameMatch[1] } : {}),
    ...(provider ? { provider } : {}),
    ...(model ? { model } : {}),
    ...(url ? { url } : {}),
    ...(key ? { key } : {}),
  };
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

/** Defensive parser for `/api/ai/models` / `/api/ai/settings` payloads. */
export function normalizeModelsSnapshot(raw: unknown): ModelsSnapshot {
  const record = asRecord(raw);
  const source = Array.isArray(record.savedModels)
    ? record.savedModels
    : Array.isArray(record.models)
      ? record.models
      : [];
  const savedModels: ModelProfile[] = [];
  source.forEach((item, index) => {
    const entry = asRecord(item);
    const id =
      typeof entry.id === "string" && entry.id.trim()
        ? entry.id.trim()
        : `model-${index + 1}`;
    if (savedModels.some((model) => model.id === id)) {
      return;
    }
    const model =
      typeof entry.model === "string" && entry.model.trim()
        ? entry.model.trim()
        : "";
    if (!model && !entry.name) {
      return;
    }
    savedModels.push({
      id,
      name:
        typeof entry.name === "string" && entry.name.trim()
          ? entry.name.trim()
          : model || id,
      provider: typeof entry.provider === "string" ? entry.provider : "",
      model,
      url: typeof entry.url === "string" ? entry.url : "",
      key: typeof entry.key === "string" ? entry.key : "",
      vision: Boolean(entry.vision),
      thinkingEffort:
        typeof entry.thinkingEffort === "string" ? entry.thinkingEffort : "",
    });
  });
  if (savedModels.length === 0) {
    const model = typeof record.model === "string" ? record.model.trim() : "";
    if (model) {
      savedModels.push({
        id: "default",
        name: model,
        provider: typeof record.provider === "string" ? record.provider : "",
        model,
        url: typeof record.url === "string" ? record.url : "",
        key: typeof record.key === "string" ? record.key : "",
      });
    }
  }
  const requested =
    typeof record.activeModelId === "string" ? record.activeModelId.trim() : "";
  const activeModelId =
    requested && savedModels.some((model) => model.id === requested)
      ? requested
      : savedModels[0]?.id ?? "";
  return {
    savedModels,
    activeModelId,
    thinkingEffort:
      typeof record.thinkingEffort === "string" ? record.thinkingEffort : "",
  };
}
