/**
 * Shared stroke-only icons and path constants for the floating workspace tree
 * chrome. Icons use `currentColor` only, so both themes come free.
 */

export const ICON_FOLDER =
  "M1.8 4.2a1 1 0 0 1 1-1h3l1.4 1.6h6a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H2.8a1 1 0 0 1-1-1Z";
export const ICON_SWAP = "M3 6.2h9M9.6 3.4 12.4 6.2 9.6 9M13 9.8H4M6.4 7 3.6 9.8 6.4 12.6";
export const ICON_ADD_FILE = "M4 2.4h5l3 3v8.2H4ZM8 7.6v4M6 9.6h4";
export const ICON_PIN = "M6.2 2.4h3.6l-.6 3.4 2.2 2.2H4.6l2.2-2.2ZM8 8v5.6";
export const ICON_COLLAPSE = "M9.4 3.4 5.6 8l3.8 4.6M12.8 3.4 9 8l3.8 4.6";

/** One linear icon, inheriting the surrounding text colour. */
export function StrokeIcon({ d, size = 15 }: { d: string; size?: number }) {
  return (
    <svg
      viewBox="0 0 16 16"
      width={size}
      height={size}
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

export default StrokeIcon;
