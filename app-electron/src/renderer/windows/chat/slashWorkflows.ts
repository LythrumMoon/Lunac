/**
 * Reusable personal `/命令` workflow palette & cross-plugin ecosystem actions.
 *
 * Users can invoke built-in workflows (`/paper`, `/downloads`, `/review`,
 * `/weekly`, `/music`, `/pet`) or save any prompt as a custom reusable `/命令`
 * with `{{参数}}` slots. Command names stay ASCII so the slash palette, the
 * composer chips and the host side all read the same token.
 */

export interface SlashWorkflow {
  id: string;
  command: string;
  label: string;
  description: string;
  template: string;
  ecosystem?: { target: "music" | "tuning" | "pet" | "downloads"; action: string; args?: Record<string, unknown> };
  custom?: boolean;
}

const CUSTOM_WORKFLOWS_KEY = "lunac.customWorkflows.v1";

export const BUILTIN_SLASH_WORKFLOWS: readonly SlashWorkflow[] = [
  {
    id: "wf-paper",
    command: "/paper",
    label: "速读论文要点",
    description: "提炼研究问题、核心方法、实验结论与可复用启发",
    template: "请速读并总结这篇论文（{{文件名或链接}}）：1) 核心问题 2) 创新方法 3) 关键实验结果 4) 局限与启发。",
  },
  {
    id: "wf-downloads",
    command: "/downloads",
    label: "整理最近下载",
    description: "按文档 / 压缩包 / 安装包归类并列出可清理大文件",
    template: "请检查我最近的下载文件列表，按类型分类并给出安全清理建议（先列清单再执行）。",
  },
  {
    id: "wf-review",
    command: "/review",
    label: "深度代码审查",
    description: "检查当前工作区改动的边界条件、性能隐患与类型安全",
    template: "请审查当前工作区最近改动（{{范围或默认全部}}），重点排查并发竞态、资源泄漏、错误处理与边界条件。",
  },
  {
    id: "wf-weekly",
    command: "/weekly",
    label: "生成极简周报",
    description: "汇总本周代码提交与已完成任务，输出结构化周报",
    template: "请根据最近工作区提交记录与会话进展，生成一份结构化周报（本周产出 / 关键问题 / 下周计划）。",
  },
  {
    id: "wf-music",
    command: "/music",
    label: "播放或切换背景音乐",
    description: "跨插件控制音乐播放器（播放/暂停/切歌）",
    template: "已为你触发音乐插件播放控制。",
    ecosystem: { target: "music", action: "toggle" },
  },
  {
    id: "wf-pet-ping",
    command: "/pet",
    label: "让桌宠主动探头提醒",
    description: "通过桌宠气泡与语音轻声提醒自己",
    template: "已触发桌宠主动提醒。",
    ecosystem: { target: "pet", action: "say", args: { text: "任务已经完成啦，记得回来验收哦。" } },
  },
];

export function loadCustomSlashWorkflows(): SlashWorkflow[] {
  try {
    const raw = window.localStorage.getItem(CUSTOM_WORKFLOWS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as SlashWorkflow[];
    return Array.isArray(parsed) ? parsed.filter((w) => w && w.command && w.template) : [];
  } catch {
    return [];
  }
}

export function saveCustomSlashWorkflow(item: Omit<SlashWorkflow, "id" | "custom">): SlashWorkflow[] {
  const cmd = item.command.startsWith("/") ? item.command.trim() : `/${item.command.trim()}`;
  const existing = loadCustomSlashWorkflows().filter((w) => w.command !== cmd);
  const next: SlashWorkflow[] = [
    {
      ...item,
      id: `wf-custom-${Date.now()}`,
      command: cmd,
      custom: true,
    },
    ...existing,
  ];
  try {
    window.localStorage.setItem(CUSTOM_WORKFLOWS_KEY, JSON.stringify(next));
  } catch {
    // Ignore storage quota errors.
  }
  return next;
}

export function allSlashWorkflows(): SlashWorkflow[] {
  return [...BUILTIN_SLASH_WORKFLOWS, ...loadCustomSlashWorkflows()];
}

export async function runEcosystemWorkflowAction(
  ecosystem: NonNullable<SlashWorkflow["ecosystem"]>,
): Promise<boolean> {
  try {
    const handshake = await window.lunac?.getDaemon?.();
    if (!handshake?.port) return false;
    const res = await fetch(`http://127.0.0.1:${handshake.port}/api/ecosystem/action`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        ...(handshake.token ? { Authorization: `Bearer ${handshake.token}` } : {}),
      },
      body: JSON.stringify(ecosystem),
    });
    return res.ok;
  } catch {
    return false;
  }
}
