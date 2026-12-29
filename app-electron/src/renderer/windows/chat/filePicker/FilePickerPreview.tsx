/**
 * Right-hand preview pane: folder summary, image thumbnail, text snippet or a
 * generic file card, plus size / modified metadata.
 */

import { FileIcon, FolderIcon } from "./icons";
import { TEXT_PREVIEW_LIMIT } from "./constants";
import { formatSize, formatTime } from "./pathUtils";
import type { PreviewState } from "./preview";
import type { FilePickerEntry } from "./types";

export interface FilePickerPreviewProps {
  entry: FilePickerEntry | null;
  preview: PreviewState;
}

export function FilePickerPreview({ entry, preview }: FilePickerPreviewProps) {
  return (
    <div className="lunac-file-picker__preview" aria-label="预览">
      {!entry ? (
        <div className="lunac-file-picker__preview-empty">选择文件或文件夹以预览</div>
      ) : entry.isDir ? (
        <div className="lunac-file-picker__preview-body">
          <span className="lunac-file-picker__preview-icon">
            <FolderIcon size={38} />
          </span>
          <span className="lunac-file-picker__preview-name">{entry.name}</span>
          <span className="lunac-file-picker__preview-meta">{entry.path}</span>
          <span className="lunac-file-picker__preview-meta">
            {formatTime(entry.modified) || "修改时间未知"}
          </span>
        </div>
      ) : (
        <div className="lunac-file-picker__preview-body">
          {preview.status === "loading" ? (
            <span className="lunac-file-picker__preview-meta">正在加载预览...</span>
          ) : preview.status === "ready" && preview.kind === "image" ? (
            <img
              className="lunac-file-picker__thumb"
              alt={entry.name}
              src={preview.content}
            />
          ) : preview.status === "ready" && preview.kind === "text" ? (
            <pre className="lunac-file-picker__snippet">
              {preview.content.slice(0, TEXT_PREVIEW_LIMIT)}
            </pre>
          ) : (
            <span className="lunac-file-picker__preview-icon">
              <FileIcon size={36} />
            </span>
          )}
          <span className="lunac-file-picker__preview-name">{entry.name}</span>
          <span className="lunac-file-picker__preview-meta">
            {formatSize(entry.size) || "大小未知"}
          </span>
          <span className="lunac-file-picker__preview-meta">
            {formatTime(entry.modified) || "修改时间未知"}
          </span>
          <span className="lunac-file-picker__preview-path">{entry.path}</span>
        </div>
      )}
    </div>
  );
}
