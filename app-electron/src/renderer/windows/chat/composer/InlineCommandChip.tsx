/**
 * 正文内联斜杠指令胶囊：与引用胶囊同行混排的 `[[cmd]]/help[[/cmd]]`。
 */

import { CommandChipIcon } from "../slashCommandChips";

export interface InlineCommandChipProps {
  command: string;
  onDelete?: () => void;
}

export function InlineCommandChip({ command, onDelete }: InlineCommandChipProps) {
  return (
    <span
      className="lunac-inline-cmd"
      data-inline-cmd="true"
      data-cmd-name={command}
      contentEditable={false}
      suppressContentEditableWarning
    >
      <span
        className="lunac-inline-cmd__capsule"
        data-testid="inline-cmd-capsule"
        title={command}
      >
        <CommandChipIcon name={command} className="lunac-inline-cmd__icon" />
        <span className="lunac-inline-cmd__text">{command}</span>
      </span>
      {onDelete ? (
        <button
          type="button"
          className="lunac-inline-cmd__close"
          data-testid="inline-cmd-close"
          aria-label={`移除命令 ${command}`}
          onClick={onDelete}
        >
          ×
        </button>
      ) : null}
    </span>
  );
}
