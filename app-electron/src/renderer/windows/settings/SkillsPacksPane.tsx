/**
 * Capability packs & skills (Batch 3B).
 *
 * Two v2 sections: pack installation from a local directory, then the real
 * discovered skill catalog (built-in + user + sub-agent) with a read-only
 * markdown viewer and delete action.
 */

import { useState } from "react";

export interface SkillEntry {
  key: string;
  name: string;
  description?: string;
  builtin?: boolean;
  fork?: boolean;
  valid?: boolean;
  status?: string;
}

export interface CapabilityPackEntry {
  id: string;
  name: string;
  abi: number;
  version?: string;
  description?: string;
  installed?: boolean;
  nodes?: number;
  edges?: number;
}

export interface ExternalSkillEntry {
  path: string;
  kind: string;
  exists: boolean;
  name?: string;
  description?: string;
}

export interface SkillsPacksPaneProps {
  skills?: SkillEntry[];
  packs?: CapabilityPackEntry[];
  extensionsDir?: string;
  onPackInstall?: (dir: string) => void | Promise<void>;
  onPackUninstall?: (id: string) => void | Promise<void>;
  onRefresh?: () => void;
  onSkillRead?: (key: string) => Promise<string>;
  onSkillDelete?: (key: string) => void | Promise<void>;
  onSkillAdd?: () => void;
  /** 外部标准技能（SKILL.md / .cursor/rules/*.mdc）的登记表。 */
  externalSkills?: ExternalSkillEntry[];
  onExternalSkillAdd?: (path: string) => void | Promise<void>;
  onExternalSkillDelete?: (path: string) => void | Promise<void>;
}

const EMPTY_SKILLS: SkillEntry[] = [];
const EMPTY_PACKS: CapabilityPackEntry[] = [];
const EMPTY_EXTERNAL: ExternalSkillEntry[] = [];

