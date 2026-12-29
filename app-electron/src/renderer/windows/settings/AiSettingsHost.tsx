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
import type {
  AbilityEntry,
  ExternalSkillEntry,
  McpServerEntry,
} from "./CapabilitiesPane";
import type { ModelProfile, ModelTestResult } from "./ModelsPane";
import type { PersonaEntry } from "./PersonasPane";
import type { PricingState, UsageDay, UsageRange } from "./UsageCostPane";
import type { LearnedPolicy, MindDistillResult, MindEmbedding, MindProposal, MindStats } from "./MindGraphPane";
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
  /**
   * Batch 11：路线图详情面板的「跳转原会话」。由宿主注入（`WindowRouter` 有
   * 会话切换能力）；未注入时该按钮不渲染。
   */
  onOpenSession?: (sessionId: string) => void;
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
    sessionId: typeof record.sessionId === "string" ? record.sessionId : "",
  };
}

/** 把 `policies` 响应整理成 `LearnedPolicy[]`（缺 id 的条目丢弃）。 */
function policiesFrom(value: unknown): LearnedPolicy[] {
  return asArray(value)
    .map((item): LearnedPolicy | null => {
      const record = asRecord(item);
      const id = typeof record.id === "string" ? record.id : "";
      if (!id) {
        return null;
      }
      return {
        id,
        scope: typeof record.scope === "string" ? record.scope : "",
        workspace: typeof record.workspace === "string" ? record.workspace : "",
        trigger: typeof record.trigger === "string" ? record.trigger : "",
        rule: typeof record.rule === "string" ? record.rule : "",
        state: typeof record.state === "string" ? record.state : "shadow",
        evidenceCount: typeof record.evidenceCount === "number" ? record.evidenceCount : 0,
        positiveTrials: typeof record.positiveTrials === "number" ? record.positiveTrials : 0,
        negativeTrials: typeof record.negativeTrials === "number" ? record.negativeTrials : 0,
      };
    })
    .filter((entry): entry is LearnedPolicy => entry !== null);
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
  onOpenSession,
}: AiSettingsHostProps) {
  const [tools, setTools] = useState<ToolEntry[]>([]);
  const [skills, setSkills] = useState<SkillEntry[]>([]);
  const [packs, setPacks] = useState<CapabilityPackEntry[]>([]);
  const [abilities, setAbilities] = useState<AbilityEntry[]>([]);
  const [mcpServers, setMcpServers] = useState<McpServerEntry[]>([]);
  const [externalSkills, setExternalSkills] = useState<ExternalSkillEntry[]>([]);
  const [extensionsDir, setExtensionsDir] = useState("");
  const [usageDays, setUsageDays] = useState<UsageDay[]>([]);
  const [pricing, setPricing] = useState<PricingState>({});
  const [usageRange, setUsageRange] = useState<UsageRange>("today");
  const [usageModel, setUsageModel] = useState("");
  const [mindStats, setMindStats] = useState<MindStats>({});
  const [embedding, setEmbedding] = useState<MindEmbedding>({});
  const [proposals, setProposals] = useState<MindProposal[]>([]);
  const [policies, setPolicies] = useState<LearnedPolicy[]>([]);
  const [proposalStatus, setProposalStatus] = useState("pending");
  const [selfEvolve, setSelfEvolve] = useState(false);
  const [autoPopup, setAutoPopup] = useState(true);
  const [visionModelId, setVisionModelId] = useState("");

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    void client
      .getJson<{ models?: { visionModelId?: unknown } }>("/api/ai/models")
      .then((response) => {
        if (cancelled) {
          return;
        }
        const id =
          typeof response.models?.visionModelId === "string"
            ? response.models.visionModelId.trim()
            : "";
        setVisionModelId(id);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [client]);

  const saveVisionModel = useCallback(
    async (nextId: string) => {
      const cleaned = nextId.trim();
      setVisionModelId(cleaned);
      if (!client) {
        return;
      }
      try {
        await client.postJson("/api/ai/models", {
          visionModelId: cleaned || null,
        });
      } catch {
        // Keep UI responsive; next reload reconciles from daemon.
      }
    },
    [client],
  );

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

  /** 「编排 / 新建能力」与外部标准技能 / MCP 服务器登记表。 */
  const loadCapabilityRegistry = useCallback(async () => {
    if (!client) {
      return;
    }
    try {
      const [abilitiesResponse, mcpResponse, externalResponse] = await Promise.all([
        client.getJson<{ abilities?: unknown }>("/api/ai/abilities"),
        client.getJson<{ servers?: unknown }>("/api/ai/mcp-servers"),
        client.getJson<{ skills?: unknown }>("/api/ai/external-skills"),
      ]);
      const abilityList = asRecord(abilitiesResponse.abilities);
      setAbilities(
        asArray(abilityList.abilities).map((item) => {
          const record = asRecord(item);
          const strings = (key: string) =>
            asArray(record[key]).filter((entry): entry is string => typeof entry === "string");
          return {
            id: typeof record.id === "string" ? record.id : "",
            name: typeof record.name === "string" ? record.name : "",
            description: typeof record.description === "string" ? record.description : "",
            skills: strings("skills"),
            tools: strings("tools"),
            memoryNamespaces: strings("memoryNamespaces"),
          } satisfies AbilityEntry;
        }).filter((ability) => ability.id.length > 0),
      );
      const serverList = asRecord(mcpResponse.servers);
      setMcpServers(
        asArray(serverList.servers).map((item) => {
          const record = asRecord(item);
          return {
            name: typeof record.name === "string" ? record.name : "",
            enabled: record.enabled !== false,
            transport: typeof record.transport === "string" ? record.transport : "http",
            valid: record.valid === true,
            reason: typeof record.reason === "string" ? record.reason : "",
          } satisfies McpServerEntry;
        }).filter((server) => server.name.length > 0),
      );
      const externalList = asRecord(externalResponse.skills);
      setExternalSkills(
        asArray(externalList.skills).map((item) => {
          const record = asRecord(item);
          return {
            path: typeof record.path === "string" ? record.path : "",
            kind: typeof record.kind === "string" ? record.kind : "",
            exists: record.exists === true,
            name: typeof record.name === "string" ? record.name : "",
            description: typeof record.description === "string" ? record.description : "",
          } satisfies ExternalSkillEntry;
        }).filter((entry) => entry.path.length > 0),
      );
    } catch {
      // 登记表读不出时页面照常可用（能力包与技能仍在）。
    }
  }, [client]);

  const loadUsage = useCallback(    async (range: UsageRange) => {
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
        modelsConfigured:
          typeof state.modelsConfigured === "boolean" ? state.modelsConfigured : undefined,
        referenceText: typeof state.referenceText === "string" ? state.referenceText : "",
        referenceNote: typeof state.referenceNote === "string" ? state.referenceNote : "",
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

  // Phase 8 · P8-1：自学习行为策略（`GET /api/mind/policies`）。读失败保留上一份列表。
  const loadPolicies = useCallback(async () => {
    if (!client) {
      return;
    }
    try {
      const response = await client.getJson<{ policies?: unknown }>("/api/mind/policies");
      setPolicies(policiesFrom(response.policies));
    } catch {
      // Keep the previous policy list.
    }
  }, [client]);

  const reflectPolicies = useCallback(async (): Promise<LearnedPolicy[]> => {
    if (!client) {
      return [];
    }
    const response = await client.postJson<{ policies?: unknown }>("/api/mind/policies/reflect");
    const items = policiesFrom(response.policies);
    setPolicies(items);
    return items;
  }, [client]);

  const reviewPolicy = useCallback(
    async (id: string, action: "approve" | "rollback") => {
      if (!client) {
        return;
      }
      const response = await client.postJson<{ policies?: unknown }>("/api/mind/policies/review", {
        id,
        action,
      });
      setPolicies(policiesFrom(response.policies));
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
    void loadCapabilityRegistry();
    void loadPricing();
    void loadMind();
    void loadPolicies();
    void loadChatToggles();
  }, [
    loadCapabilityRegistry,
    loadChatToggles,
    loadMind,
    loadPolicies,
    loadPricing,
    loadSkills,
    loadTools,
  ]);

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

  const saveAbility = useCallback(
    async (ability: {
      id?: string;
      name: string;
      description: string;
      skills: string[];
      tools: string[];
      memoryNamespaces: string[];
    }) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/abilities", { action: "save", ...ability });
      await loadCapabilityRegistry();
    },
    [client, loadCapabilityRegistry],
  );

  const deleteAbility = useCallback(
    async (id: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/abilities", { action: "delete", id });
      await loadCapabilityRegistry();
    },
    [client, loadCapabilityRegistry],
  );

  const saveMcpServers = useCallback(
    async (pasted: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/mcp-servers", { action: "save", pasted });
      await loadCapabilityRegistry();
    },
    [client, loadCapabilityRegistry],
  );

  const toggleMcpServer = useCallback(
    async (name: string, enabled: boolean) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/mcp-servers", { action: "toggle", name, enabled });
      await loadCapabilityRegistry();
    },
    [client, loadCapabilityRegistry],
  );

  const deleteMcpServer = useCallback(
    async (name: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/mcp-servers", { action: "delete", name });
      await loadCapabilityRegistry();
    },
    [client, loadCapabilityRegistry],
  );

  const addExternalSkill = useCallback(
    async (path: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/external-skills", { action: "add", path });
      await loadCapabilityRegistry();
    },
    [client, loadCapabilityRegistry],
  );

  const deleteExternalSkill = useCallback(
    async (path: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/ai/external-skills", { action: "delete", path });
      await loadCapabilityRegistry();
    },
    [client, loadCapabilityRegistry],
  );

  const saveChatToggle = useCallback(    async (patch: Record<string, boolean>) => {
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

  /** 合并后的单一「更新价格」：静默子 Agent 联网核对官方定价，写完再刷新价表。 */
  const updatePricing = useCallback(async () => {
    if (!client) {
      return;
    }
    // 批次 3：后端明确拒绝（例如只返回全 0 default）时把原因抛给面板显示，
    // 绝不假装成功。
    const response = await client.postJson<{
      result?: { ok?: boolean; updated?: number; error?: string };
    }>("/api/ai/pricing/agent");
    await loadPricing();
    if (response?.result && response.result.ok === false) {
      throw new Error(response.result.error || "更新价格失败");
    }
  }, [client, loadPricing]);

  /**
   * 批次 3：一键填入内置**参考价**（人工整理，非官方实时价）。后端拒绝时
   * 同样把原因抛给面板，不静默成功。
   */
  const fillReferencePricing = useCallback(async () => {
    if (!client) {
      return;
    }
    const response = await client.postJson<{
      ok?: boolean;
      updated?: number;
      error?: string;
    }>("/api/ai/pricing/reference");
    await loadPricing();
    if (response?.ok === false) {
      throw new Error(response.error || "填入参考价失败");
    }
  }, [client, loadPricing]);

  /** 先确保 `pricing.json` 已落盘，再交给系统 shell 打开。 */
  const openPricing = useCallback(() => {
    if (!client) {
      return;
    }
    void client
      .postJson("/api/ai/pricing/open")
      .catch(() => undefined)
      .then(() => loadPricing());
  }, [client, loadPricing]);

  /**
   * Batch 11：路线图详情面板的「一句话就地编辑」——采纳时把用户改过的方向
   * 作为 `text` 一并发给后端（`mind_graph::review_proposal_with_text_json`），
   * 以前这里直接丢掉了 `editedText`。
   */
  const approveProposal = useCallback(
    async (id: string, editedText?: string) => {
      if (!client) {
        return;
      }
      const payload: Record<string, unknown> = { id, approve: true };
      if (editedText && editedText.trim()) {
        payload.text = editedText.trim();
      }
      await client.postJson("/api/mind/review", payload);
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

  /**
   * 切片 S3：「删除」升级为真删除——后端把这条建议从待审列表里彻底摘掉
   * （`POST /api/mind/delete`），删完立刻刷新数据库列表与统计计数，重进页面
   * 不会再看到已删掉的旧条目。
   */
  const deleteProposal = useCallback(
    async (id: string) => {
      if (!client) {
        return;
      }
      await client.postJson("/api/mind/delete", { id });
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
        visionModelId,
        onAdd: (model) => persistModels([...models, model], model.id),
        onUpdate: (model) =>
          persistModels(
            models.map((entry) => (entry.id === model.id ? model : entry)),
            activeModelId,
          ),
        onDelete: (id) => {
          const next = models.filter((entry) => entry.id !== id);
          const active = activeModelId === id ? next[0]?.id ?? "" : activeModelId;
          if (visionModelId === id) {
            void saveVisionModel("");
          }
          return persistModels(next, active);
        },
        onSetActive: (id) => persistModels(models, id),
        onSetVisionModel: saveVisionModel,
        onTest: testModel,
      }}
      capabilityPane={{
        tools,
        onToolSave: saveTools,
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
        abilities,
        onAbilitySave: saveAbility,
        onAbilityDelete: deleteAbility,
        mcpServers,
        onMcpServersSave: saveMcpServers,
        onMcpToggle: toggleMcpServer,
        onMcpDelete: deleteMcpServer,
        externalSkills,
        onExternalSkillAdd: addExternalSkill,
        onExternalSkillDelete: deleteExternalSkill,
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
        onUpdatePricing: updatePricing,
        onFillReferencePricing: fillReferencePricing,
        onOpenPricing: openPricing,
      }}
      mindPane={{
        stats: mindStats,
        embedding,
        proposals,
        policies,
        proposalStatus,
        selfBootstrapEnabled: selfEvolve,
        autoPopupEnabled: autoPopup,
        onProposalStatusChange: setProposalStatus,
        onApprove: (id, editedText) => {
          void approveProposal(id, editedText);
        },
        onReject: (id) => {
          void rejectProposal(id);
        },
        // Batch 11 → 切片 S3：「删除」= 真删除（后端摘掉这条建议），不再是只改状态。
        onDelete: (id) => {
          void deleteProposal(id);
        },
        onReindex: reindexMind,
        onDistill: distillMind,
        onReflectPolicies: reflectPolicies,
        onReviewPolicy: reviewPolicy,
        onRefresh: () => {
          void loadMind();
          void loadProposals(proposalStatus);
          void loadPolicies();
        },
        onToggleSelfBootstrap: toggleSelfEvolve,
        onToggleAutoPopup: (enabled) => {
          setAutoPopup(enabled);
          void saveChatToggle({ autoPopup: enabled });
        },
        // Batch 11：跳回这条建议的来源会话（宿主注入才渲染按钮）。
        onOpenSourceSession: onOpenSession
          ? (proposal) => {
              const id = (proposal.sessionId ?? "").trim();
              if (id) {
                onOpenSession(id);
              }
            }
          : undefined,
      }}
    />
  );
}
