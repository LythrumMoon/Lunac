# installer-v3

Standalone Rust + WebView2 installer for the Lunac v3 Windows build.

## Shape

- `src/lib.rs` - headless install logic (layout, migration, payload, preferences,
  pending upstream extensions) with unit tests.
- `src/main.rs` - frameless 640x460 WebView2 window; the only Windows UI code.
- `src/ui/index.html` - the four-page dark wizard (inline CSS / JS).

The installer follows R2:

- `resources/` holds the engine (`Lunac.exe`, `agent.exe`, `lunac-daemon.exe`,
  `WebView2Loader.dll`, `locales/`).
- Six top-level data buckets: `config/`, `state/`, `extensions/`, `workspace/`,
  `cache/`, `logs/`.
- `config/` is grouped by plugin ownership (`app/ ai/ music/ tuning/ pet/`).
  `config/ai.json` is never overwritten or moved; every other user config
  subtree is protected from payload replacement too.
- `extensions/` is split three ways: `downloads/`, `market/<id>/{deps,src,dist,app}/`
  and `local/` (core capabilities are compiled in, no default tool JSON files).
- `data/electron/` is Electron's `userData`; `workspace/` uses `default/`,
  `change-review/` and `worktrees/`.

## Build

```
cargo build --release
```

The WebView2 runtime must be present on the machine (Windows 10/11 ships it).

## Payload

The installer reads a payload directory or zip from:

1. `--payload <path>` (or `--payload=<path>`),
2. `LUNAC_PAYLOAD`,
3. `payload/` or `payload.zip` next to the installer executable.

Without a payload the wizard still creates the layout and preferences, which is
useful for UI development.

## Release packaging

`scripts/build-release-v3.ps1` builds this crate in release mode and stages
three files in `app-electron/release/`:

- `Lunac-<version>-win-x64-installer.exe`
- `WebView2Loader.dll` (the WebView2 loader, staged beside the installer
  executable; keep the two together)
- `payload.zip` (the contents of `win-unpacked/`)

The executable resolves `payload.zip` from its own directory, so the staged
installer is directly double-click runnable after the release build. The
release script also asserts that the adjacent `WebView2Loader.dll` exists and
is non-empty, since the installer cannot start without it.

## Strategy 1 upstream extensions

Checked extensions are only queued in `config/plugins/pending-install.json`.
The installer performs no network access. On first launch the daemon reads the
file and downloads entries that carry a URL in the background; the Electron
shell exposes the remaining queued items over IPC (`lunac:pending-extensions`).

## Tests

```
cargo test
```