export function SkillsPacksPane({
  skills = EMPTY_SKILLS,
  packs = EMPTY_PACKS,
  extensionsDir = "",
  onPackInstall,
  onPackUninstall,
  onRefresh,
  onSkillRead,
  onSkillDelete,
  onSkillAdd,
  externalSkills = EMPTY_EXTERNAL,
  onExternalSkillAdd,
  onExternalSkillDelete,
}: SkillsPacksPaneProps) {
  const [packPath, setPackPath] = useState("");
  const [installing, setInstalling] = useState(false);
  const [message, setMessage] = useState("");
  const [viewing, setViewing] = useState<SkillEntry | null>(null);
  const [viewingText, setViewingText] = useState("");
  const [viewingLoading, setViewingLoading] = useState(false);
  const [externalPath, setExternalPath] = useState("");
  const [externalMessage, setExternalMessage] = useState("");

  const linkExternal = async () => {
    const path = externalPath.trim();
    if (!path) {
      return;
    }
    setExternalMessage("");
    try {
      await onExternalSkillAdd?.(path);
      setExternalPath("");
      setExternalMessage("外部技能已关联");
    } catch (error) {
      setExternalMessage(error instanceof Error ? error.message : "关联失败");
    }
  };

  const install = async () => {
    const dir = packPath.trim();
    if (!dir || installing) {
      return;
    }
    setInstalling(true);
    setMessage("");
    try {
      await onPackInstall?.(dir);
      setMessage("能力包已安装");
      setPackPath("");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : "安装失败");
    } finally {
      setInstalling(false);
    }
  };

  const openSkill = async (skill: SkillEntry) => {
    setViewing(skill);
    setViewingText("");
    if (!onSkillRead) {
      return;
    }
    setViewingLoading(true);
    try {
      setViewingText(await onSkillRead(skill.key));
    } catch (error) {
      setViewingText(error instanceof Error ? error.message : "读取失败");
    } finally {
      setViewingLoading(false);
    }
  };

  return (
    <section className="lunac-settings-pane" aria-label="技能">
      <div className="lunac-settings-section-bar">
        <span>能力包</span>
        <span className="lunac-settings-section-bar__count">CapabilityPack abi: 3</span>
      </div>
      <div className="lunac-settings-inline">
        <input
          className="lunac-settings-grow"
          aria-label="能力包目录"
          value={packPath}
          placeholder="能力包目录，例如 D:\packs\my-pack"
          onChange={(event) => setPackPath(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              void install();
            }
          }}
        />
        <button
          type="button"
          className="lunac-settings-button lunac-settings-button--primary"
          disabled={!packPath.trim() || installing}
          onClick={() => void install()}
        >
          {installing ? "安装中…" : "安装本地能力包"}
        </button>
        <button type="button" className="lunac-settings-button" onClick={onRefresh}>
          刷新
        </button>
      </div>
      {packs.length === 0 ? (
        <div className="lunac-settings-empty">
          还没有安装任何能力包。填一个目录（内含 capability-pack.json）就能装上。
        </div>
      ) : (
        <ul className="lunac-skill-list" aria-label="已安装能力包">
          {packs.map((pack) => (
            <li key={pack.id} className="lunac-skill-row">
              <div className="lunac-skill-row__main">
                <span className="lunac-skill-row__title">
                  {pack.name}
                  <span className="lunac-settings-badge">abi: {pack.abi}</span>
                  {pack.version ? <span className="lunac-skill-row__version">{pack.version}</span> : null}
                </span>
                <span className="lunac-skill-row__desc">
                  {pack.description ?? `${pack.nodes ?? 0} 节点 · ${pack.edges ?? 0} 边`}
                </span>
              </div>
              <button
                type="button"
                className="lunac-settings-button lunac-settings-button--danger"
                onClick={() => void onPackUninstall?.(pack.id)}
              >
                卸载
              </button>
            </li>
          ))}
        </ul>
      )}
      <p className="lunac-settings-hint">
        能力包把工具 / 技能 / 应用适配器一键装进认知图谱，装错 = 信任谁。
      </p>
      {message ? (
        <div className="lunac-settings-note" role="status">
          {message}
        </div>
      ) : null}

      <div className="lunac-settings-section-bar">
        <span>技能</span>
        <span className="lunac-settings-section-bar__count">{skills.length}</span>
        <span className="lunac-settings-section-bar__actions">
          <button type="button" className="lunac-icon-button" aria-label="刷新技能" title="刷新" onClick={onRefresh}>
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M20 11a8 8 0 1 0-2.3 5.7" />
              <path d="M20 4v7h-7" />
            </svg>
          </button>
          <button type="button" className="lunac-icon-button" aria-label="新增技能" title="新增技能" onClick={onSkillAdd}>
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
              <path d="M12 5v14M5 12h14" />
            </svg>
          </button>
        </span>
      </div>
      {extensionsDir ? <div className="lunac-settings-path">{extensionsDir}</div> : null}

      {skills.length === 0 ? (
        <div className="lunac-settings-empty">还没有发现技能。</div>
      ) : (
        <ul className="lunac-skill-list" aria-label="技能列表">
          {skills.map((skill) => (
            <li key={skill.key} className="lunac-skill-row" data-valid={skill.valid === false ? "false" : "true"}>
              <div className="lunac-skill-row__main">
                <span className="lunac-skill-row__title">
                  {skill.name || skill.key}
                  {skill.builtin ? <span className="lunac-settings-badge">内置</span> : null}
                  {skill.fork ? <span className="lunac-settings-badge">子代理</span> : null}
                </span>
                <span className="lunac-skill-row__desc">{skill.description ?? ""}</span>
              </div>
              <button
                type="button"
                className="lunac-settings-button"
                onClick={() => void openSkill(skill)}
              >
                查看
              </button>
              <button
                type="button"
                className="lunac-settings-button lunac-settings-button--danger"
                onClick={() => void onSkillDelete?.(skill.key)}
              >
                删除
              </button>
            </li>
          ))}
        </ul>
      )}

      <div className="lunac-settings-section-bar">
        <span>外部标准技能（SKILL.md / .mdc）</span>
        <span className="lunac-settings-section-bar__count">{externalSkills.length}</span>
      </div>
      <div className="lunac-settings-inline">
        <input
          className="lunac-settings-grow"
          aria-label="外部技能路径"
          value={externalPath}
          placeholder="SKILL.md 或 .cursor/rules/*.mdc 的完整路径"
          onChange={(event) => setExternalPath(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              void linkExternal();
            }
          }}
        />
        <button
          type="button"
          className="lunac-settings-button lunac-settings-button--primary"
          disabled={!externalPath.trim()}
          onClick={() => void linkExternal()}
        >
          导入 / 关联外部技能
        </button>
      </div>
      <p className="lunac-settings-hint">
        按标准路径登记外部技能，不改写原文件格式；正文仍留在你自己的仓库里。
      </p>
      {externalSkills.length === 0 ? (
        <div className="lunac-settings-empty">还没有关联外部标准技能。</div>
      ) : (
        <ul className="lunac-skill-list" aria-label="外部技能列表">
          {externalSkills.map((entry) => (
            <li
              key={entry.path}
              className="lunac-skill-row"
              data-valid={entry.exists ? "true" : "false"}
            >
              <div className="lunac-skill-row__main">
                <span className="lunac-skill-row__title">
                  {entry.name || entry.path.split(/[\\/]/).pop() || entry.path}
                  <span className="lunac-settings-badge">
                    {entry.kind === "cursor-mdc" ? ".mdc" : "SKILL.md"}
                  </span>
                  {entry.exists ? null : <span className="lunac-settings-badge">文件缺失</span>}
                </span>
                <span className="lunac-skill-row__desc">{entry.description ?? ""}</span>
                <span className="lunac-settings-path">{entry.path}</span>
              </div>
              <button
                type="button"
                className="lunac-settings-button lunac-settings-button--danger"
                onClick={() => void onExternalSkillDelete?.(entry.path)}
              >
                移除
              </button>
            </li>
          ))}
        </ul>
      )}
      {externalMessage ? (
        <div className="lunac-settings-note" role="status">
          {externalMessage}
        </div>
      ) : null}

      {viewing ? (
        <div className="lunac-v2-modal-backdrop lunac-settings-modal" onClick={() => setViewing(null)}>
          <div
            className="lunac-v2-modal lunac-settings-modal__card"
            role="dialog"
            aria-modal="true"
            aria-label={`技能 ${viewing.name || viewing.key}`}
            onClick={(event) => event.stopPropagation()}
          >
            <div className="lunac-model-modal__head">
              <span className="lunac-v2-modal__title">{viewing.name || viewing.key}</span>
              <button type="button" className="lunac-v2-modal__close" aria-label="关闭技能查看" onClick={() => setViewing(null)}>
                关闭
              </button>
            </div>
            <pre className="lunac-settings-markdown">
              {viewingLoading ? "读取中…" : viewingText || "（空）"}
            </pre>
          </div>
        </div>
      ) : null}
    </section>
  );
}
