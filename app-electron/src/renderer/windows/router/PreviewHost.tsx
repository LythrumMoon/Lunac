/**
 * `PreviewHost` — mounts the preview workspace chunk and feeds it the live
 * daemon data (workspace tree, diff hunks, subagent worktrees, terminals).
 * Lifted out of `WindowRouter.tsx` (Slice M2, lossless).
 */

import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { SubagentWorktreeItem, WorktreeMetricsSnapshot } from "../../api/daemonClient";
import type { ChangeReviewFile, ChangeReviewLine } from "../../components/UniversalSearch";
import type { CardTarget } from "../chat/ChatStream";
import type { ComputerUseDataSource, ComputerUseSession } from "../preview/ComputerUsePanel";
import type { CompactContextResult, ContextTabData } from "../preview/ContextTab";
import type {
  PreviewAutoSurface,
  PreviewSideChatBinding,
  PreviewSideChatRequest,
} from "../preview/PreviewPanel";
import type { ReviewFileEntry, ReviewTurnGroup } from "../preview/ReviewTab";
import type { WorkspaceProject } from "../preview/WorkspaceTree";
import type { WorkstationRailTab } from "../preview/WorkstationRail";
import { useDaemonConnection, WindowLoading } from "./hostShared";

/**
 * Lazy preview surface. Exported so the router can mount the bare panel on the
 * `preview` plugin route without wrapping the chunk in a second `lazy()`.
 */
export const PreviewPanel = lazy(() =>
  import("../preview/PreviewPanel").then((m) => ({ default: m.PreviewPanel })),
);
const TerminalView = lazy(() =>
  import("../preview/TerminalView").then((m) => ({ default: m.TerminalView })),
);

interface PreviewHostProps {
  modifiedFiles?: readonly string[];
  /** Bug 10: newest file touched by an AI tool; shown right after a write. */
  focusPath?: string;
  /** Active workspace root for out-of-workspace prompt decisions. */
  activeWorkspace?: string;
  /** Wave 5.3 typed card navigation (file / directory / symbol / command / url). */
  navigationTarget?: (CardTarget & { nonce: number }) | null;
  /**
   * 调用工具时自动拉出预览工作区: the surface a tool call asked for, with a
   * nonce so the same surface can be focused twice in one turn.
   */
  autoOpen?: { surface: PreviewAutoSurface; path?: string; nonce: number } | null;
  /** Absolute path of a chat attachment opened as its own tab. */
  externalPath?: string;
  externalRequestId?: number;
  /** Batch 4B：设置页「在工作区预览」广播过来的源码目录挂载请求。 */
  externalMountRequest?: { path: string; nonce: number } | null;
  projectRoot?: string;
  /**
   * Real sessions and their modified files, owned by `ChatHost`. When present
   * the `会话` tab reads these instead of the `sandboxTree()` stub.
   */
  sessionProjects?: WorkspaceProject[];
  loadDirectory?: (path: string) => Promise<Array<{ name: string; path: string; isDir: boolean }>>;
  onSelectSession?: (sessionId: string) => void;
  /** `更换工作区` in the tree header opens the workspace (directory) picker. */
  onSwitchWorkspace?: () => void;
  /** `添加文件` in the tree header opens the file picker. */
  onOpenPicker?: () => void;
  /** Side chat surfaces inside the workspace as its own tab. */
  sideChat?: PreviewSideChatBinding;
  sideChatRequest?: PreviewSideChatRequest;
  /** Snapshot shown by the 上下文 tab. */
  context?: ContextTabData;
  /** Nonce that focuses the 上下文 tab when the composer capsule is clicked. */
  contextTabRequest?: { nonce?: number };
  /** 磁吸栏请求：展开对应标签页。 */
  workstationTabRequest?: { tab: WorkstationRailTab; nonce: number } | null;
  /** 工作站内当前激活的标签页回报。 */
  onActiveTabChange?: (tab: WorkstationRailTab | null) => void;
  /** 修复 2.1-B：`Review` 卡片按钮请求聚焦 `Review` 标签页。 */
  reviewTabRequest?: { nonce?: number };
  /** F3：请求 Review 面板定位到某个文件的第一处改动（并聚焦该标签页）。 */
  reviewFocusRequest?: { path: string; line?: number; nonce?: number } | null;
  /** 修复 2.1-B：`Review` 标签页的按轮次分组修改文件。 */
  reviewGroups?: readonly ReviewTurnGroup[];
  /** 修复 2.1-B：`Review` 标签页的整会话修改文件。 */
  reviewFiles?: readonly ReviewFileEntry[];
  /** 修复 2.1-B：读取文件当前内容（后端没给 diff 时兜底）。 */
  reviewReadFile?: (path: string) => Promise<string | null>;
  /** 修复 2.1-B：点击被审阅文件时在预览区打开。 */
  onOpenReviewFile?: (path: string, line?: number) => void;
  /** Current conversation whose subagent worktrees are shown by the 并行 tab. */
  sessionId?: string;
  /** Host navigation that opens a conflict file in the preview workspace. */
  onOpenFile?: (path: string) => void;
  /** Send a structured worktree conflict bundle back to the main conversation. */
  onResolveWorktreeConflicts?: (item: SubagentWorktreeItem) => void;
  /** B5：上下文 tab 的「触发上下文压缩」。 */
  onCompactContext?: () => CompactContextResult | void | Promise<CompactContextResult | void>;
  /** B5：上下文 tab 的「裁剪大工具输出」。 */
  onTrimToolOutputs?: () => void;
}

