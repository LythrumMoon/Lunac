#!/usr/bin/env bash
# scripts/build-release-v3.sh -- build the Lunac v3 (Electron) Linux release.
#
# Usage:
#   scripts/build-release-v3.sh                 # native arch, AppImage + deb
#   scripts/build-release-v3.sh --arch arm64    # run this on an ARM64 host
#   scripts/build-release-v3.sh --check         # static pre-flight only
#
# The script never kills running applications: CI containers start clean, and on
# a developer machine the live host must not be touched.
#
# ARM64 note: no cross toolchain is assumed. `--arch arm64` runs on an ARM64
# host (native runner / container); electron-builder receives --arm64 and the
# cargo release output is already the host architecture.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APPDIR="$ROOT/app-electron"
DAEMON_DIR="$ROOT/lunac-daemon"
AGENT_DIR="$ROOT/core-agent"
ARCH="x64"
CHECK_ONLY=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch)
      ARCH="${2:-}"
      shift 2
      ;;
    --check)
      CHECK_ONLY=1
      shift
      ;;
    -h|--help)
      sed -n '1,24p' "$0"
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

case "$ARCH" in
  x64|x86_64|amd64) ARCH="x64" ;;
  arm64|aarch64) ARCH="arm64" ;;
  *)
    echo "unsupported arch: $ARCH (use x64 or arm64)" >&2
    exit 2
    ;;
esac

require() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "missing required command: $1" >&2
    exit 1
  fi
}

require node
require npm
require cargo

for path in \
  "$APPDIR/package.json" \
  "$APPDIR/electron-builder.yml" \
  "$DAEMON_DIR/Cargo.toml" \
  "$AGENT_DIR/Cargo.toml" \
  "$ROOT/crates/lunac-core/src/pet/host.html"
do
  if [[ ! -e "$path" ]]; then
    echo "missing required path: $path" >&2
    exit 1
  fi
done

VERSION="$(node -p "require('$APPDIR/package.json').version")"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "package.json version is not x.y.z: $VERSION" >&2
  exit 1
fi

echo "Lunac v3 Linux build"
echo "  version: $VERSION"
echo "  arch   : $ARCH"
echo "  root   : $ROOT"

if [[ "$CHECK_ONLY" -eq 1 ]]; then
  if [[ ! -d "$APPDIR/node_modules" ]]; then
    echo "  note: node_modules is absent; the build will run npm install"
  fi
  if [[ ! -f "$APPDIR/node_modules/.bin/electron-builder" ]]; then
    echo "  note: electron-builder is not installed yet"
  fi
  echo "  check  : OK (static pre-flight only)"
  exit 0
fi

echo "[1/4] cargo build --release (lunac-daemon; core-agent is linked in)"
cargo build --release --manifest-path "$DAEMON_DIR/Cargo.toml"

for bin in "$DAEMON_DIR/target/release/lunac-daemon"; do
  if [[ ! -f "$bin" ]]; then
    echo "release binary missing: $bin" >&2
    exit 1
  fi
done

echo "[2/4] npm install/build"
cd "$APPDIR"
if [[ ! -d node_modules ]]; then
  npm install --no-audit --no-fund
fi
npm run build

echo "[3/4] electron-builder --linux AppImage deb --$ARCH"
if [[ ! -x node_modules/.bin/electron-builder ]]; then
  echo "electron-builder is not installed (npm install first)" >&2
  exit 1
fi
./node_modules/.bin/electron-builder --linux AppImage deb "--$ARCH" --publish never

echo "[4/4] verifying artifacts"
shopt -s nullglob
appimages=(release/*.AppImage)
debs=(release/*.deb)
unpacked=(release/linux-"$ARCH"-unpacked release/linux-unpacked)

if [[ ${#appimages[@]} -eq 0 ]]; then
  echo "AppImage artifact not found under $APPDIR/release" >&2
  exit 1
fi
if [[ ${#debs[@]} -eq 0 ]]; then
  echo "deb artifact not found under $APPDIR/release" >&2
  exit 1
fi

for dir in "${unpacked[@]}"; do
  if [[ -d "$dir" ]]; then
    # `agent` is no longer a separate binary: core-agent is a library of
    # lunac-daemon and runs as `lunac-daemon --agent`.
    for rel in "lunac-daemon" "resources/pet/host.html" "extensions/local"; do
      if [[ ! -e "$dir/$rel" ]]; then
        echo "packaged app is missing: $dir/$rel" >&2
        exit 1
      fi
    done
    for junk in config state cache workspace data; do
      if [[ -e "$dir/$junk" ]]; then
        echo "packaged app leaked a runtime directory: $dir/$junk" >&2
        exit 1
      fi
    done
    break
  fi
done

echo "  OK: ${appimages[0]}"
echo "  OK: ${debs[0]}"
echo "Lunac v3 Linux build complete ($VERSION, $ARCH)"
