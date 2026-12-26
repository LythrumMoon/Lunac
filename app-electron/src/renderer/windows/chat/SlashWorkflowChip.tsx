/**
 * Reusable `/命令` workflow palette popover in the chat composer toolbar.
 * Lets the user trigger built-in or custom `/命令` workflows and one-click
 * cross-plugin ecosystem actions, or save the current prompt as a new `/命令`.
 */

import { useState } from "react";
import {
  allSlashWorkflows,
  runEcosystemWorkflowAction,
  saveCustomSlashWorkflow,
  type SlashWorkflow,
} from "./slashWorkflows";

export interface SlashWorkflowChipProps {
  currentText: string;
  onApply: (template: string) => void;
}

export function SlashWorkflowChip({ currentText, onApply }: SlashWorkflowChipProps) {
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<SlashWorkflow[]>(() => allSlashWorkflows());
  const [notice, setNotice] = useState("");

  const pick = async (wf: SlashWorkflow) => {
    setOpen(false);
    if (wf.ecosystem) {
      const ok = await runEcosystemWorkflowAction(wf.ecosystem);
      setNotice(ok ? `已执行 ${wf.command}` : `${wf.command} 需先启动守护进程`);
      window.setTimeout(() => setNotice(""), 2200);
      return;
    }
    onApply(wf.template);
  };

  const saveCurrent = () => {
    const trimmed = currentText.trim();
    if (!trimmed) return;
    const name = `/自定义${items.filter((i) => i.custom).length + 1}`;
    saveCustomSlashWorkflow({
      command: name,
      label: name,
      description: trimmed.slice(0, 32),
      template: trimmed,
    });
    setItems(allSlashWorkflows());
    setNotice(`已沉淀为 ${name}`);
    window.setTimeout(() => setNotice(""), 2200);
  };

  return (
    <span className="lunac-wf-wrap">
      <button
        type="button"
        className="lunac-desktop-chips__btn"
        aria-expanded={open}
        title="可复用个人工作流与跨插件 /命令"
        onClick={() => {
          setItems(allSlashWorkflows());
          setOpen((v) => !v);
        }}
      >
        <svg
          width="12"
          height="12"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M7 20l10-16" />
        </svg>
        <span>/命令</span>
      </button>
      {open ? (
        <div className="lunac-wf-menu" role="menu" aria-label="个人工作流命令">
          <div className="lunac-wf-menu__head">
            <span>个人工作流 · 跨插件指令</span>
            {currentText.trim() ? (
              <button
                type="button"
                className="lunac-wf-menu__save"
                onClick={saveCurrent}
              >
                存为 /命令
              </button>
            ) : null}
          </div>
          {items.map((wf) => (
            <button
              key={wf.id}
              type="button"
              role="menuitem"
              className="lunac-wf-menu__item"
              onClick={() => void pick(wf)}
            >
              <span className="lunac-wf-menu__cmd">{wf.command}</span>
              <span className="lunac-wf-menu__desc">{wf.description}</span>
            </button>
          ))}
        </div>
      ) : null}
      {notice ? (
        <span className="lunac-desktop-chips__notice" role="status">
          {notice}
        </span>
      ) : null}
    </span>
  );
}
