/**
 * Skills & CapabilityPack pane (EM-16): install/uninstall with abi:3 and
 * mounted node/edge receipts.
 */

import { useEffect, useState } from "react";

export interface SkillEntry {
  id: string;
  name: string;
  description?: string;
  installed: boolean;
}

export interface CapabilityPackEntry {
  id: string;
  name: string;
  abi: number;
  installed: boolean;
  nodes: number;
  edges: number;
}

export interface PackReceipt {
  packId: string;
  text: string;
}

export interface SkillsPacksPaneProps {
  skills?: SkillEntry[];
  packs?: CapabilityPackEntry[];
  onSkillToggle?: (id: string, installed: boolean) => void;
  onPackInstall?: (id: string) => void;
  onPackUninstall?: (id: string) => void;
}

const EMPTY_SKILLS: SkillEntry[] = [];
const EMPTY_PACKS: CapabilityPackEntry[] = [];

export function SkillsPacksPane({
  skills = EMPTY_SKILLS,
  packs = EMPTY_PACKS,
  onSkillToggle,
  onPackInstall,
  onPackUninstall,
}: SkillsPacksPaneProps) {
  const [skillList, setSkillList] = useState(skills);
  const [packList, setPackList] = useState(packs);
  const [receipts, setReceipts] = useState<PackReceipt[]>([]);

  useEffect(() => setSkillList(skills), [skills]);
  useEffect(() => setPackList(packs), [packs]);

  const toggleSkill = (id: string) => {
    const target = skillList.find((skill) => skill.id === id);
    if (!target) {
      return;
    }
    const next = skillList.map((skill) =>
      skill.id === id ? { ...skill, installed: !skill.installed } : skill,
    );
    setSkillList(next);
    onSkillToggle?.(id, !target.installed);
  };

  const installPack = (pack: CapabilityPackEntry) => {
    const next = packList.map((entry) =>
      entry.id === pack.id ? { ...entry, installed: true } : entry,
    );
    setPackList(next);
    setReceipts((current) => [
      ...current,
      {
        packId: pack.id,
        text: `已挂载 ${pack.nodes} 节点 / ${pack.edges} 边 · abi ${pack.abi}`,
      },
    ]);
    onPackInstall?.(pack.id);
  };

  const uninstallPack = (pack: CapabilityPackEntry) => {
    const next = packList.map((entry) =>
      entry.id === pack.id ? { ...entry, installed: false } : entry,
    );
    setPackList(next);
    setReceipts((current) => [
      ...current,
      { packId: pack.id, text: `已卸载 ${pack.nodes} 节点 / ${pack.edges} 边 · abi ${pack.abi}` },
    ]);
    onPackUninstall?.(pack.id);
  };

  return (
    <section className="lunac-settings-pane" aria-label="能力与技能">
      <header className="lunac-settings-pane__head">
        <h2>能力与技能</h2>
      </header>
      <div className="lunac-settings-pane__body">
        <section className="lunac-settings-section">
          <h3>能力包</h3>
          {packList.length === 0 ? (
            <div className="lunac-settings-empty">暂无可安装能力包</div>
          ) : (
            <ul className="lunac-settings-list">
              {packList.map((pack) => (
                <li key={pack.id} className="lunac-settings-row" data-installed={pack.installed ? "true" : "false"}>
                  <div className="lunac-settings-row__main">
                    <span className="lunac-settings-row__title">
                      {pack.name}
                      <span className="lunac-settings-badge">abi: {pack.abi}</span>
                    </span>
                    <span className="lunac-settings-row__subtitle">
                      {pack.nodes} 节点 · {pack.edges} 边
                    </span>
                  </div>
                  {pack.installed ? (
                    <button
                      type="button"
                      className="lunac-settings-button lunac-settings-button--danger"
                      onClick={() => uninstallPack(pack)}
                    >
                      卸载
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="lunac-settings-button"
                      disabled={pack.abi !== 3}
                      onClick={() => installPack(pack)}
                    >
                      安装
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
          {receipts.length > 0 ? (
            <ul className="lunac-settings-receipts" data-testid="pack-receipts">
              {receipts.map((receipt, index) => (
                <li key={`${receipt.packId}:${index}`}>{receipt.text}</li>
              ))}
            </ul>
          ) : null}
        </section>

        <section className="lunac-settings-section">
          <h3>技能</h3>
          <ul className="lunac-settings-list">
            {skillList.map((skill) => (
              <li key={skill.id} className="lunac-settings-row">
                <div className="lunac-settings-row__main">
                  <span className="lunac-settings-row__title">{skill.name}</span>
                  <span className="lunac-settings-row__subtitle">{skill.description ?? ""}</span>
                </div>
                <button
                  type="button"
                  className="lunac-settings-button"
                  aria-pressed={skill.installed}
                  onClick={() => toggleSkill(skill.id)}
                >
                  {skill.installed ? "卸载" : "安装"}
                </button>
              </li>
            ))}
          </ul>
        </section>
      </div>
    </section>
  );
}
