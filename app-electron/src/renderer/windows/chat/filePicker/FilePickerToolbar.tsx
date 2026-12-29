/**
 * Toolbar row: back/forward/refresh, the editable path bar with its candidate
 * panel (arrows + Enter pick a candidate) and the icon-only go button plus the
 * narrow search box.
 */

import {
  ArrowLeftIcon,
  ArrowRightIcon,
  ChevronDownIcon,
  DriveIcon,
  FolderIcon,
  GoIcon,
  RefreshIcon,
  SearchIcon,
} from "./icons";
import { normalizeDisplayPath } from "./pathUtils";
import type { PathCandidate } from "./types";

export interface FilePickerToolbarProps {
  historyLength: number;
  onBack: () => void;
  onReload: () => void;
  pathBarRef: React.RefObject<HTMLFormElement | null>;
  address: string;
  setAddress: (value: string) => void;
  navigate: (next: string) => void;
  pathOpen: boolean;
  setPathOpen: React.Dispatch<React.SetStateAction<boolean>>;
  setPathIndex: React.Dispatch<React.SetStateAction<number>>;
  candidates: readonly PathCandidate[];
  activeCandidateIndex: number;
  jumpToPath: (target: string) => void;
  query: string;
  setQuery: (value: string) => void;
}

export function FilePickerToolbar({
  historyLength,
  onBack,
  onReload,
  pathBarRef,
  address,
  setAddress,
  navigate,
  pathOpen,
  setPathOpen,
  setPathIndex,
  candidates,
  activeCandidateIndex,
  jumpToPath,
  query,
  setQuery,
}: FilePickerToolbarProps) {
  return (
    <div className="lunac-file-picker__toolbar">
      <button
        type="button"
        className="lunac-file-picker__navbtn"
        aria-label="后退"
        disabled={historyLength === 0}
        onClick={onBack}
      >
        <ArrowLeftIcon />
      </button>
      <button type="button" className="lunac-file-picker__navbtn" aria-label="前进" disabled>
        <ArrowRightIcon />
      </button>
      <button
        type="button"
        className="lunac-file-picker__navbtn"
        aria-label="刷新"
        onClick={onReload}
      >
        <RefreshIcon />
      </button>
      <form
        className="lunac-file-picker__address lunac-file-picker__pathbar"
        ref={pathBarRef}
        onSubmit={(event) => {
          event.preventDefault();
          setPathOpen(false);
          navigate(address);
        }}
      >
        <input
          value={address}
          aria-label="路径"
          spellCheck={false}
          onFocus={() => {
            setPathOpen(true);
            setPathIndex(-1);
          }}
          onChange={(event) => {
            setAddress(normalizeDisplayPath(event.target.value));
            setPathOpen(true);
            setPathIndex(-1);
          }}
          onKeyDown={(event) => {
            if (event.key === "ArrowDown" || event.key === "ArrowUp") {
              if (!pathOpen) {
                setPathOpen(true);
                setPathIndex(0);
                return;
              }
              event.preventDefault();
              const total = candidates.length;
              if (total === 0) {
                return;
              }
              const delta = event.key === "ArrowDown" ? 1 : -1;
              setPathIndex((current) =>
                current < 0 ? (delta > 0 ? 0 : total - 1) : (current + delta + total) % total,
              );
              return;
            }
            if (
              event.key === "Enter" &&
              pathOpen &&
              activeCandidateIndex >= 0 &&
              candidates.length > 0
            ) {
              event.preventDefault();
              const pick = candidates[activeCandidateIndex];
              if (pick) {
                jumpToPath(pick.path);
              }
            }
          }}
        />
        <button
          type="button"
          className="lunac-file-picker__patharrow"
          aria-label="路径候选"
          aria-haspopup="listbox"
          aria-expanded={pathOpen}
          title="最近与常用路径"
          onClick={() => {
            setPathOpen((current) => !current);
            setPathIndex(0);
          }}
        >
          <ChevronDownIcon />
        </button>
        <button
          type="submit"
          className="lunac-file-picker__gobtn"
          aria-label="前往"
          title="前往"
        >
          <GoIcon />
        </button>
        {pathOpen && candidates.length > 0 ? (
          <div className="lunac-file-picker__pathmenu" role="listbox" aria-label="路径候选">
            {candidates.map((item, index) => (
              <button
                key={`${item.kind}:${item.path}`}
                type="button"
                role="option"
                aria-selected={index === activeCandidateIndex}
                className="lunac-file-picker__pathitem"
                data-active={index === activeCandidateIndex ? "true" : "false"}
                title={item.path}
                onMouseEnter={() => setPathIndex(index)}
                onClick={() => jumpToPath(item.path)}
              >
                <span className="lunac-file-picker__pathitemicon">
                  {item.kind === "drive" ? <DriveIcon size={13} /> : <FolderIcon size={13} />}
                </span>
                <span className="lunac-file-picker__pathitemlabel">{item.label}</span>
                <span className="lunac-file-picker__pathitempath">{item.path}</span>
              </button>
            ))}
          </div>
        ) : null}
      </form>
      <div className="lunac-file-picker__searchbar">
        <span className="lunac-file-picker__searchicon">
          <SearchIcon />
        </span>
        <input
          type="search"
          value={query}
          placeholder="搜索当前目录..."
          aria-label="筛选文件"
          onChange={(event) => setQuery(event.target.value)}
        />
      </div>
    </div>
  );
}
