# CC Workspace Structure (2026-12-12)

This document is the authoritative map of the shared `D:\cc` workspace after the
2026-12-12 reorganization. It covers source projects, toolchains, assets,
backups, archives and the rollback path.

`D:\cc\lunac-master` intentionally stays at the workspace root: the desktop app's
bound workspace is `D:\cc`, and the active product repository must remain a
first-class directory. The other top-level entries are grouped by purpose.

## 1. Top-level layout

```
D:\cc\
├─ lunac-master\                 # Active product repo (Electron v3), stays at root
├─ projects\                     # Other Git repositories
│  ├─ lunac-plugins\             # Plugin + rules marketplace repo
│  └─ resource-hub-reader\       # Resource Hub reader (npm workspaces; baselined in Git)
├─ toolchains\                   # Re-downloadable build toolchains
│  └─ mingw64\                   # GNU toolchain (moved out of lunac-master)
├─ assets\                       # Non-code assets
│  ├─ local-models\              # Qwen GGUF and future local models
│  ├─ reference\                 # Third-party reference source (not shipped)
│  └─ tuning-presets\            # Peace EQ / tuning preset JSON
├─ backups\                      # Rollback material and old releases
│  ├─ 2026-11\                   # Pre-existing bundles/patches from November
│  ├─ 2026-12-12-pre-reorg\      # Git bundles, WIP patches, manifests (this migration)
│  └─ releases\                  # Old Lunac installers moved out of the repo
├─ _attic\                       # Read-only archive
│  ├─ lunac-rules\               # Superseded by lunac-plugins/rules (110 identical entries)
│  └─ app-flutter-archive\       # Flutter v2 app moved out of Git (commit 792535b)
└─ _control\                     # Migration log, restore notes, future scripts
```

Approximate sizes after the migration:

| Directory | Size |
|---|---:|
| `lunac-master` | 23.0 GB (includes Rust `target/` build caches) |
| `backups` | 4.8 GB |
| `_attic` | 3.4 GB |
| `assets` | 2.7 GB |
| `toolchains` | 0.75 GB |
| `projects` | 27 MB |
| `_control` | <1 MB |

## 2. Git repositories

| Repository | Path | Remote | Branch | HEAD | Key tags |
|---|---|---|---|---|---|
| Lunac | `D:\cc\lunac-master` | `git@github.com:LythrumMoon/Lunac.git` | `main` | `792535b` | `v2.0.0`, `pre-reorg-2026-12-12` |
| lunac-plugins | `D:\cc\projects\lunac-plugins` | `git@github.com:LythrumMoon/lunac-plugins.git` | `main` | `cda2934` | `pre-reorg-2026-12-12`, plugin version tags |
| resource-hub-reader | `D:\cc\projects\resource-hub-reader` | none (local baseline) | `main` | `636a4fe` | `baseline-pre-reorg-2026-12-12` |
| lunac-rules (archived) | `D:\cc\_attic\lunac-rules` | `https://github.com/LythrumMoon/lunac-rules.git` | `main` | `c466ce7` | `pre-reorg-2026-12-12` |

`resource-hub-reader` was not a Git repository before this migration. It was
initialized locally, committed as a baseline, tagged, and bundled so it can be
rolled back.

## 3. Backup nodes

Main directory:

```
D:\cc\backups\2026-12-12-pre-reorg\
```

| Repo | Bundle | Extra |
|---|---|---|
| lunac-master | `lunac-master\lunac-master.bundle` | `wip-tracked.patch`, `stash-0.patch`, `untracked.zip`, `status.txt` |
| lunac-plugins | `lunac-plugins\lunac-plugins.bundle` | status/tags/branches |
| resource-hub-reader | `lunac-reader-mobile\lunac-reader-mobile.bundle` | baseline commit |
| lunac-rules | `lunac-rules\lunac-rules.bundle` | status/tags/branches |

`lunac-master` also has a WIP commit object that does not touch the working tree:

```
refs/backup/wip-2026-12-12 = fd043729746cceecdaf009106d7146edafdeff37
```

The annotated tag `pre-reorg-2026-12-12` and branch
`backup/pre-reorg-2026-12-12` exist in every live repository.

`flutter` was a third-party SDK, not a project. Its HEAD/remote identity was
recorded in `backups\2026-12-12-pre-reorg\flutter-*.txt`, then the SDK and the
Flutter app archive were removed from the active workspace.

## 4. Path changes and build integration

