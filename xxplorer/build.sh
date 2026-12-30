#!/usr/bin/env bash
# Build xxplorer, on Linux or a Mac. Works from any folder.
#
#   ./build.sh              release build
#   ./build.sh --debug      debug build: quicker to compile, slower to run
#   ./build.sh --install    release build, then install it for the current user
#
# On Linux it builds xxplorer, its thumbnail helper, Disk Usage (xxdu) and Disk Imager (xximg) in
# the workspace's target folder; --install is scripts/install-local.sh. On a Mac it builds
# XXplorer.app with scripts/bundle-macos.sh; --install is scripts/install-macos.sh.
# CARGO_TARGET_DIR changes where builds go.
set -euo pipefail

usage() { sed -n '2,/^set /{/^#/s/^# \{0,1\}//p;}' "$here/build.sh"; }
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

profile=release
install=
for arg in "$@"; do
  case "$arg" in
    --debug) profile=debug ;;
    --install) install=1 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "build.sh: unknown option: $arg" >&2; usage >&2; exit 2 ;;
  esac
done
if [[ -n "$install" && "$profile" == debug ]]; then
  echo "build.sh: --install installs a release build; leave out --debug." >&2
  exit 2
fi
if ! command -v cargo >/dev/null; then
  echo "build.sh: cargo isn't on the PATH. Install Rust from https://rustup.rs and open a new terminal." >&2
  exit 1
fi

# A relative CARGO_TARGET_DIR means the caller's folder, as it does for cargo.
target="${CARGO_TARGET_DIR:-$here/../target}"
mkdir -p "$target"
target="$(cd "$target" && pwd)"
export CARGO_TARGET_DIR="$target"
cd "$here"

case "$(uname -s)" in
  Linux)
    if [[ -n "$install" ]]; then exec scripts/install-local.sh; fi
    args=(--locked -p xxplorer --bins)
    if [[ "$profile" == release ]]; then args+=(--release); fi
    cargo build "${args[@]}"
    echo "Built: $target/$profile/xxplorer"
    ;;
  Darwin)
    if [[ -n "$install" ]]; then exec scripts/install-macos.sh; fi
    if [[ "$profile" == debug ]]; then
      app="$(scripts/bundle-macos.sh --debug | tail -n 1)"
    else
      app="$(scripts/bundle-macos.sh | tail -n 1)"
    fi
    echo "Built: $app"
    ;;
  *)
    echo "build.sh builds on Linux and macOS; on Windows use scripts/package-windows.ps1." >&2
    exit 1
    ;;
esac
