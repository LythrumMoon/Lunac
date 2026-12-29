/**
 * Inline SVG icon set for the file picker (stroke follows `currentColor`).
 */

import type { FilePickerViewMode } from "./types";

export type IconProps = { size?: number };

export function iconSvg(paths: React.ReactNode, size: number) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths}
    </svg>
  );
}

export function FolderIcon({ size = 15 }: IconProps) {
  return iconSvg(<path d="M3 7a1 1 0 0 1 1-1h5l2 2h8a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z" />, size);
}

export function FileIcon({ size = 15 }: IconProps) {
  return iconSvg(
    <>
      <path d="M6 3h8l4 4v14H6z" />
      <path d="M14 3v4h4" />
    </>,
    size,
  );
}

export function ArrowLeftIcon({ size = 14 }: IconProps) {
  return iconSvg(<path d="M19 12H5M12 19l-7-7 7-7" />, size);
}

export function ArrowRightIcon({ size = 14 }: IconProps) {
  return iconSvg(<path d="M5 12h14M12 5l7 7-7 7" />, size);
}

export function RefreshIcon({ size = 14 }: IconProps) {
  return iconSvg(
    <>
      <path d="M20 11a8 8 0 1 0-2.3 5.7" />
      <path d="M20 5v6h-6" />
    </>,
    size,
  );
}

export function SearchIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <circle cx="11" cy="11" r="6.5" />
      <path d="M16 16l4.5 4.5" />
    </>,
    size,
  );
}

export function ChevronDownIcon({ size = 12 }: IconProps) {
  return iconSvg(<path d="M6 9l6 6 6-6" />, size);
}

export function CloseIcon({ size = 14 }: IconProps) {
  return iconSvg(<path d="M6 6l12 12M18 6L6 18" />, size);
}

export function CheckIcon({ size = 11 }: IconProps) {
  return iconSvg(<path d="M5 12l5 5L20 7" />, size);
}

export function GoIcon({ size = 13 }: IconProps) {
  return iconSvg(<path d="M5 12h12M12 6l6 6-6 6" />, size);
}

export function ShieldIcon({ size = 15 }: IconProps) {
  return iconSvg(
    <>
      <path d="M12 3l7 3v6c0 4-3 7-7 9-4-2-7-5-7-9V6z" />
      <path d="M12 9v4M12 16h.01" />
    </>,
    size,
  );
}

export function CopyIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <rect x="9" y="9" width="11" height="11" rx="2" />
      <path d="M5 15V6a2 2 0 0 1 2-2h8" />
    </>,
    size,
  );
}

export function CutIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <circle cx="6" cy="18" r="2.4" />
      <circle cx="18" cy="18" r="2.4" />
      <path d="M7.6 16.2 17 4M16.4 16.2 7 4" />
    </>,
    size,
  );
}

export function PasteIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <rect x="5" y="5" width="14" height="16" rx="2" />
      <path d="M9 5V3.6h6V5" />
    </>,
    size,
  );
}

export function OpenIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 6h7l2 2h7v11H4z" />
      <path d="M9 14l6-6M12 8h3v3" />
    </>,
    size,
  );
}

export function TrashIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 7h16M9 7V4.8h6V7M6 7l1 13h10l1-13" />
      <path d="M10 11v6M14 11v6" />
    </>,
    size,
  );
}

export function LinkIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M10 13.5a3.5 3.5 0 0 0 5 0l3-3a3.5 3.5 0 0 0-5-5l-1.5 1.5" />
      <path d="M14 10.5a3.5 3.5 0 0 0-5 0l-3 3a3.5 3.5 0 0 0 5 5l1.5-1.5" />
    </>,
    size,
  );
}

export function RevealIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 6h6l2 2h8v11H4z" />
      <circle cx="12" cy="13" r="2.2" />
    </>,
    size,
  );
}

export function DriveIcon({ size = 15 }: IconProps) {
  return iconSvg(
    <>
      <rect x="3" y="5" width="18" height="7" rx="2" />
      <rect x="3" y="13" width="18" height="6" rx="2" />
      <path d="M7 8.5h.01M7 16h.01" />
    </>,
    size,
  );
}

export function QuickIcon({ label, size = 15 }: IconProps & { label: string }) {
  if (label === "桌面") {
    return iconSvg(<><rect x="3" y="4" width="18" height="12" rx="2" /><path d="M8 20h8M12 16v4" /></>, size);
  }
  if (label === "下载") {
    return iconSvg(<><path d="M12 4v11M7 11l5 5 5-5" /><path d="M4 20h16" /></>, size);
  }
  if (label === "文档") {
    return FileIcon({ size });
  }
  if (label === "图片") {
    return iconSvg(<><rect x="3" y="4" width="18" height="16" rx="2" /><circle cx="9" cy="10" r="1.6" /><path d="M4 18l5-4 4 3 3-2 4 3" /></>, size);
  }
  if (label === "音乐") {
    return iconSvg(<><path d="M9 18V6l10-2v12" /><circle cx="6.5" cy="18" r="2.5" /><circle cx="16.5" cy="16" r="2.5" /></>, size);
  }
  if (label === "视频") {
    return iconSvg(<><rect x="3" y="6" width="12" height="12" rx="2" /><path d="M15 10l6-3v10l-6-3" /></>, size);
  }
  if (label === "OneDrive") {
    return iconSvg(<><path d="M7 18a4 4 0 0 1 .4-8 5.5 5.5 0 0 1 10.4 1.4A3.4 3.4 0 0 1 17.5 18z" /></>, size);
  }
  return <FolderIcon size={size} />;
}

export function DetailsIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 6h5M12 6h8M4 12h5M12 12h8M4 18h5M12 18h8" />
    </>,
    size,
  );
}

export function ListIcon({ size = 13 }: IconProps) {
  return iconSvg(<path d="M4 6h16M4 12h16M4 18h16" />, size);
}

export function GridIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <rect x="4" y="4" width="7" height="7" rx="1" />
      <rect x="13" y="4" width="7" height="7" rx="1" />
      <rect x="4" y="13" width="7" height="7" rx="1" />
      <rect x="13" y="13" width="7" height="7" rx="1" />
    </>,
    size,
  );
}

export function SortIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 7h11M4 12h8M4 17h5" />
      <path d="M18 6v12M18 18l-2.5-2.5M18 18l2.5-2.5" />
    </>,
    size,
  );
}

export function ArrowUpIcon({ size = 12 }: IconProps) {
  return iconSvg(<path d="M12 19V6M7 11l5-5 5 5" />, size);
}

export function ArrowDownIcon({ size = 12 }: IconProps) {
  return iconSvg(<path d="M12 5v13M7 13l5 5 5-5" />, size);
}

export function viewModeIcon(mode: FilePickerViewMode, size = 13) {
  if (mode === "list") {
    return <ListIcon size={size} />;
  }
  if (mode === "grid") {
    return <GridIcon size={size} />;
  }
  return <DetailsIcon size={size} />;
}
