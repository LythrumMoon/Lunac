/**
 * 正文上方的引用 / 指令 / 斜杠胶囊栏。
 */

import { CommandChipIcon, SlashChipRow, type SlashCommandToken } from "../slashCommandChips";
import { CloseGlyph } from "./fileGlyphs";
import { quoteChipLabel, quoteRoleLabel } from "./outgoing";
import type { CommandChip, QuoteChip } from "./types";

export interface ComposerChipsProps {
  quotes: readonly QuoteChip[];
  commands: readonly CommandChip[];
  /** 兼容旧调用方；ChatInputCard 已把斜杠指令内置成正文胶囊，不再传值。 */
  valueCommands?: readonly SlashCommandToken[];
  value: string;
  onChange: (value: string) => void;
  onRemoveQuote?: (id: string) => void;
  onRemoveCommand?: (id: string) => void;
  onJumpToQuote?: (excerpt: string) => void;
}

export function ComposerChips({
  quotes,
  commands,
  valueCommands = [],
  value,
  onChange,
  onRemoveQuote,
  onRemoveCommand,
  onJumpToQuote,
}: ComposerChipsProps) {
  return (
      quotes.length > 0 || commands.length > 0 || valueCommands.length > 0 ? (
        <div className="lunac-input-card__chips" data-testid="composer-chips" aria-label="已附加内容">
          {quotes.map((quote) => (
            <span
              key={quote.id}
              className="lunac-composer-chip lunac-composer-chip--quote"
              data-testid="composer-quote-chip"
              data-turn-index={quote.turnIndex}
              title={`引用自第 ${quote.turnIndex} 轮：${quote.excerpt}`}
              role={onJumpToQuote ? "button" : undefined}
              tabIndex={onJumpToQuote ? 0 : undefined}
              onClick={onJumpToQuote ? () => onJumpToQuote(quote.excerpt) : undefined}
              onKeyDown={
                onJumpToQuote
                  ? (event) => {
                      if (event.key === "Enter" || event.key === " ") {
                        event.preventDefault();
                        onJumpToQuote(quote.excerpt);
                      }
                    }
                  : undefined
              }
            >
              <svg
                className="lunac-composer-chip__icon"
                width="11"
                height="11"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M9 7H6a2 2 0 0 0-2 2v3a2 2 0 0 0 2 2h1v2a2 2 0 0 1-2 2" />
                <path d="M19 7h-3a2 2 0 0 0-2 2v3a2 2 0 0 0 2 2h1v2a2 2 0 0 1-2 2" />
              </svg>
              <span className="lunac-composer-chip__text">{quoteChipLabel(quote.excerpt)}</span>
              <span className="lunac-composer-chip__meta">
                第 {quote.turnIndex} 轮 · {quoteRoleLabel(quote.role)}
              </span>
              {onRemoveQuote ? (
                <button
                  type="button"
                  className="lunac-composer-chip__remove"
                  aria-label={`移除引用 ${quoteChipLabel(quote.excerpt, 24)}`}
                  onClick={(event) => {
                    event.stopPropagation();
                    onRemoveQuote(quote.id);
                  }}
                >
                  {CloseGlyph}
                </button>
              ) : null}
            </span>
          ))}
          {commands.map((chip) => (
            <span
              key={chip.id}
              className="lunac-composer-chip lunac-composer-chip--command"
              data-testid="composer-command-chip"
            >
              <CommandChipIcon name={chip.command} />
              <span className="lunac-composer-chip__text">{chip.command}</span>
              {onRemoveCommand ? (
                <button
                  type="button"
                  className="lunac-composer-chip__remove"
                  aria-label={`移除命令 ${chip.command}`}
                  onClick={() => onRemoveCommand(chip.id)}
                >
                  {CloseGlyph}
                </button>
              ) : null}
            </span>
          ))}
          {/*
            SlashChip：选中斜杠指令后，正文里的 `/指令` 令牌在芯片栏里升级成一枚
            原子胶囊（纯线性 12×12 图标 + 指令名 + × 删除键），与引用芯片同排。
          */}
          <SlashChipRow
            tokens={valueCommands}
            onRemove={(token) =>
              onChange(`${value.slice(0, token.start)}${value.slice(token.endWithSpace)}`)
            }
          />
        </div>
      ) : null
  );
}
