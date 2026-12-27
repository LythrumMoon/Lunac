/**
 * 待发送队列卡片（切片 3）。
 *
 * 当前会话正在流式输出时，用户敲下的消息不会打断回答，而是排进这里：
 * 顶栏显示数量与「当前回答完成后自动发送」副文，每行一条消息，右侧三枚
 * 极简线性 SVG 按钮（立即发送 / 编辑 / 删除）。队列为空时整块不渲染。
 */

import type { InputAttachment } from "./ChatInputCard";

/** 一条排队的消息：文本 + 附件快照 + 入队时间。 */
export interface QueuedMessage {
  id: string;
  text: string;
  attachments: InputAttachment[];
  createdAt: number;
}

export interface QueuedMessagesBarProps {
  items: readonly QueuedMessage[];
  /** 中止当前回答并立刻发送该条。 */
  onSendNow: (id: string) => void;
  /** 把该条移出队列并回填到输入框。 */
  onEdit: (id: string) => void;
  /** 从队列移除该条。 */
  onDelete: (id: string) => void;
}

/** 附件里第一张带 data URL 的图片，用作紧凑缩略图。 */
function firstImageSrc(attachments: readonly InputAttachment[]): string | undefined {
  return attachments.find((item) => item.src)?.src;
}

/** 单行预览：压缩空白，空文本给一句占位（只有附件的情况）。 */
function previewText(text: string): string {
  const flat = text.replace(/\s+/g, " ").trim();
  return flat.length > 0 ? flat : "仅附件";
}

export function QueuedMessagesBar({
  items,
  onSendNow,
  onEdit,
  onDelete,
}: QueuedMessagesBarProps) {
  if (items.length === 0) {
    return null;
  }
  return (
    <section
      className="lunac-queued-bar"
      aria-label="待发送队列"
      data-testid="queued-messages-bar"
    >
      <header className="lunac-queued-bar__head">
        <span className="lunac-queued-bar__title">待发送队列</span>
        <span className="lunac-queued-bar__count" data-testid="queued-messages-count">
          {items.length}
        </span>
        <span className="lunac-queued-bar__hint">当前回答完成后自动发送</span>
      </header>
      <ul className="lunac-queued-bar__list">
        {items.map((item) => {
          const thumb = firstImageSrc(item.attachments);
          const preview = previewText(item.text);
          return (
            <li className="lunac-queued-bar__row" key={item.id} data-testid="queued-message-row">
              {item.attachments.length > 0 ? (
                <span className="lunac-queued-bar__attach" title={`${item.attachments.length} 个附件`}>
                  {thumb ? (
                    <img className="lunac-queued-bar__thumb" src={thumb} alt="" />
                  ) : null}
                  <span className="lunac-queued-bar__attach-count">
                    {item.attachments.length}
                  </span>
                </span>
              ) : null}
              <span className="lunac-queued-bar__text" title={preview}>
                {preview}
              </span>
              <span className="lunac-queued-bar__actions">
                <button
                  type="button"
                  className="lunac-queued-bar__action"
                  aria-label="立即发送"
                  title="立即发送"
                  data-testid="queued-message-send-now"
                  onClick={() => onSendNow(item.id)}
                >
                  <svg
                    width="13"
                    height="13"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.8"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    aria-hidden="true"
                  >
                    <path d="M4 12h15" />
                    <path d="M13 6l6 6-6 6" />
                  </svg>
                </button>
                <button
                  type="button"
                  className="lunac-queued-bar__action"
                  aria-label="编辑"
                  title="编辑"
                  data-testid="queued-message-edit"
                  onClick={() => onEdit(item.id)}
                >
                  <svg
                    width="13"
                    height="13"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.8"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    aria-hidden="true"
                  >
                    <path d="M4 20h4l10-10-4-4L4 16z" />
                    <path d="M13.5 5.5l4 4" />
                  </svg>
                </button>
                <button
                  type="button"
                  className="lunac-queued-bar__action lunac-queued-bar__action--danger"
                  aria-label="删除"
                  title="删除"
                  data-testid="queued-message-delete"
                  onClick={() => onDelete(item.id)}
                >
                  <svg
                    width="13"
                    height="13"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.8"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    aria-hidden="true"
                  >
                    <path d="M5 7h14" />
                    <path d="M9 7V5h6v2" />
                    <path d="M6.5 7l1 13h9l1-13" />
                  </svg>
                </button>
              </span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
