/**
 * Lunac 自定义中文右键菜单（F2）。
 *
 * Monaco 自带的右键菜单是英文的、还带一堆与本产品无关的项（Command
 * Palette / Folding / Emmet）。这里把它整块关掉（`contextmenu: false`），
 * 换成一块深色玻璃质感的 Lunac 菜单，并把 AI 相关动作抬到最前面：
 * 引用到对话 / 让 AI 解释 / 让 AI 重构。
 *
 * 组件只负责「画 + 报事件」，所有副作用由 `MonacoFileView` 承担。
 */
import { useEffect, useRef } from "react";

export type MonacoMenuAction =
  | "quote"
  | "explain"
  | "refactor"
  | "copy"
  | "copyRef"
  | "selectAll"
  | "save"
  | "reveal";

export interface MonacoContextMenuProps {
  /** 视口坐标（鼠标位置）。 */
  x: number;
  y: number;
  /** 当前是否有选中内容：没有选区时 AI 动作不可用。 */
  hasSelection?: boolean;
  /** 编辑态才显示「保存 (Ctrl+S)」。 */
  editable?: boolean;
  /** 有未保存修改时「保存」才真正可点。 */
  dirty?: boolean;
  onAction: (action: MonacoMenuAction) => void;
  onClose: () => void;
}

interface MenuRow {
  action: MonacoMenuAction;
  label: string;
  hint?: string;
  disabled?: boolean;
  /* 组间分割线：`true` 表示这一项之前画一条线。 */
  divided?: boolean;
}

const MENU_WIDTH = 208;
const MENU_ROW_HEIGHT = 30;
const MENU_PADDING = 12;

/** 纯线性 SVG（无 emoji），颜色继承 `currentColor`。 */
function RowIcon({ d }: { d: string }) {
  return (
    <svg
      viewBox="0 0 16 16"
      width="13"
      height="13"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.3"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d={d} />
    </svg>
  );
}

const ICON_QUOTE = "M3 4.5h10M3 8h7M3 11.5h5";
const ICON_AI = "M8 2.5l1.5 3.4L13 7.4l-3.5 1.5L8 12.3 6.5 8.9 3 7.4l3.5-1.5Z";
const ICON_REFACTOR = "M3 11.5 11 3.5m0 0H7.4M11 3.5v3.6M13 11.5H8.6";
const ICON_COPY = "M5.5 5.5h7v7h-7zM3.5 10.5v-7h7";
const ICON_COPY_REF = "M4 3.5h6l2 2v7H4zM9.5 3.5v2.2H12";
const ICON_SELECT_ALL = "M3 3.5h10v9H3zM6 6.5h4v3H6z";
const ICON_SAVE = "M3.5 3.5h7l2.5 2.5v6.5h-9.5zM6 3.5v3h4v-3M6 12.5v-3.5h4v3.5";
const ICON_REVEAL = "M2.5 5.2A1.2 1.2 0 0 1 3.7 4h2.1l1.2 1.3h5.3A1.2 1.2 0 0 1 13.5 6.5v5.3a1.2 1.2 0 0 1-1.2 1.2H3.7a1.2 1.2 0 0 1-1.2-1.2Z";

const ICONS: Record<MonacoMenuAction, string> = {
  quote: ICON_QUOTE,
  explain: ICON_AI,
  refactor: ICON_REFACTOR,
  copy: ICON_COPY,
  copyRef: ICON_COPY_REF,
  selectAll: ICON_SELECT_ALL,
  save: ICON_SAVE,
  reveal: ICON_REVEAL,
};

export function MonacoContextMenu({
  x,
  y,
  hasSelection = false,
  editable = false,
  dirty = false,
  onAction,
  onClose,
}: MonacoContextMenuProps) {
  const ref = useRef<HTMLDivElement | null>(null);

  const rows: MenuRow[] = [
    { action: "quote", label: "引用选中代码到对话", disabled: !hasSelection },
    { action: "explain", label: "让 AI 解释选中代码", disabled: !hasSelection },
    { action: "refactor", label: "让 AI 重构选中代码", disabled: !hasSelection },
    { action: "copy", label: "复制", hint: "Ctrl+C", disabled: !hasSelection, divided: true },
    { action: "copyRef", label: "复制路径与行号", disabled: !hasSelection },
    { action: "selectAll", label: "全选", hint: "Ctrl+A" },
    ...(editable
      ? [{ action: "save" as MonacoMenuAction, label: "保存 (Ctrl+S)", disabled: !dirty, divided: true }]
      : []),
    { action: "reveal", label: "在资源管理器中打开", divided: !editable },
  ];

  /* 点击外部 / Esc / 编辑器滚动或窗口缩放都要收起（F2 要求）。 */
  useEffect(() => {
    const onPointerDown = (event: MouseEvent) => {
      if (!ref.current?.contains(event.target as Node)) {
        onClose();
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    // `window` 上挂监听：Esc / 点击外部在 document 与 window 上都冒泡得到，
    // 但捕获阶段的滚动事件只能从 window 拿到，统一用 window 少一处遗漏。
    window.addEventListener("mousedown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("scroll", onClose, true);
    window.addEventListener("resize", onClose);
    return () => {
      window.removeEventListener("mousedown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("scroll", onClose, true);
      window.removeEventListener("resize", onClose);
    };
  }, [onClose]);

  /* 贴边翻转：菜单不能跑出视口。 */
  const viewportW = typeof window === "undefined" ? 1280 : window.innerWidth;
  const viewportH = typeof window === "undefined" ? 800 : window.innerHeight;
  const estimatedHeight = rows.length * MENU_ROW_HEIGHT + MENU_PADDING;
  const left = Math.max(4, Math.min(x, viewportW - MENU_WIDTH - 4));
  const top = Math.max(4, Math.min(y, viewportH - estimatedHeight - 4));

  return (
    <div
      ref={ref}
      className="lunac-monaco-menu"
      data-testid="monaco-context-menu"
      role="menu"
      aria-label="编辑器菜单"
      style={{ left: `${left}px`, top: `${top}px`, width: `${MENU_WIDTH}px` }}
      onMouseDown={(event) => event.stopPropagation()}
      onContextMenu={(event) => event.preventDefault()}
    >
      {rows.map((row) => (
        <button
          key={row.action}
          type="button"
          role="menuitem"
          className="lunac-monaco-menu__item"
          data-testid={`monaco-menu-${row.action}`}
          data-divided={row.divided ? "true" : "false"}
          disabled={row.disabled}
          onClick={() => {
            onAction(row.action);
            onClose();
          }}
        >
          <span className="lunac-monaco-menu__icon">
            <RowIcon d={ICONS[row.action]} />
          </span>
          <span className="lunac-monaco-menu__label">{row.label}</span>
          {row.hint ? <span className="lunac-monaco-menu__hint">{row.hint}</span> : null}
        </button>
      ))}
    </div>
  );
}

export default MonacoContextMenu;
