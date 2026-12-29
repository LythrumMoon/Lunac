/**
 * Inline "new folder" bar shown above the listing while a name is being typed.
 */

export interface FilePickerMkdirBarProps {
  name: string;
  onNameChange: (value: string) => void;
  onConfirm: () => void;
  onCancel: () => void;
}

export function FilePickerMkdirBar({
  name,
  onNameChange,
  onConfirm,
  onCancel,
}: FilePickerMkdirBarProps) {
  return (
    <div className="lunac-file-picker__mkdir-bar" role="region" aria-label="新建文件夹">
      <input
        type="text"
        autoFocus
        className="lunac-file-picker__mkdir-input"
        value={name}
        placeholder="输入新文件夹名称…"
        onChange={(event) => onNameChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            onConfirm();
          } else if (event.key === "Escape") {
            event.preventDefault();
            onCancel();
          }
        }}
      />
      <button type="button" className="lunac-file-picker__mkdir-btn" onClick={onConfirm}>
        创建
      </button>
      <button type="button" className="lunac-file-picker__mkdir-btn" onClick={onCancel}>
        取消
      </button>
    </div>
  );
}
