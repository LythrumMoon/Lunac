/**
 * Skills & external standard skills (Batch 3B). Batch 3 dropped the redundant
 * 「能力包 / CapabilityPack」 shell: `packs` / `onPackInstall` / `onPackUninstall`
 * stay in the props type only so existing callers keep compiling.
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
  /** @deprecated 能力包 UI 已移除，仅为兼容旧调用方保留。 */
  packs?: CapabilityPackEntry[];
  extensionsDir?: string;
  /** @deprecated 能力包 UI 已移除，仅为兼容旧调用方保留。 */
  onPackInstall?: (dir: string) => void | Promise<void>;
  /** @deprecated 能力包 UI 已移除，仅为兼容旧调用方保留。 */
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
const EMPTY_EXTERNAL: ExternalSkillEntry[] = [];

export function SkillsPacksPane({
  skills = EMPTY_SKILLS,
  extensionsDir = "",
  onRefresh,
  onSkillRead,
  onSkillDelete,
  onSkillAdd,
  externalSkills = EMPTY_EXTERNAL,
  onExternalSkillAdd,
  onExternalSkillDelete,
}: SkillsPacksPaneProps) {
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
