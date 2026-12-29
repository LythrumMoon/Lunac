/**
 * Preview workspace overlays: the inline 新建文件 bar and the two in-app
 * dialogs (out-of-workspace path prompt, command inspector). Never a native
 * `confirm()` / `prompt()`.
 */

import type { Dispatch, ReactNode, SetStateAction } from "react";

import type { CardTargetType } from "../chat/ChatStream";

export interface PreviewNewFileBarProps {
  newFilePrompt: { parent: string } | null;
  newFileName: string;
  setNewFilePrompt: Dispatch<SetStateAction<{ parent: string } | null>>;
  setNewFileName: Dispatch<SetStateAction<string>>;
  createWorkspaceFile: (base: string, rawName: string) => void;
}

export function PreviewNewFileBar({
  newFilePrompt,
  newFileName,
  setNewFilePrompt,
  setNewFileName,
  createWorkspaceFile,
}: PreviewNewFileBarProps): ReactNode {
  if (!newFilePrompt) {
    return null;
  }
  return (
    <form
      className="lunac-preview-newfile"
      data-testid="preview-new-file-bar"
      onSubmit={(event) => {
        event.preventDefault();
        const base = newFilePrompt.parent;
        const name = newFileName;
        setNewFilePrompt(null);
        setNewFileName("");
        createWorkspaceFile(base, name);
      }}
    >
      <span className="lunac-preview-newfile__label">新建文件</span>
      <input
        className="lunac-preview-newfile__input"
        data-testid="preview-new-file-input"
        type="text"
        value={newFileName}
        autoFocus
        spellCheck={false}
        autoComplete="off"
        placeholder="文件名（回车确认，Esc 取消）"
        aria-label="新文件名"
        onChange={(event) => setNewFileName(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            setNewFilePrompt(null);
            setNewFileName("");
          }
        }}
      />
      <span className="lunac-preview-newfile__hint" aria-hidden="true">
        回车确认 · Esc 取消
      </span>
      <button
        type="submit"
        className="lunac-preview-newfile__button"
        data-testid="preview-new-file-confirm"
      >
        创建
      </button>
      <button
        type="button"
        className="lunac-preview-newfile__button"
        data-testid="preview-new-file-cancel"
        onClick={() => {
          setNewFilePrompt(null);
          setNewFileName("");
        }}
      >
        取消
      </button>
    </form>
  );
}

export interface PreviewModalsProps {
  externalPrompt: { target: string; type: CardTargetType; line?: number } | null;
  openExternalDirect: () => void;
  mountExternalPrompt: () => void;
  commandInspector: string | null;
  setCommandInspector: Dispatch<SetStateAction<string | null>>;
}

export function PreviewModals({
  externalPrompt,
  openExternalDirect,
  mountExternalPrompt,
  commandInspector,
  setCommandInspector,
}: PreviewModalsProps): ReactNode {
  return (
    <>
      {externalPrompt ? (
        <div
          className="lunac-preview-modal"
          data-testid="external-path-modal"
          role="dialog"
          aria-modal="true"
          aria-label="工作区外路径"
        >
          <div className="lunac-preview-modal__panel">
            <div className="lunac-preview-modal__title">该路径不在当前工作区内</div>
            <div className="lunac-preview-modal__path" title={externalPrompt.target}>
              {externalPrompt.target}
            </div>
            <div className="lunac-preview-modal__hint">
              选择直接打开，或挂载到「额外」分类以便稍后回到这里。
            </div>
            <div className="lunac-preview-modal__actions">
              <button
                type="button"
                className="lunac-preview-modal__action"
                data-testid="external-path-direct"
                onClick={openExternalDirect}
              >
                直接打开
              </button>
              <button
                type="button"
                className="lunac-preview-modal__action"
                data-primary="true"
                data-testid="external-path-mount"
                onClick={mountExternalPrompt}
              >
                挂载到「额外」分类
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {commandInspector ? (
        <div
          className="lunac-preview-modal"
          data-testid="command-inspector"
          role="dialog"
          aria-modal="true"
          aria-label="命令详情"
        >
          <div className="lunac-preview-modal__panel">
            <div className="lunac-preview-modal__title">命令</div>
            <pre className="lunac-preview-modal__code">{commandInspector}</pre>
            <div className="lunac-preview-modal__actions">
              <button
                type="button"
                className="lunac-preview-modal__action"
                onClick={() => setCommandInspector(null)}
              >
                关闭
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </>
  );
}
