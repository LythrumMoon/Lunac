/** Inline SVG glyphs used by the music window chrome and transport bar. */


export const ICON_PROPS = {
  className: "lunac-music__icon",
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.6,
  strokeLinecap: "round",
  strokeLinejoin: "round",
  "aria-hidden": true,
} as const;

export function IconSequence() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 6h11M4 12h11M4 18h7" />
      <path d="M17 9l3 3-3 3" />
    </svg>
  );
}

export function IconShuffle() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M3 7h3l4 5 4-5h3" />
      <path d="M17 4l3 3-3 3" />
      <path d="M3 17h3l4-5 4 5h3" />
      <path d="M17 14l3 3-3 3" />
    </svg>
  );
}

export function IconRepeat() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 9V8a3 3 0 0 1 3-3h10" />
      <path d="M14 2l3 3-3 3" />
      <path d="M20 15v1a3 3 0 0 1-3 3H7" />
      <path d="M10 22l-3-3 3-3" />
    </svg>
  );
}

export function IconRepeatOne() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 9V8a3 3 0 0 1 3-3h10" />
      <path d="M14 2l3 3-3 3" />
      <path d="M20 15v1a3 3 0 0 1-3 3H7" />
      <path d="M10 22l-3-3 3-3" />
      <path d="M12 10v4" />
    </svg>
  );
}

export function IconPrevious() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M6 5v14" />
      <path d="M19 5l-9 7 9 7z" />
    </svg>
  );
}

export function IconNext() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M18 5v14" />
      <path d="M5 5l9 7-9 7z" />
    </svg>
  );
}

export function IconPlay() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M8 5l11 7-11 7z" fill="currentColor" />
    </svg>
  );
}

export function IconPause() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M9 5v14M15 5v14" strokeWidth={2.4} />
    </svg>
  );
}

export function IconStop() {
  return (
    <svg {...ICON_PROPS}>
      <rect x="7" y="7" width="10" height="10" rx="1" />
    </svg>
  );
}

export function IconVolume() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 10v4h3l4 3V7l-4 3z" />
      <path d="M15 9a4 4 0 0 1 0 6" />
      <path d="M17.5 6.5a7.5 7.5 0 0 1 0 11" />
    </svg>
  );
}

export function IconLyrics() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M5 6h14M5 11h10M5 16h7" />
      <path d="M16 16l2 2 3-4" />
    </svg>
  );
}

export function IconQueue() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 6h10M4 11h10M4 16h7" />
      <path d="M17 13v6" />
      <circle cx="19" cy="18" r="2" />
    </svg>
  );
}

export function IconHeart() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 20s-7-4.4-7-9.5A3.9 3.9 0 0 1 12 7.6 3.9 3.9 0 0 1 19 10.5C19 15.6 12 20 12 20z" />
    </svg>
  );
}

export function IconMute() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 10v4h3l4 3V7l-4 3z" />
      <path d="M15.5 9.5l5 5M20.5 9.5l-5 5" />
    </svg>
  );
}

export function IconMini() {
  return (
    <svg {...ICON_PROPS}>
      <rect x="3" y="6" width="18" height="12" rx="2" />
      <path d="M3 15h18" />
      <circle cx="8" cy="17.5" r="1.4" />
    </svg>
  );
}

export function IconClose() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M6 6l12 12M18 6L6 18" />
    </svg>
  );
}

export function IconPin() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M9 4h6l-1 6 3 3H7l3-3z" />
      <path d="M12 13v7" />
    </svg>
  );
}

export function IconMinimize() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M5 12h14" />
    </svg>
  );
}