export function PreviewHost({
  modifiedFiles = [],
  focusPath = "",
  activeWorkspace = "",
  navigationTarget = null,
  autoOpen = null,
  externalPath = "",
  externalRequestId,
  externalMountRequest = null,
  projectRoot = "",
  sessionProjects,
  loadDirectory,
  onSelectSession,
  onSwitchWorkspace,
  onOpenPicker,
  sideChat,
  sideChatRequest,
  context,
  contextTabRequest,
  workstationTabRequest,
  onActiveTabChange,
  reviewTabRequest,
  reviewFocusRequest = null,
  reviewGroups,
  reviewFiles,
  reviewReadFile,
  onOpenReviewFile,
  sessionId = "",
  onOpenFile,
  onResolveWorktreeConflicts,
  onCompactContext,
  onTrimToolOutputs,
}: PreviewHostProps) {
  const { handshake, client } = useDaemonConnection();
  const [projects, setProjects] = useState<WorkspaceProject[]>([]);
  const [hunks, setHunks] = useState<ChangeReviewFile[]>([]);
  // M9: live snapshot for the 并行 tab. Re-read on session change or 刷新.
  const [worktrees, setWorktrees] = useState<SubagentWorktreeItem[]>([]);
  const [worktreeMetrics, setWorktreeMetrics] = useState<WorktreeMetricsSnapshot | null>(null);
  const [worktreeLoading, setWorktreeLoading] = useState(false);
  const [worktreeError, setWorktreeError] = useState("");
  const [worktreeRefresh, setWorktreeRefresh] = useState(0);
  const startedTerminals = useRef(new Set<string>());
  // 会话信息（伪终端 / 管道模式）缓存：同一 tab 只 start 一次，但每次挂载都
  // 需要拿它来决定界面上要不要标注「管道模式」。
  const terminalInfo = useRef(new Map<string, { mode?: string; warning?: string }>());

  // Bug 8: the native cmd.exe PTY has to exist before the socket expects
  // frames. The daemon keeps the first session per id alive, so only the first
  // mount per tab posts `/api/terminal/start`; a dead session is replaced by the
  // Rust side when the same id starts again.
  const ensureTerminalSession = useCallback(
    async (terminalId: string) => {
      if (!client) {
        return;
      }
      if (startedTerminals.current.has(terminalId)) {
        return terminalInfo.current.get(terminalId);
      }
      startedTerminals.current.add(terminalId);
      try {
        const started = await client.postJson<{ ok?: boolean; mode?: string; warning?: string }>(
          "/api/terminal/start",
          {
          id: terminalId,
          cwd: projectRoot || undefined,
          shell: "cmd",
          },
        );
        const info = { mode: started?.mode, warning: started?.warning };
        terminalInfo.current.set(terminalId, info);
        return info;
      } catch (error) {
        // Allow a later retry instead of silently keeping a dead tab.
        startedTerminals.current.delete(terminalId);
        throw error;
      }
    },
    [client, projectRoot],
  );

  // Closing a terminal tab is the only thing that ends its shell: the daemon
  // keeps the session when a socket drops, so re-opening the panel re-attaches
  // to the same cmd.exe instead of showing [进程已退出].
  const stopTerminalSession = useCallback(
    (terminalId: string) => {
      startedTerminals.current.delete(terminalId);
      terminalInfo.current.delete(terminalId);
      if (!client) {
        return;
      }
      void client
        .postJson("/api/terminal/stop", { id: terminalId })
        .catch(() => undefined);
    },
    [client],
  );

  const computerUse = useMemo<ComputerUseDataSource | undefined>(() => {
    if (!client) {
      return undefined;
    }
    return {
      list: async () => {
        const response = await client.getJson<{
          ok?: boolean;
          sessions?: ComputerUseSession[];
        }>("/api/computer-use/list");
        return (response.sessions ?? []).filter(
          (session): session is ComputerUseSession =>
            typeof session === "object" &&
            session !== null &&
            typeof (session as { sessionId?: unknown }).sessionId === "string",
        );
      },
      frame: (sessionId) =>
        client.getJson<ComputerUseSession>(
          `/api/computer-use/frame?session=${encodeURIComponent(sessionId)}`,
        ),
      control: (sessionId, action) =>
        client.postJson("/api/computer-use/control", { session: sessionId, ...action }),
      readImage: async (path) => {
        const preview = await window.lunac?.readFilePreview?.(path);
        return preview?.kind === "image" ? preview.content : null;
      },
    };
  }, [client]);

  useEffect(() => {
    if (!client || modifiedFiles.length === 0) {
      setHunks([]);
      return;
    }
    let cancelled = false;
    const paths = modifiedFiles.slice(0, 24);
    Promise.all(
      paths.map(async (path) => {
        try {
          const diff = await client.getJson<{
            ok?: boolean;
            lines?: Array<{
              kind?: string;
              text?: string;
              old_line?: number | null;
              new_line?: number | null;
            }>;
          }>(`/api/review/diff?session=&path=${encodeURIComponent(path)}`);
          if (!diff?.ok || !Array.isArray(diff.lines)) {
            return null;
          }
          const lines: ChangeReviewLine[] = diff.lines.map((line) => ({
            kind: line.kind,
            text: line.text,
            oldLine: line.old_line ?? undefined,
            newLine: line.new_line ?? undefined,
          }));
          return { path, lines } satisfies ChangeReviewFile;
        } catch {
          return null;
        }
      }),
    ).then((entries) => {
      if (!cancelled) {
        setHunks(
          entries.filter(
            (entry): entry is { path: string; lines: ChangeReviewLine[] } => entry !== null,
          ),
        );
      }
    });
    return () => {
      cancelled = true;
    };
  }, [client, modifiedFiles]);

  useEffect(() => {
    if (!client) {
      setWorktrees([]);
      setWorktreeMetrics(null);
      return;
    }
    let cancelled = false;
    setWorktreeLoading(true);
    client
      .subagentWorktrees(sessionId && sessionId !== "main" ? sessionId : undefined)
      .then((response) => {
        if (cancelled) {
          return;
        }
        setWorktrees(Array.isArray(response.items) ? response.items : []);
        setWorktreeMetrics(response.metrics ?? null);
        setWorktreeError("");
      })
      .catch(() => {
        if (!cancelled) {
          setWorktreeError("无法读取并行 Worktree 状态，请稍后重试");
        }
      })
      .finally(() => {
        if (!cancelled) {
          setWorktreeLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [client, sessionId, worktreeRefresh]);

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    Promise.all([client.coreWorkspace().catch(() => ({ path: "" })), client.sandboxTree().catch(() => ({}))])
      .then(([ws, tree]) => {
        if (cancelled) {
          return;
        }
        const rootPath = ws.path || "工作区";
        const entries = Array.isArray((tree as { entries?: unknown[] }).entries)
          ? ((tree as { entries: Array<{ path?: string; name?: string }> }).entries)
          : [];
        const files = entries
          .map((e) => e.path || e.name || "")
          .filter(Boolean)
          .slice(0, 60);
        setProjects([
          {
            id: rootPath,
            name: rootPath.split(/[\\/]/).filter(Boolean).pop() || "工作区",
            workspace: rootPath,
            sessions: [
              {
                id: "workspace-files",
                title: "当前工作区文件",
                files: files.map((filePath) => ({
                  path: filePath,
                  additions: 0,
                  deletions: 0,
                })),
              },
            ],
          },
        ]);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client, projectRoot]);

  return (
    <Suspense fallback={<WindowLoading />}>
      <PreviewPanel
        projects={sessionProjects && sessionProjects.length > 0 ? sessionProjects : projects}
        projectRoot={projectRoot}
        focusPath={focusPath}
        activeWorkspace={activeWorkspace || projectRoot}
        navigationTarget={navigationTarget}
        autoOpen={autoOpen}
        externalPath={externalPath}
        externalRequestId={externalRequestId}
        externalMountRequest={externalMountRequest}
        loadDirectory={loadDirectory}
        searchHunks={hunks}
        onOpenSession={onSelectSession}
        onSwitchWorkspace={onSwitchWorkspace}
        onOpenPicker={onOpenPicker}
        sideChat={sideChat}
        sideChatRequest={sideChatRequest}
        computerUse={computerUse}
        context={context}
        contextTabRequest={contextTabRequest}
        workstationTabRequest={workstationTabRequest}
        onActiveTabChange={onActiveTabChange}
        reviewTabRequest={reviewTabRequest}
        reviewFocusRequest={reviewFocusRequest}
        reviewGroups={reviewGroups}
        reviewFiles={reviewFiles}
        reviewReadFile={reviewReadFile}
        onOpenReviewFile={onOpenReviewFile}
        worktrees={worktrees}
        worktreeMetrics={worktreeMetrics}
        worktreeLoading={worktreeLoading}
        worktreeError={worktreeError}
        onRefreshWorktrees={() => setWorktreeRefresh((count) => count + 1)}
        onResolveWorktreeConflicts={onResolveWorktreeConflicts}
        onCompactContext={onCompactContext}
        onTrimToolOutputs={onTrimToolOutputs}
        onOpenWorktreeDiff={onOpenFile}
        renderTerminal={
          handshake
            ? (visible, terminalId) => (
                <Suspense fallback={<WindowLoading />}>
                  <TerminalView
                    sessionId={terminalId}
                    handshake={handshake}
                    visible={visible}
                    className="lunac-preview-terminal__xterm"
                    ensureSession={() => ensureTerminalSession(terminalId)}
                  />
                </Suspense>
              )
            : undefined
        }
        onCloseTerminal={stopTerminalSession}
      />
    </Suspense>
  );
}
