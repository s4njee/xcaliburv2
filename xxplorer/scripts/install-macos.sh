#!/usr/bin/env bash
# Build XXplorer.app and install it, replacing the one there (MAC-P7). Run on a Mac.
#
#   scripts/install-macos.sh                  build a release bundle and install it
#   scripts/install-macos.sh --debug          the same with a debug build
#   scripts/install-macos.sh --from APP       install a bundle that is already built
#
# It goes into ~/Applications, or XXPLORER_APP_DIR. The new app is copied in beside the old
# one and has to start (`--version`) before it takes the old one's place; the old one then
# goes to the Trash, so it can be put back. If anything fails, the old app stays where it was.
# A copy of xxplorer that is running keeps running the old version until it is quit.
set -euo pipefail

if [[ $(uname -s) != Darwin ]]; then
    echo "install-macos.sh installs the Mac app; on Linux use install-local.sh." >&2
    exit 1
fi
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"

build_args=()
from=""
case "${1:-}" in
    --debug) build_args=(--debug) ;;
    --from)
        from="${2:?--from needs a path to XXplorer.app}"
        [[ -d "$from/Contents/MacOS" ]] || { echo "Not an app bundle: $from" >&2; exit 2; }
        ;;
    "") ;;
    *) echo "Usage: $0 [--debug | --from APP]" >&2; exit 2 ;;
esac

folder="${XXPLORER_APP_DIR:-$HOME/Applications}"
mkdir -p "$folder"
folder="$(cd "$folder" && pwd)"
app="$folder/XXplorer.app"

if [[ -z "$from" ]]; then
    target="${CARGO_TARGET_DIR:-$root/target}"
    mkdir -p "$target"
    built="$(mktemp -d "$target/install-macos.XXXXXX")"
    trap 'rm -rf -- "$built"' EXIT
    "$here/bundle-macos.sh" ${build_args[@]+"${build_args[@]}"} "$built" >/dev/null
    from="$built/XXplorer.app"
fi

# Copied in beside the old one first: on the same disk the swap is two renames.
incoming="$(mktemp -d "$folder/.XXplorer-incoming.XXXXXX")"
cleanup_incoming() { [[ -n "${incoming:-}" && -d "$incoming" ]] && rm -rf -- "$incoming"; }
trap 'cleanup_incoming; [[ -n "${built:-}" ]] && rm -rf -- "$built"' EXIT
ditto "$from" "$incoming/XXplorer.app"
codesign --verify --deep --strict "$incoming/XXplorer.app"
if ! version="$("$incoming/XXplorer.app/Contents/MacOS/xxplorer" --version 2>&1)"; then
    echo "The new app doesn't start, so the installed one stays:" >&2
    printf '%s\n' "$version" >&2
    exit 1
fi

if [[ -e "$app" ]]; then
    # The Trash gets it under a name of its own, as Finder would name a second copy.
    trash="$HOME/.Trash"
    mkdir -p "$trash"
    old="$trash/XXplorer $(date +%Y-%m-%d\ %H.%M.%S).app"
    mv "$app" "$incoming/previous.app"
    if ! mv "$incoming/XXplorer.app" "$app"; then
        mv "$incoming/previous.app" "$app"
        echo "Couldn't put the new app in place; the old one is back." >&2
        exit 1
    fi
    mv "$incoming/previous.app" "$old"
    echo "The old app is in the Trash: $old"
else
    mv "$incoming/XXplorer.app" "$app"
fi

# So Finder's Services, Open With and the Dock see the new Info.plist at once.
if [[ -z "${XXPLORER_APP_DIR:-}" ]]; then
    /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app" || true
    /System/Library/CoreServices/pbs -update || true
fi
echo "Installed $version: $app"
if pgrep -f "$app/Contents/MacOS/xxplorer" >/dev/null; then
    echo "xxplorer is running the old version: quit it and open it again."
fi
