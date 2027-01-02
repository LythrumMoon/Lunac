/**
 * useChatPreviewBridge: ChatHost slice lifted verbatim out of `WindowRouter.tsx`.
 * Pure structural split  every statement keeps its original order and body.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Dispatch, SetStateAction, RefObject } from "react";
import type { ChatSessionMeta } from "../../stores/chatStore";
import { normalizeLocalPath } from "../chat/ChatInputCard";
import type { CardTarget, ChatTurn } from "../chat/ChatStream";
import type { PreviewAutoSurface } from "../preview/PreviewPanel";
import type { ReviewTurnGroup, ReviewFileEntry } from "../preview/ReviewTab";
import type { WorkstationRailTab } from "../preview/WorkstationRail";

export interface useChatPreviewBridgeDeps {
  activeModifiedFiles: string[];
  activeSessionMeta: ChatSessionMeta | undefined;
  autoOpenPreviewRef: RefObject<((surface: PreviewAutoSurface, path?: string | undefined) => void) | null>;
  turns: ChatTurn[];
  workspacePath: string;
}

export interface useChatPreviewBridgeResult {
  contextTabRequest: { nonce: number; };
  externalMountRequest: { path: string; nonce: number; } | null;
  onPreviewOpenChange: (next: boolean) => void;
  openAttachmentInPreview: (path: string) => void;
  openCardInPreview: (path: string, target?: CardTarget | undefined) => void;
  openContextTabInPreview: () => void;
  openReviewTabInPreview: (path?: string | undefined) => void;
  openWorkstationTab: (tab: WorkstationRailTab) => void;
  previewAttachment: { path: string; nonce: number; };
  previewAutoOpen: { surface: PreviewAutoSurface; path?: string | undefined; nonce: number; } | null;
  previewDismissedRef: RefObject<boolean>;
  previewFocusPath: string;
  previewNavigation: (CardTarget & { nonce: number; }) | null;
  previewOpen: boolean;
  readReviewFile: (path: string) => Promise<string | null>;
  reviewFocusRequest: { path: string; line?: number | undefined; nonce: number; } | null;
  reviewSessionFiles: ReviewFileEntry[];
  reviewTabRequest: { nonce: number; };
  reviewTurnGroups: ReviewTurnGroup[];
  setPreviewOpen: Dispatch<SetStateAction<boolean>>;
  setWorkstationActiveTab: Dispatch<SetStateAction<WorkstationRailTab | null>>;
  workstationActiveTab: WorkstationRailTab | null;
  workstationTabRequest: { tab: WorkstationRailTab; nonce: number } | null;
}

export function useChatPreviewBridge({
  activeModifiedFiles,
  activeSessionMeta,
  autoOpenPreviewRef,
  turns,
  workspacePath,
}: useChatPreviewBridgeDeps): useChatPreviewBridgeResult {
  const [previewOpen, setPreviewOpen] = useState(false);
  const [workstationActiveTab, setWorkstationActiveTab] = useState<WorkstationRailTab | null>(null);
  const [workstationTabRequest, setWorkstationTabRequest] = useState<{
    tab: WorkstationRailTab;
    nonce: number;
  } | null>(null);
  const workstationTabNonce = useRef(0);
  const [previewAutoOpen, setPreviewAutoOpen] = useState<{
    surface: PreviewAutoSurface;
    path?: string;
    nonce: number;
  } | null>(null);
  const previewAutoNonce = useRef(0);
  const previewDismissedRef = useRef(false);
  const [previewFocusPath, setPreviewFocusPath] = useState("");
  const [previewAttachment, setPreviewAttachment] = useState<{
    path: string;
    nonce: number;
  }>({ path: "", nonce: 0 });
  const [externalMountRequest, setExternalMountRequest] = useState<{
    path: string;
    nonce: number;
  } | null>(null);
  const externalMountNonce = useRef(0);
  useEffect(() => {
    const off = window.lunac?.onOpenPreviewExternal?.((payload) => {
      const target = (payload?.path ?? "").trim();
      if (!target) {
        return;
      }
      externalMountNonce.current += 1;
      setExternalMountRequest({ path: target, nonce: externalMountNonce.current });
      setPreviewOpen(true);
    });
    return () => {
      off?.();
    };
  }, []);
  const [previewNavigation, setPreviewNavigation] = useState<
    (CardTarget & { nonce: number }) | null
  >(null);
  const previewNavigationNonce = useRef(0);
  const [contextTabRequest, setContextTabRequest] = useState<{ nonce: number }>({ nonce: 0 });
  const openContextTabInPreview = useCallback(() => {
    setPreviewOpen(true);
    // F2：不再请求主进程撑大窗口 —— 预览直接在当前窗口内按分栏比例切开。
    setContextTabRequest((current) => ({ nonce: current.nonce + 1 }));
  }, []);
  const [reviewTabRequest, setReviewTabRequest] = useState<{ nonce: number }>({ nonce: 0 });
  const resolveRelativePathRef = useRef<(path: string) => string>((value) => value);
  const [reviewFocusRequest, setReviewFocusRequest] = useState<{
    path: string;
    line?: number;
    nonce: number;
  } | null>(null);
  const reviewFocusNonce = useRef(0);
  const openReviewTabInPreview = useCallback((path?: string) => {
    setPreviewOpen(true);
    setReviewTabRequest((current) => ({ nonce: current.nonce + 1 }));
    const target = (path ?? "").trim();
    if (!target) {
      return;
    }
    reviewFocusNonce.current += 1;
    setReviewFocusRequest({
      path: resolveRelativePathRef.current(target) || target,
      nonce: reviewFocusNonce.current,
    });
  }, []);
  const resolveRelativePath = useCallback(
    (raw: string): string => {
      const path = normalizeLocalPath(raw);
      if (!path) {
        return "";
      }
      const root = normalizeLocalPath(workspacePath || activeSessionMeta?.workspace || "");
      if (!root) {
        return path;
      }
      const absolute =
        /^[a-zA-Z]:[\\/]/.test(path) || path.startsWith("\\\\") || path.startsWith("/");
      if (absolute) {
        return path;
      }
      const separator = root.includes("\\") ? "\\" : "/";
      const trimmedRoot = root.replace(/[\\/]+$/, "");
      const relative = path.replace(/^[\\/]+/, "").replace(/\//g, separator);
      return `${trimmedRoot}${separator}${relative}`;
    },
    [activeSessionMeta?.workspace, workspacePath],
  );
  resolveRelativePathRef.current = resolveRelativePath;
  const openAttachmentInPreview = useCallback(
    (path: string) => {
      const target = resolveRelativePath(path);
      if (!target) {
        return;
      }
      setPreviewOpen(true);
      // F2：不再撑大外层窗口 —— AI 窗口宽度固定，预览在当前窗口内分栏。
      setPreviewAttachment((current) => ({ path: target, nonce: current.nonce + 1 }));
    },
    [resolveRelativePath],
  );
  const reviewTurnGroups = useMemo<ReviewTurnGroup[]>(() => {
    const groups: ReviewTurnGroup[] = [];
    turns.forEach((turn, index) => {
      const files: ReviewFileEntry[] = (turn.files ?? []).map((file) => ({
        path: file.path,
        additions: file.additions,
        deletions: file.deletions,
        status: file.status,
      }));
      if (files.length === 0) {
        return;
      }
      const asked = (turn.user ?? "").replace(/\s+/g, " ").trim();
      groups.push({
        turn: index + 1,
        summary: asked
          ? asked.length > 18
            ? `${asked.slice(0, 18)}…`
            : asked
          : `第 ${index + 1} 轮`,
        files,
      });
    });
    return groups;
  }, [turns]);
  const reviewSessionFiles = useMemo<ReviewFileEntry[]>(() => {
    const byPath = new Map<string, ReviewFileEntry>();
    for (const group of reviewTurnGroups) {
      for (const file of group.files) {
        const key = file.path.trim().toLowerCase();
        if (!key) {
          continue;
        }
        byPath.set(key, file);
      }
    }
    return [...byPath.values()];
  }, [reviewTurnGroups]);
  const readReviewFile = useCallback(
    async (path: string): Promise<string | null> => {
      const target = resolveRelativePath(path) || path.trim();
      if (!target) {
        return null;
      }
      const host = (
        window as unknown as {
          lunac?: {
            readFilePreview?: (
              p: string,
            ) =>
              | Promise<{ kind?: string; content?: string } | null>
              | { kind?: string; content?: string }
              | null;
          };
        }
      ).lunac;
      try {
        const preview = await host?.readFilePreview?.(target);
        if (!preview || typeof preview !== "object" || preview.kind === "image") {
          return null;
        }
        return typeof preview.content === "string" ? preview.content : null;
      } catch {
        return null;
      }
    },
    [resolveRelativePath],
  );
  const openCardInPreview = useCallback(
    (path: string, target?: CardTarget) => {
      const typed: CardTarget | null =
        target ??
        (path.trim() ? { type: "file", target: normalizeLocalPath(path) } : null);
      if (!typed || !typed.target) {
        return;
      }
      // 修复 2.1-C：相对路径先规范拼成绝对路径，预览区才读得到内容。
      const resolvedTarget =
        typed.type === "file" ? resolveRelativePath(typed.target) || typed.target : typed.target;
      setPreviewOpen(true);
      previewNavigationNonce.current += 1;
      setPreviewNavigation({ ...typed, target: resolvedTarget, nonce: previewNavigationNonce.current });
    },
    [resolveRelativePath],
  );
  const previewSeenRef = useRef(new Set<string>());
  useEffect(() => {
    const fresh: string[] = [];
    for (const filePath of activeModifiedFiles) {
      const key = filePath.toLowerCase();
      if (!previewSeenRef.current.has(key)) {
        previewSeenRef.current.add(key);
        fresh.push(filePath);
      }
    }
    if (fresh.length === 0) {
      return;
    }
    // A turn where the user folded the preview away stays folded: this is the
    // same rule the tool-call auto-open follows.
    if (previewDismissedRef.current) {
      return;
    }
    setPreviewOpen(true);
    setPreviewFocusPath(fresh[fresh.length - 1]);
  }, [activeModifiedFiles]);
  const onPreviewOpenChange = useCallback((next: boolean) => {
    setPreviewOpen(next);
    if (!next) {
      previewDismissedRef.current = true;
    }
  }, []);
  const autoOpenPreview = useCallback(
    (surface: PreviewAutoSurface, path?: string) => {
      if (previewDismissedRef.current) {
        return;
      }
      setPreviewOpen(true);
      previewAutoNonce.current += 1;
      setPreviewAutoOpen({ surface, path, nonce: previewAutoNonce.current });
      if (path) {
        setPreviewFocusPath(path);
      }
    },
    [],
  );
  autoOpenPreviewRef.current = autoOpenPreview;

  /** 磁吸栏点击：只展开工作站并请求切换标签页，不负责折叠工作站。 */
  const openWorkstationTab = useCallback((tab: WorkstationRailTab) => {
    setPreviewOpen(true);
    workstationTabNonce.current += 1;
    setWorkstationTabRequest({ tab, nonce: workstationTabNonce.current });
  }, []);

  return { contextTabRequest, externalMountRequest, onPreviewOpenChange, openAttachmentInPreview, openCardInPreview, openContextTabInPreview, openReviewTabInPreview, openWorkstationTab, previewAttachment, previewAutoOpen, previewDismissedRef, previewFocusPath, previewNavigation, previewOpen, readReviewFile, reviewFocusRequest, reviewSessionFiles, reviewTabRequest, reviewTurnGroups, setPreviewOpen, setWorkstationActiveTab, workstationActiveTab, workstationTabRequest };
}
