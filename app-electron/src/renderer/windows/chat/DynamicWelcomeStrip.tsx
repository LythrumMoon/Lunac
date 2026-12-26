/**
 * Dynamic Desktop Welcome Workbench & Low-Power Proactive Digest Card.
 *
 * Queries `GET /api/ecosystem/digest` once when the empty chat welcome screen
 * mounts (zero background polling) and builds live contextual suggestion cards
 * from recent downloads, active workspace, and daily digest.
 *
 * Strictly linear SVG icons, zero Emoji.
 */

import { useEffect, useState } from "react";

export interface DynamicWelcomeCard {
  id: string;
  tag: string;
  title: string;
  prompt: string;
}

export interface DynamicWelcomeStripProps {
  workspaceName?: string;
  onSelectPrompt: (prompt: string) => void;
}

export function DynamicWelcomeStrip({
  workspaceName,
  onSelectPrompt,
}: DynamicWelcomeStripProps) {
  const [cards, setCards] = useState<DynamicWelcomeCard[]>([]);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      const next: DynamicWelcomeCard[] = [];
      try {
        const handshake = await window.lunac?.getDaemon?.();
        if (handshake?.port) {
          const res = await fetch(`http://127.0.0.1:${handshake.port}/api/ecosystem/digest`, {
            headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
          });
          if (res.ok) {
            const data = (await res.json()) as {
              recentDownloads?: Array<{ filename?: string; savePath?: string }>;
            };
            const latest = data.recentDownloads?.[0];
            if (latest?.filename) {
              next.push({
                id: "dl-latest",
                tag: "最近下载",
                title: `速读 ${latest.filename}`,
                prompt: `请速读并总结刚下载的文件：${latest.savePath || latest.filename}`,
              });
            }
          }
        }
      } catch {
        // Ignore offline daemon in unit tests.
      }
      if (workspaceName) {
        next.push({
          id: "ws-continue",
          tag: "当前项目",
          title: `继续推进 ${workspaceName}`,
          prompt: `请检查当前工作区 ${workspaceName} 的最新状态与未提交改动，并给出下一步建议。`,
        });
      }
      next.push({
        id: "daily-digest",
        tag: "每日简报",
        title: "生成今日工作台简报",
        prompt: "请汇总我当前工作区进度、最近下载与待办事项，生成一张极简今日工作台简报。",
      });
      if (!cancelled) setCards(next);
    })();
    return () => {
      cancelled = true;
    };
  }, [workspaceName]);

  if (cards.length === 0) return null;

  return (
    <div className="lunac-welcome-digest" data-testid="dynamic-welcome-digest">
      {cards.map((card) => (
        <button
          key={card.id}
          type="button"
          className="lunac-welcome-digest__card"
          onClick={() => onSelectPrompt(card.prompt)}
        >
          <span className="lunac-welcome-digest__tag">{card.tag}</span>
          <span className="lunac-welcome-digest__title">{card.title}</span>
        </button>
      ))}
    </div>
  );
}
