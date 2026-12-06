# Lunac Music Plugin Redesign Spec ("Vintage Vinyl & Frosted Glass")

> **Supervision Protocol**: OpenCode CLI implements the full redesign cleanly across `app-electron` (and `WindowPool` / `windowRoutes` for mini-player & independent `music-queue` window). Antigravity will visually inspect the live rendered UI via the `browser` subagent after tests pass.
> **Hard Redlines**: ZERO emojis; NEVER touch `D:\Lunac\config\ai.json`; preserve all existing music / Spotify / EQ / playlist daemon functionality and keep all Vitest tests green.

## Ready-to-Use Chroma-Keyed Assets (Already in `app-electron/src/renderer/assets/`)
- `music-tonearm.png` (`166×640`, transparent brushed antique-bronze phonograph tonearm; circular pivot center is at ~`50% 15%` of the image).
- `music-vinyl-center.png` (`512×512`, transparent obsidian & antique-gold crescent-moon circular label; used as default cover when a playlist has no custom cover).
- Import both via Vite static ES imports so they work in both Vite dev and packaged Electron `file://` builds.

---

## 1. Background, Frosted Glass & Global Ripple
1. **Sync Custom Background**: Read the user's custom background image from the Settings/Theme store (`themeStore` / `appearance` background image). Render it full-bleed behind the Music window with a translucent frosted-glass overlay (`backdrop-filter: blur(18px)` + subtle dark tint `rgba(18, 20, 24, 0.62)`).
2. **Global Click Ripple**: Clicking anywhere on the Music surface spawns a soft warm-gold/water-glass expanding ripple at `(clientX, clientY)` (auto-cleaned after ~550ms), **EXCEPT** when the click target is inside a song row (`.lunac-music-track`), any `<button>` / interactive control, or the vinyl's inner 5% spindle hub (`data-no-ripple="true"`).

---

