/**
 * Data container for the embedded AI settings view.
 *
 * Loads all six panes from the live daemon and owns the transient UI state
 * (dirty tool list, usage range, proposal filter, experimental toggles). Model
 * and persona persistence is delegated upward so the Chat composer updates in
 * the same tick the dialog saves.
 */

import { useCallback, useEffect, useState } from "react";

import type { DaemonClient } from "../../api/daemonClient";
import { AiSettingsWindow, type AiSettingsTab } from "./AiSettingsWindow";
import type { CapabilityPackEntry, SkillEntry } from "./SkillsPacksPane";
import type { ModelProfile, ModelTestResult } from "./ModelsPane";
import type { PersonaEntry } from "./PersonasPane";
import type { PricingState, UsageDay, UsageRange } from "./UsageCostPane";
import type { MindDistillResult, MindEmbedding, MindProposal, MindStats } from "./MindGraphPane";
import type { ToolEntry } from "./ToolsMcpPane";

export interface AiSettingsHostProps {
  client: DaemonClient | null;
  onClose: () => void;
  initialTab?: AiSettingsTab;
  models: ModelProfile[];
  activeModelId: string;
  onPersistModels: (models: ModelProfile[], activeId: string) => Promise<void>;
  personas: PersonaEntry[];
  activePersonaId: string;
  activePetId?: string;
  onPersistPersonas: (personas: PersonaEntry[], activeAiId: string) => Promise<void>;
  onActivatePersona: (scope: "ai" | "pet", id: string) => Promise<void>;
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function asArray(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function pad(value: number): string {
  return value.toString().padStart(2, "0");
}

function dateList(range: UsageRange): string[] {
  const days = range === "today" ? 1 : range === "7d" ? 7 : 30;
  const now = new Date();
  const dates: string[] = [];
  for (let index = days - 1; index >= 0; index -= 1) {
    const date = new Date(now);
    date.setDate(now.getDate() - index);
    dates.push(`${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`);
  }
  return dates;
}

function skillFrom(value: unknown): SkillEntry | null {
  const record = asRecord(value);
  const key = typeof record.key === "string" ? record.key : "";
  if (!key) {
    return null;
  }
  return {
    key,
    name: typeof record.name === "string" && record.name ? record.name : key,
    description: typeof record.description === "string" ? record.description : "",
    builtin: Boolean(record.builtin),
    fork: Boolean(record.fork),
    valid: record.valid !== false,
    status: typeof record.status === "string" ? record.status : "",
  };
}

function packFrom(value: unknown): CapabilityPackEntry | null {
  const record = asRecord(value);
  const id = typeof record.id === "string" ? record.id : "";
  if (!id) {
    return null;
  }
  return {
    id,
    name: typeof record.name === "string" && record.name ? record.name : id,
    abi: typeof record.abi === "number" ? record.abi : 3,
    version: typeof record.version === "string" ? record.version : "",
    description: typeof record.description === "string" ? record.description : "",
    installed: record.bucket !== undefined ? true : Boolean(record.installed),
  };
}

function proposalFrom(value: unknown): MindProposal | null {
  const record = asRecord(value);
  const id = typeof record.id === "string" ? record.id : "";
  if (!id) {
    return null;
  }
  return {
    id,
    title: typeof record.title === "string" ? record.title : id,
    kind: typeof record.kind === "string" ? record.kind : "",
    scope: typeof record.scope === "string" ? record.scope : "",
    body: typeof record.body === "string" ? record.body : "",
    summary: typeof record.summary === "string" ? record.summary : "",
    status: typeof record.status === "string" ? record.status : "",
    surprise: typeof record.surprise === "number" ? record.surprise : 0,
    novelty: typeof record.novelty === "number" ? record.novelty : 0,
    targetPath: typeof record.targetPath === "string" ? record.targetPath : "",
    beforeText: typeof record.beforeText === "string" ? record.beforeText : "",
    afterText: typeof record.afterText === "string" ? record.afterText : "",
    rationale: typeof record.rationale === "string" ? record.rationale : "",
    sourceExcerpt: typeof record.sourceExcerpt === "string" ? record.sourceExcerpt : "",
  };
}

export function AiSettingsHost({
  client,
  onClose,
  initialTab,
  models,
  activeModelId,
  onPersistModels,
  personas,
  activePersonaId,
  activePetId,
  onPersistPersonas,
  onActivatePersona,
}: AiSettingsHostProps) {
  const [tools, setTools] = useState<ToolEntry[]>([]);
  const [skills, setSkills] = useState<SkillEntry[]>([]);
  const [packs, setPacks] = useState<CapabilityPackEntry[]>([]);
  const [extensionsDir, setExtensionsDir] = useState("");
  const [usageDays, setUsageDays] = useState<UsageDay[]>([]);
  const [pricing, setPricing] = useState<PricingState>({});
  const [usageRange, setUsageRange] = useState<UsageRange>("today");
  const [usageModel, setUsageModel] = useState("");
  const [mindStats, setMindStats] = useState<MindStats>({});
  const [embedding, setEmbedding] = useState<MindEmbedding>({});
  const [proposals, setProposals] = useState<MindProposal[]>([]);
  const [proposalStatus, setProposalStatus] = useState("pending");
  const [selfEvolve, setSelfEvolve] = useState(false);
  const [autoPopup, setAutoPopup] = useState(true);

  const loadTools = useCallback(async () => {
    if (!client) {
      return;
    }
    try {
      const response = await client.getJson<{ tools?: unknown }>("/api/ai/tools");
      const list = asArray(response.tools).map((item, index) => {
        const record = asRecord(item);
        const name = typeof record.name === "string" ? record.name : `tool-${index}`;
        return {
          id: typeof record.id === "string" ? record.id : name,
          name,
          description: typeof record.description === "string" ? record.description : "",
          enabled: record.enabled !== false,
        } satisfies ToolEntry;
      });
      setTools(list);
    } catch {
      // The panel stays usable with the last known list.
    }
  }, [client]);

  const loadSkills = useCallback(async () => {
    if (!client) {
      return;
    }
    try {
      const [skillsResponse, packsResponse] = await Promise.all([
        client.getJson<{ skills?: unknown; dir?: string }>("/api/ai/skills"),
        client.getJson<{ packs?: unknown }>("/api/ai/packs"),
      ]);
      const skillsRecord = asRecord(skillsResponse.skills);
      const entries = asArray(skillsRecord.entries ?? skillsResponse.skills)
        .map(skillFrom)
        .filter((entry): entry is SkillEntry => entry !== null);
      setSkills(entries);
      if (typeof skillsResponse.dir === "string") {
        setExtensionsDir(skillsResponse.dir);
      }
      const packsRecord = asRecord(packsResponse.packs);
      const packItems = asArray(packsRecord.packs ?? packsResponse.packs)
        .map(packFrom)
        .filter((entry): entry is CapabilityPackEntry => entry !== null);
      setPacks(packItems);
    } catch {
      // Keep the previous catalog on transient errors.
    }
  }, [client]);

  const loadUsage = useCallback(
    async (range: UsageRange) => {
      if (!client) {
        return;
      }
      try {
        const dates = dateList(range);
        const offset = -new Date().getTimezoneOffset();
        const response = await client.getJson<{ days?: unknown }>(
          `/api/ai/usage?dates=${encodeURIComponent(dates.join(","))}&offset=${offset}`,
        );
        setUsageDays(
          asArray(response.days).map((item) => {
            const record = asRecord(item);
            return {
              date: typeof record.date === "string" ? record.date : "",
              turns: typeof record.turns === "number" ? record.turns : 0,
              requests: typeof record.requests === "number" ? record.requests : 0,
              input: typeof record.input === "number" ? record.input : 0,
              output: typeof record.output === "number" ? record.output : 0,
              cacheRead: typeof record.cacheRead === "number" ? record.cacheRead : 0,
              cacheCreate: typeof record.cacheCreate === "number" ? record.cacheCreate : 0,
              models: asArray(record.models).map((entry) => {
                const model = asRecord(entry);
                return {
                  model: typeof model.model === "string" ? model.model : "",
                  source: typeof model.source === "string" ? model.source : "",
                  turns: typeof model.turns === "number" ? model.turns : 0,
                  requests: typeof model.requests === "number" ? model.requests : 0,
                  input: typeof model.input === "number" ? model.input : 0,
                  output: typeof model.output === "number" ? model.output : 0,
                  cacheRead: typeof model.cacheRead === "number" ? model.cacheRead : 0,
                  cacheCreate: typeof model.cacheCreate === "number" ? model.cacheCreate : 0,
                };
              }),
            } satisfies UsageDay;
          }),
        );
      } catch {
        setUsageDays([]);
      }
    },
    [client],
  );

  const loadPricing = useCallback(async () => {
    if (!client) {
      return;
    }
    try {
      const response = await client.getJson<{ state?: unknown }>("/api/ai/pricing");
      const state = asRecord(response.state);
      setPricing({
        path: typeof state.path === "string" ? state.path : "",
        text: typeof state.text === "string" ? state.text : "",
        pendingPath: typeof state.pendingPath === "string" ? state.pendingPath : "",
        pendingText: typeof state.pendingText === "string" ? state.pendingText : "",
      });
    } catch {
      setPricing({});
    }
  }, [client]);

  const loadMind = useCallback(async () => {
    if (!client) {
      return;
    }
    try {
      const [statsResponse, embedResponse] = await Promise.all([
        client.getJson<{ stats?: unknown }>("/api/mind/stats"),
        client.getJson<{ stats?: unknown }>("/api/mind/embed-stats"),
      ]);
      const stats = asRecord(statsResponse.stats);
      setMindStats({
        nodes: typeof stats.nodes === "number" ? stats.nodes : 0,
        edges: typeof stats.edges === "number" ? stats.edges : 0,
        proposals: typeof stats.proposals === "number" ? stats.proposals : 0,
        pendingProposals:
          typeof stats.pendingProposals === "number" ? stats.pendingProposals : 0,
      });
      const embed = asRecord(embedResponse.stats);
      setEmbedding({
        total_nodes: typeof embed.total_nodes === "number" ? embed.total_nodes : 0,
        embedded_nodes: typeof embed.embedded_nodes === "number" ? embed.embedded_nodes : 0,
        model: typeof embed.model === "string" ? embed.model : "",
        dim: typeof embed.dim === "number" ? embed.dim : 0,
        backend: typeof embed.backend === "string" ? embed.backend : "",
      });
    } catch {
      // Keep previous stats.
    }
  }, [client]);

  const loadProposals = useCallback(
    async (status: string) => {
      if (!client) {
        return;
      }
      try {
        const response = await client.getJson<{ proposals?: unknown }>(
          `/api/mind/proposals?status=${encodeURIComponent(status)}`,
        );
        const inner = asRecord(response.proposals);
        const items = asArray(Array.isArray(response.proposals) ? response.proposals : inner.proposals)
          .map(proposalFrom)
          .filter((entry): entry is MindProposal => entry !== null);
        setProposals(items);
      } catch {
        setProposals([]);
      }
    },
    [client],
  );

  const loadChatToggles = useCallback(async () => {
    if (!client) {
      return;
    }
    try {
      const snapshot = await client.aiSettings();
      const chat = asRecord(snapshot.chat);
      setSelfEvolve(chat.selfEvolve === true);
      setAutoPopup(chat.autoPopup !== false);
    } catch {
      // Defaults stay in place.
    }
  }, [client]);

  useEffect(() => {
    void loadTools();
    void loadSkills();
    void loadPricing();
    void loadMind();
    void loadChatToggles();
  }, [loadChatToggles, loadMind, loadPricing, loadSkills, loadTools]);

  useEffect(() => {
    void loadUsage(usageRange);
  }, [loadUsage, usageRange]);

  useEffect(() => {
    void loadProposals(proposalStatus);
  }, [loadProposals, proposalStatus]);

  const persistModels = useCallback(
    async (next: ModelProfile[], activeId: string) => {
      await onPersistModels(next, activeId);
    },
    [onPersistModels],
  );

  const persistPersonas = useCallback(
    async (next: PersonaEntry[], activeId: string) => {
      await onPersistPersonas(next, activeId);
    },
    [onPersistPersonas],
  );

  const saveTools = useCallback(
    async (next: ToolEntry[]) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/tools", {
        tools: next.map((tool) => ({ name: tool.name, enabled: tool.enabled })),
      });
      await loadTools();
    },
    [client, loadTools],
  );

  const readSkill = useCallback(
    async (key: string) => {
      if (!client) {
        return "";
      }
      const response = await client.getJson<{ skill?: unknown }>(
        `/api/ai/skills/read?key=${encodeURIComponent(key)}`,
      );
      const skill = asRecord(response.skill);
      return typeof skill.content === "string" ? skill.content : "";
    },
    [client],
  );

  const deleteSkill = useCallback(
    async (key: string) => {
      if (!client) {
        return;
      }
      await client.deleteJson(`/api/ai/skills?key=${encodeURIComponent(key)}`);
      await loadSkills();
    },
    [client, loadSkills],
  );

  const addSkill = useCallback(async () => {
    if (!client) {
      return;
    }
    const key = `custom-${Date.now()}`;
    const content = [
      "---",
      "name: 自定义技能",
      "description: 在 AI 设置里新建的技能，编辑后按需补充流程。",
      "---",
      "",
      "写下这个技能要遵守的步骤。",
      "",
    ].join("\n");
    await client.postJson("/api/ai/skills", { key, content });
    await loadSkills();
  }, [client, loadSkills]);

  const installPack = useCallback(
    async (dir: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/packs/install", { dir });
      await loadSkills();
    },
    [client, loadSkills],
  );

  const uninstallPack = useCallback(
    async (id: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/packs/uninstall", { id });
      await loadSkills();
    },
    [client, loadSkills],
  );

  const saveChatToggle = useCallback(
    async (patch: Record<string, boolean>) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/chat-settings", patch);
    },
    [client],
  );

  const testModel = useCallback(
    async (model: ModelProfile): Promise<ModelTestResult> => {
      if (!client) {
        return { ok: false, category: "request_failed", message: "daemon 未连接" };
      }
      const response = await client.postJson<{ result?: unknown }>("/api/ai/models/test", {
        url: model.url ?? "",
        key: model.key ?? "",
        model: model.model,
        provider: model.provider,
      });
      const result = asRecord(response.result);
      return {
        ok: result.ok === true,
        latencyMs: typeof result.latencyMs === "number" ? result.latencyMs : 0,
        category: typeof result.category === "string" ? result.category : "",
        message: typeof result.message === "string" ? result.message : "",
      };
    },
    [client],
  );

  const updatePricing = useCallback(
    async (agent: boolean) => {
      if (!client) {
        return;
      }
      await client.postJson(agent ? "/api/ai/pricing/agent" : "/api/ai/pricing/silent");
      await loadPricing();
    },
    [client, loadPricing],
  );

  const openPricing = useCallback(() => {
    if (client && pricing.path) {
      void client.coreLaunch(pricing.path).catch(() => undefined);
    }
  }, [client, pricing.path]);

  const approveProposal = useCallback(
    async (id: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/mind/review", { id, approve: true });
      await Promise.all([loadProposals(proposalStatus), loadMind()]);
    },
    [client, loadMind, loadProposals, proposalStatus],
  );

  const rejectProposal = useCallback(
    async (id: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/mind/review", { id, approve: false });
      await Promise.all([loadProposals(proposalStatus), loadMind()]);
    },
    [client, loadMind, loadProposals, proposalStatus],
  );

  const reindexMind = useCallback(async () => {
    if (!client) {
      return;
    }
    await client.postJson("/api/mind/rebuild");
    await loadMind();
  }, [client, loadMind]);

  const distillMind = useCallback(async (): Promise<MindDistillResult> => {
    if (!client) {
      return { sessionsScanned: 0, proposalsCreated: 0, pendingTotal: 0 };
    }
    const response = await client.postJson<{
      sessionsScanned?: unknown;
      proposalsCreated?: unknown;
      pendingTotal?: unknown;
    }>("/api/mind/distill", { limit: 10 });
    const result: MindDistillResult = {
      sessionsScanned: typeof response.sessionsScanned === "number" ? response.sessionsScanned : 0,
      proposalsCreated:
        typeof response.proposalsCreated === "number" ? response.proposalsCreated : 0,
      pendingTotal: typeof response.pendingTotal === "number" ? response.pendingTotal : 0,
    };
    await Promise.all([loadProposals(proposalStatus), loadMind()]);
    return result;
  }, [client, loadMind, loadProposals, proposalStatus]);

  // 把「自举演进」从关切到开、且当前一条待审建议都没有时，后台静默提炼一次，
  // 让用户打开开关后立即看到可用建议（提炼失败不影响开关已落盘）。
  const toggleSelfEvolve = useCallback(
    (enabled: boolean) => {
      setSelfEvolve(enabled);
      void saveChatToggle({ selfEvolve: enabled });
      if (enabled && (mindStats.pendingProposals ?? 0) === 0) {
        void distillMind().catch(() => undefined);
      }
    },
    [distillMind, mindStats.pendingProposals, saveChatToggle],
  );

  return (
    <AiSettingsWindow
      initialTab={initialTab}
      onClose={onClose}
      modelsPane={{
        models,
        activeModelId,
        onAdd: (model) => persistModels([...models, model], model.id),
        onUpdate: (model) =>
          persistModels(
            models.map((entry) => (entry.id === model.id ? model : entry)),
            activeModelId,
          ),
        onDelete: (id) => {
          const next = models.filter((entry) => entry.id !== id);
          const active = activeModelId === id ? next[0]?.id ?? "" : activeModelId;
          return persistModels(next, active);
        },
        onSetActive: (id) => persistModels(models, id),
        onTest: testModel,
      }}
      toolsPane={{
        tools,
        onSave: saveTools,
      }}
      skillsPane={{
        skills,
        packs,
        extensionsDir,
        onPackInstall: installPack,
        onPackUninstall: uninstallPack,
        onRefresh: () => {
          void loadSkills();
        },
        onSkillRead: readSkill,
        onSkillDelete: deleteSkill,
        onSkillAdd: () => {
          void addSkill();
        },
      }}
      personasPane={{
        personas,
        activeAiId: activePersonaId,
        activePetId,
        onSave: async (persona) => {
          const exists = personas.some((entry) => entry.id === persona.id);
          const next = exists
            ? personas.map((entry) => (entry.id === persona.id ? persona : entry))
            : [...personas, persona];
          const fallbackAi =
            persona.scope === "ai" || persona.scope === "both"
              ? persona.id
              : activePersonaId;
          await persistPersonas(next, fallbackAi || "");
          if (persona.scope === "pet") {
            await onActivatePersona("pet", persona.id);
          }
        },
        onDelete: async (id) => {
          const next = personas.filter((entry) => entry.id !== id);
          const active =
            activePersonaId === id
              ? next.find((entry) => entry.scope === "ai" || entry.scope === "both")?.id ?? ""
              : activePersonaId;
          await persistPersonas(next, active);
        },
        onActivateAi: (id) => onActivatePersona("ai", id),
        onActivatePet: (id) => onActivatePersona("pet", id),
      }}
      usagePane={{
        days: usageDays,
        pricing,
        range: usageRange,
        onRangeChange: setUsageRange,
        modelFilter: usageModel,
        onModelFilterChange: setUsageModel,
        onUpdatePricing: () => updatePricing(false),
        onAgentPricing: () => updatePricing(true),
        onOpenPricing: openPricing,
      }}
      mindPane={{
        stats: mindStats,
        embedding,
        proposals,
        proposalStatus,
        selfBootstrapEnabled: selfEvolve,
        autoPopupEnabled: autoPopup,
        onProposalStatusChange: setProposalStatus,
        onApprove: (id) => {
          void approveProposal(id);
        },
        onReject: (id) => {
          void rejectProposal(id);
        },
        onReindex: reindexMind,
        onDistill: distillMind,
        onRefresh: () => {
          void loadMind();
          void loadProposals(proposalStatus);
        },
        onToggleSelfBootstrap: toggleSelfEvolve,
        onToggleAutoPopup: (enabled) => {
          setAutoPopup(enabled);
          void saveChatToggle({ autoPopup: enabled });
        },
      }}
    />
  );
}
