/**
 * Auto-hide file paste drawer (EM-15).
 *
 * Files pasted/dropped onto the launcher appear here; the drawer must disappear
 * the moment Global Settings opens (the Flutter regression this replaces).
 */

export interface FileLike {
  name: string;
  path?: string;
}

export interface PasteDrawerProps {
  files: readonly string[];
  settingsOpen?: boolean;
  onRemove?: (index: number) => void;
  onClear?: () => void;
  onOpenFile?: (path: string) => void;
}

export function fileName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export function uniqueFilePaths(paths: readonly string[]): string[] {
  const seen = new Set<string>();
  const result: string[] = [];
  for (const path of paths) {
    const trimmed = path.trim();
    if (trimmed && !seen.has(trimmed)) {
      seen.add(trimmed);
      result.push(trimmed);
    }
  }
  return result;
}

export function filePathsFromFiles(files: readonly FileLike[]): string[] {
  return uniqueFilePaths(files.map((file) => file.path || file.name));
}

export function PasteDrawer({
  files,
  settingsOpen = false,
  onRemove,
  onClear,
  onOpenFile,
}: PasteDrawerProps) {
  // Entering Global Settings always hides the drawer, regardless of file count.
  if (settingsOpen || files.length === 0) {
    return null;
  }
  return (
    <aside className="lunac-paste-drawer" data-testid="paste-drawer" aria-label="文件附件">
      <header className="lunac-paste-drawer__head">
        <span className="lunac-paste-drawer__title">附件 {files.length}</span>
        <span className="lunac-paste-drawer__spacer" />
        <button
          type="button"
          className="lunac-paste-drawer__clear"
          aria-label="清空全部附件"
          title="清空全部附件"
          onClick={() => onClear?.()}
        >
          ×
        </button>
      </header>
      <div className="lunac-paste-drawer__list">
        {files.map((path, index) => (
          <div key={`${index}:${path}`} className="lunac-paste-drawer__file">
            <button
              type="button"
              className="lunac-paste-drawer__open"
              title={path}
              onClick={() => onOpenFile?.(path)}
            >
              <span className="lunac-paste-drawer__badge" aria-hidden="true">
                F
              </span>
              <span className="lunac-paste-drawer__name">{fileName(path)}</span>
            </button>
            <button
              type="button"
              className="lunac-paste-drawer__remove"
              aria-label={`移除附件 ${fileName(path)}`}
              onClick={() => onRemove?.(index)}
            >
              ×
            </button>
          </div>
        ))}
      </div>
    </aside>
  );
}