## 2. Centerpiece Vinyl Record at Point A (Left 1/3 Center)
1. **Anchor Point A**: Center the oversized interactive vinyl record at **Point A = horizontal 1/3 of the main stage, vertical center** (no ripple or button flash on click).
2. **Exact 3-Zone Concentric Polar Hit-Testing** (computed from pointer distance `ratio = r / R` from Point A):
   - **Zone 1 (Inner 0%–5% radius)**: Metallic fixed spindle axis — strictly inert (`cursor: default`), clicking does nothing.
   - **Zone 2 (5%–30% radius)**: Playlist cover artwork disc (defaults to `music-vinyl-center.png`; clicking opens a clean cover-edit trigger/file picker to update that playlist's cover).
   - **Zone 3 (30%–65%+ outer vinyl grooves)**: Realistic grooved vinyl disc; clicking toggles expanding/collapsing the playlist's **Vinyl Liner-Notes Tracklist Sheet**.
3. **Curved Gilded Playlist Title**: Render the active playlist's name in antique champagne-gold (`#e6cf98` / `#c99a4a` gradient) curved smoothly along the **bottom-left outer rim** of the vinyl using an SVG `<textPath>` arc.
4. **Antique Brass Tonearm (`music-tonearm.png`) & Synchronized State Animation**:
   - **Playing state (tracklist collapsed)**: Tonearm rotates smoothly onto the vinyl grooves (`transform-origin: 50% 15%`), and the vinyl spins smoothly on a GPU-composited CSS layer (`animation: lunac-vinyl-spin 14s linear infinite`).
   - **Expanding Tracklist / Switching Playlist**: Tonearm lifts and parks **vertically on the right side of the vinyl** (`rotate(0deg)` parked posture, with subtle lift scale/shadow simulating hand placement), vinyl pauses smoothly, and the **Vinyl Liner-Notes Tracklist Sheet** slides out from the right of the vinyl.
   - **Double-Click Song to Play**: Tracklist collapses, tonearm reverses smoothly back onto the vinyl grooves, and the vinyl starts spinning.

---

## 3. Vinyl Liner-Notes Tracklist Sheet (Approved Design)
- Slides out to the right of the Point-A vinyl as a translucent dark frosted liner-notes card with a fine antique-gold left spine border.
- **Top Toolbar inside Sheet**:
  - Search input filtering songs within the current playlist.
  - Right-side buttons (matching v2 functionality): `自定义队列` (Custom Queue), `刷新列表` (Refresh), `创建新歌单` (Create Playlist).
- **Song Rows**:
  - Track index (`A1`, `A2`, ...), title, artist, duration.
  - **Single click**: select row (subtle warm-gold highlight & left equalizer notch).
  - **Double click**: play track (collapses sheet, drops tonearm onto vinyl, spins record).
  - **Right-click Context Menu**: **Water-glass dark translucent style** (`rgba(18, 30, 36, 0.78)` + `backdrop-filter: blur(16px)` + subtle cyan-gold hairline border) with `播放`, `下一首播放`, `加入队列`, `移除`.

---

## 4. Top Stacked Vinyl Playlist Switcher Row
- Positioned along the top of the Music window: a horizontal row of stacked vinyl records representing playlists, **most recently opened playlist on the far left**.
- Center-to-center spacing = **1 radius (`1R`)**, cropped cleanly so each stacked vinyl's top/bottom reveals its full cover center.
- **Hover**: hovered vinyl rises to top `z-index` and lifts slightly to reveal its full artwork.
- **Click**: animates the current Point-A vinyl lifting away and the chosen playlist vinyl sliding into Point A; by the time the lift-off finishes, the tonearm is already parked vertically at the right, and the new playlist's liner-notes tracklist automatically expands!

---

## 5. Floating Brass Console Bar (Bottom Controls) + Custom Vector Icons
- Centered floating frosted-glass capsule at the bottom with `1px` antique-gold border and a **2px gilded progress bar** along its top edge (drags/seeks on click; brass knob appears on hover).
- **Custom Vintage-Themed Linear SVG Controls** (warm champagne-gold / antique-bronze stroke):
  - Left: track title, artist, monospace timecode (`01:24 / 03:48`).
  - Center: Shuffle, Previous, circular gilded Play/Pause button, Next, Repeat.
  - Right: Volume slider, Lyrics toggle, **Play Queue popover button**, **Mini-Player toggle button**.
- **Main Window Play Queue Popover**: Floating water-glass card (`320×420`) rising from bottom-right showing queued tracks, active playing indicator, remove/clear actions.

---

## 6. Mini-Player Mode (`800×120 @ 2560×1440` Proportional) & Independent Queue Window
- **Mini-Player Mode** (toggled from console bar):
  - Scales proportionally to `800×120` at `2560×1440` (`width = round(workArea.width * 800 / 2560)`, `height = round(workArea.height * 120 / 1440)`, clamped to sensible minimums like `520×96`) and remains **resizable by dragging window borders**.
  - Left: scaled-down spinning vinyl (no tonearm).
  - Right-Top: **2-line lyrics bar** — top line = active current lyric (crisp bright), bottom line = upcoming next lyric (soft translucent fade-in).
  - Right-Bottom: same themed compact playback controls.
  - Clicking Queue in Mini-Player opens an **independent frameless Electron window** (`music-queue` in `WindowPool` & `windowRoutes.ts`) docked cleanly beside the mini-player rather than overflowing the `800×120` strip.

---

## Verification Requirements
- Add/update Vitest tests in `app-electron/tests/musicWindow.test.tsx` covering:
  - 3-zone polar click hit-testing (5% inert, 30% edit cover, 65% toggle tracklist);
  - Ripple spawning on background and suppression on tracks/buttons/spindle;
  - Top stacked vinyl switching + tonearm parked/playing state transitions;
  - Tracklist single-click select, double-click play (auto-collapse), water-glass right-click menu;
  - Mini-player mode layout (`800×120` ratio helper) + 2-line lyrics + independent queue window trigger.
- Run `npm run typecheck` and `npx vitest run` in `app-electron` (all passing), and commit cleanly to `main`.
