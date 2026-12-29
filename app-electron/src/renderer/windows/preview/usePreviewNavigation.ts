/**
 * Preview workspace navigation: typed chat-card targets, out-of-workspace path
 * prompts, the `额外` category and the workspace file search index.
 */

import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from "react";

import { daemonGetJson } from "../../api/daemonBridge";
import type { ChangeReviewFile } from "../../components/UniversalSearch";
import {
  isPathInsideWorkspace,
  type CardTarget,
  type CardTargetType,
} from "../chat/ChatStream";
import {
  collectWorkspaceFiles,
  rankWorkspaceFiles,
  type WorkspaceFileEntry,
} from "./WorkspacePathBar";
import {
  type WorkspaceDirectoryEntry,
  type WorkspaceProject,
  type WorkspaceTreeView,
} from "./WorkspaceTree";
import { postDaemon } from "./previewBridge";
import {
  qualifiesAsWorkspaceRelative,
  resolveWorkspaceRelativePath,
} from "./previewModel";

/** Everything the navigation hook needs from the workspace state. */
export interface PreviewNavigationContext {
  loadDirectory?: (path: string) => Promise<WorkspaceDirectoryEntry[]>;
  workspaceFilesRef: MutableRefObject<{
    root: string;
    token: number;
    files: WorkspaceFileEntry[];
  } | null>;
  workspaceRoot: string;
  treeReloadToken: number;
  projects: WorkspaceProject[];
  searchHunks?: readonly ChangeReviewFile[];
  navigationTarget?: (CardTarget & { nonce?: number }) | null;
  externalMountRequest?: { path: string; nonce: number } | null;
  onOpenDiff?: (path: string, line?: number) => void;
  openFile: (path: string, title?: string) => void;
  openUrlTab: (url: string) => void;
  setSidebarVisible: Dispatch<SetStateAction<boolean>>;
}