| Old path | New path | Notes |
|---|---|---|
| `lunac-master\mingw64` | `toolchains\mingw64` | `cargo` config and build scripts updated |
| `lunac-master\local-models` | `assets\local-models` | No runtime path in code; indexer skip rules remain harmless |
| `lunac-master\_reference` | `assets\reference` | Reference-only; not shipped |
| `lunac-master\release` | `backups\releases` | Old installers; active output is `app-electron\release` |
| `lunac-master\temp` | deleted | 8.0 GB of generated scratch |
| `D:\cc\temp` | deleted | 257 MB of probe output |
| `D:\cc\workspace` | deleted | 2.2 MB AI sandbox residue |
| `D:\cc\flutter` | deleted | Electron-only project; Flutter SDK is re-downloadable |
| `lunac-master\archive\app-flutter` | `_attic\app-flutter-archive` | Removed from Git index in commit `792535b`; history is retained |
| `D:\cc\lunac-plugins` | `projects\lunac-plugins` | Git repo moved intact |
| `D:\cc\lunac-reader-mobile` | `projects\resource-hub-reader` | Git baseline created before move |
| `D:\cc\lunac-tuning-presets` | `assets\tuning-presets` | Three JSON presets |
| `D:\cc\lunac-backups` | `backups\2026-11` | November bundles/patches |
| `D:\cc\lunac-rules` | `_attic\lunac-rules` | Superseded; identical 110-entry index and source file |

Updated build integration points:

- `%USERPROFILE%\.cargo\config.toml` now points `PATH`, `linker` and `ar` at
  `D:\cc\toolchains\mingw64\bin`.
- `scripts\build-release-v3.ps1`, `scripts\build-release-v2.ps1`,
  `scripts\verify-v3.ps1`, `scripts\verify-v2.ps1` and
  `crates\lunac-core\build.ps1` resolve the shared toolchain first, then fall
  back to the old in-repo `mingw64`.
- `core-agent\build.rs`, `lunac-daemon\build.rs` and
  `installer-v3\build.rs` search `..\toolchains\mingw64\bin` for `windres` and
  keep the legacy path as a fallback.
- `app-electron\src\main\paths.ts` prepends the shared toolchain to the daemon
  environment; the old `..\mingw64\bin` remains as a fallback.
- Tests updated: `app-electron\tests\paths.test.ts`,
  `app-electron\tests\terminalEcho.test.ts`.

Legacy Flutter build scripts remain in `scripts/` for historical reference, but
the Flutter SDK and `app-flutter` source are no longer present. The active
pipeline is `scripts\build-release-v3.ps1` / Electron.

## 5. Verification performed

| Check | Result |
|---|---|
| Git bundles created and verified | 4/4 |
| `lunac-master` WIP commit + tracked patch + untracked zip | present |
| `cargo check` for `lunac-daemon` (incl. `agent`) | passed |
| `cargo check` for `installer-v3` | passed |
| `cargo test --bin lunac-daemon` | 108 passed |
| `cargo test policy::` in `lunac-core` | 17 passed |
| `npm run typecheck` | passed |
| `npx vitest run tests/paths.test.ts` | 9 passed |

## 6. Retention policy

- `backups\2026-12-12-pre-reorg\`: keep until at least the next successful
  release; do not delete as part of routine cleanup.
- `backups\2026-11\`: historical; safe to prune after the next release.
- `backups\releases\`: keep the latest two installers; older ones can be
  deleted.
- `_attic\lunac-rules`: confirmed superseded. It may be deleted once the
  `lunac-plugins\rules` copy has shipped; keep the bundle first.
- `_attic\app-flutter-archive`: keep for history; it is no longer in Git.
- `lunac-master\target*`, `*/target/`, `node_modules/`: regenerable build
  caches. They are intentionally left in place to keep the current build warm.

## 7. Rollback

1. Restore a repository:
   `git clone D:\cc\backups\2026-12-12-pre-reorg\<repo>\<repo>.bundle <target>`
2. Restore the dirty working tree of `lunac-master`:
   - apply `wip-tracked.patch` (and `wip-staged.patch` if non-empty);
   - restore `untracked.zip`;
   - or create a worktree from `refs/backup/wip-2026-12-12`.
3. Reverse a directory move using `_control\MOVE-LOG.md`.
4. Restore the old Cargo toolchain config from
   `backups\2026-12-12-pre-reorg\cargo-config.toml` if the shared toolchain is
   ever moved again.

## 8. Known follow-ups

- The active `lunac-master` still carries ~21 GB of Rust `target/` caches.
  Moving them to a shared `CARGO_TARGET_DIR` is optional and would require a
  clean rebuild.
- Git history still contains the removed Flutter archive blobs. Removing them
  from history requires a history rewrite and is not part of this migration.
- `lunac-rules` is archived rather than deleted; delete it only after the
  `lunac-plugins\rules` package is confirmed shipped.