export function usePreviewNavigation(context: PreviewNavigationContext) {
  const {
    loadDirectory,
    workspaceFilesRef,
    workspaceRoot,
    treeReloadToken,
    projects,
    searchHunks,
    navigationTarget,
    externalMountRequest,
    onOpenDiff,
    openFile,
    openUrlTab,
    setSidebarVisible,
  } = context;

  /** Wave 5.3: mounted out-of-workspace paths (`额外` is hidden while empty). */
  const [externalItems, setExternalItems] = useState<string[]>([]);
  const [externalPrompt, setExternalPrompt] = useState<
    { target: string; type: CardTargetType; line?: number } | null
  >(null);
  /** `command` targets: a read-only inspector instead of opening a fake tab. */
  const [commandInspector, setCommandInspector] = useState<string | null>(null);
  const [treeFocus, setTreeFocus] = useState<{ path: string; nonce: number }>({
    path: "",
    nonce: 0,
  });
  const [treeViewRequest, setTreeViewRequest] = useState<
    { view: WorkspaceTreeView; nonce: number } | null
  >(null);
  const navigationNonceRef = useRef(0);
  const treeRequestRef = useRef(0);

  /**
   * 工作区文件检索：供预览路径栏的下拉框使用。
   *
   * `loadDirectory` 由宿主注入（daemon `/api/core/fs/list`）；没有注入时退回
   * 直接调同一个路由。扫描结果对整个会话做惰性缓存，只有树刷新（新建/删除
   * 文件）后才重扫，键入关键词只走内存里的排序。
   */
  const listWorkspaceDirectory = useCallback(
    async (directory: string): Promise<WorkspaceDirectoryEntry[]> => {
      if (loadDirectory) {
        return loadDirectory(directory);
      }
      const raw = await daemonGetJson<{
        ok?: boolean;
        entries?: Array<{ name?: string; path?: string; isDir?: boolean; size?: number }>;
      }>(`/api/core/fs/list?path=${encodeURIComponent(directory)}`);
      return (raw?.entries ?? [])
        .filter((entry) => typeof entry.path === "string")
        .map((entry) => ({
          name: entry.name ?? (entry.path as string),
          path: entry.path as string,
          isDir: Boolean(entry.isDir),
          size: typeof entry.size === "number" ? entry.size : undefined,
        }));
    },
    [loadDirectory],
  );

  const searchWorkspaceFiles = useCallback(
    async (query: string): Promise<WorkspaceFileEntry[]> => {
      const root = workspaceRoot;
      if (!root) {
        return [];
      }
      const cached = workspaceFilesRef.current;
      if (!cached || cached.root !== root || cached.token !== treeReloadToken) {
        const files = await collectWorkspaceFiles(root, listWorkspaceDirectory);
        workspaceFilesRef.current = { root, token: treeReloadToken, files };
        return rankWorkspaceFiles(files, query, root);
      }
      return rankWorkspaceFiles(cached.files, query, root);
    },
    [workspaceRoot, treeReloadToken, listWorkspaceDirectory],
  );

  /**
   * Legacy sessions stored a bare file name (`petWindow.ts`) in `modifiedFiles`,
   * which can never be read on its own. When the direct read fails, match the
   * name against every path the workspace already knows — session files, the
   * loaded directory listing and the open tabs — and hand back the real one.
   */
  const resolveBareFileName = useCallback(
    async (bare: string): Promise<string | null> => {
      const name = bare.trim().replace(/\\/g, "/").split("/").pop() ?? "";
      if (!name || name.includes("/")) {
        return null;
      }
      const wanted = name.toLowerCase();
      const sameName = (candidate: string) =>
        (candidate.replace(/\\/g, "/").split("/").pop() ?? "").toLowerCase() === wanted;
      const known: string[] = [];
      for (const project of projects) {
        for (const session of project.sessions) {
          for (const file of session.files) {
            known.push(file.path);
          }
        }
      }
      // change_review rows always carry the real path; they are the sharpest
      // source for a bare name like `petWindow.ts`.
      for (const hunk of searchHunks ?? []) {
        known.push(hunk.path);
      }
      const hit = known.find(sameName);
      if (hit) {
        return hit;
      }
      // Nothing in the session list: walk the workspace root one level deep.
      if (loadDirectory && workspaceRoot) {
        try {
          const entries = await loadDirectory(workspaceRoot);
          const direct = entries.find((entry) => !entry.isDir && sameName(entry.path));
          if (direct) {
            return direct.path;
          }
        } catch {
          // A missing / unreadable root simply means no fallback is available.
        }
      }
      return null;
    },
    [projects, loadDirectory, workspaceRoot, searchHunks],
  );

  /**
   * Routes one typed card target. Directories stay inside the tree (expanded +
   * highlighted); files/symbols open a tab at the requested line; commands open
   * the terminal inspector; URLs open their preview tab.
   */
  const resolveNavigationPath = (raw: string): string => {
    const value = (raw ?? "").trim();
    if (!value || !workspaceRoot) {
      return value;
    }
    if (!qualifiesAsWorkspaceRelative(value, workspaceRoot)) {
      return value;
    }
    return resolveWorkspaceRelativePath(value, workspaceRoot);
  };

  const openNavigationTarget = (target: CardTarget) => {
    // P1.1: a URL is never a workspace path — resolving it against the root
    // would turn `https://…` into `<root>\https:\…`. Hand it straight on.
    if (target.type === "url") {
      const address = (target.target ?? "").trim();
      if (address) {
        openUrlTab(address);
      }
      return;
    }
    const value = resolveNavigationPath(target.target);
    if (!value) {
      return;
    }
    if (target.type === "directory") {
      setSidebarVisible(true);
      // The tree switches itself to `全部文件` for a directory target, so the
      // floating drawer's category pill has to be told to follow.
      treeRequestRef.current += 1;
      setTreeViewRequest({ view: "all", nonce: treeRequestRef.current });
      setTreeFocus((current) => ({ path: value, nonce: current.nonce + 1 }));
      return;
    }
    if (target.type === "command") {
      setCommandInspector(value);
      return;
    }
    openFile(value);
    if (target.line !== undefined) {
      onOpenDiff?.(value, target.line);
    }
  };

  const navigationNonce = navigationTarget?.nonce;
  useEffect(() => {
    if (!navigationTarget) {
      return;
    }
    // A URL never goes through workspace-path resolution (see openNavigationTarget).
    const value =
      navigationTarget.type === "url"
        ? (navigationTarget.target ?? "").trim()
        : resolveNavigationPath(navigationTarget.target);
    if (!value) {
      return;
    }
    // A missing nonce still fires once for the initial prop.
    const nonce = navigationTarget.nonce ?? navigationNonceRef.current + 1;
    if (nonce <= navigationNonceRef.current) {
      return;
    }
    navigationNonceRef.current = nonce;
    const outside =
      (navigationTarget.type === "file" || navigationTarget.type === "directory") &&
      Boolean(workspaceRoot) &&
      !isPathInsideWorkspace(value, workspaceRoot);
    if (outside) {
      setExternalPrompt({
        target: value,
        type: navigationTarget.type,
        line: navigationTarget.line,
      });
      return;
    }
    openNavigationTarget(navigationTarget);
    // The nonce is the request identity; the handlers are re-created per render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [navigationNonce]);

  useEffect(() => {
    if (!externalPrompt && commandInspector === null) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setExternalPrompt(null);
        setCommandInspector(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [externalPrompt, commandInspector]);

  const mountExternalItem = (path: string) => {
    const value = path.trim();
    if (!value) {
      return;
    }
    setExternalItems((current) => {
      const key = value.replace(/\\/g, "/").toLowerCase();
      if (current.some((item) => item.replace(/\\/g, "/").toLowerCase() === key)) {
        return current;
      }
      return [...current, value];
    });
    setSidebarVisible(true);
    treeRequestRef.current += 1;
    setTreeViewRequest({ view: "external", nonce: treeRequestRef.current });
  };

  /**
   * 宿主把路径挂进 `额外` 分类（`nonce` 去重）：挂载后自动切到 `external`
   * 视图，树侧再按新挂载项自动展开目录。
   */
  const externalMountRef = useRef(0);
  useEffect(() => {
    const nonce = externalMountRequest?.nonce ?? 0;
    if (!externalMountRequest || nonce <= externalMountRef.current) {
      return;
    }
    const target = externalMountRequest.path.trim();
    if (!target) {
      return;
    }
    externalMountRef.current = nonce;
    mountExternalItem(target);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [externalMountRequest?.nonce, externalMountRequest?.path]);

  /** `直接打开`: leave the workspace tree untouched and open the path standalone. */
  const openExternalDirect = () => {
    const pending = externalPrompt;
    setExternalPrompt(null);
    if (!pending) {
      return;
    }
    if (pending.type === "directory") {
      void postDaemon("/api/core/fs/reveal", { path: pending.target }).catch(() => {});
      return;
    }
    openFile(pending.target);
    if (pending.line !== undefined) {
      onOpenDiff?.(pending.target, pending.line);
    }
  };

  /** `挂载到额外分类`: mount the path and focus the hidden-from-empty tab. */
  const mountExternalPrompt = () => {
    const pending = externalPrompt;
    if (!pending) {
      return;
    }
    setExternalPrompt(null);
    mountExternalItem(pending.target);
  };

  return {
    externalItems,
    setExternalItems,
    externalPrompt,
    setExternalPrompt,
    commandInspector,
    setCommandInspector,
    treeFocus,
    setTreeFocus,
    treeViewRequest,
    setTreeViewRequest,
    searchWorkspaceFiles,
    resolveBareFileName,
    openExternalDirect,
    mountExternalPrompt,
  };
}
