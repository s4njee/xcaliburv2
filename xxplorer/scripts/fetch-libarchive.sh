#!/usr/bin/env bash
# Fetch the libarchive source xxplorer bundles on macOS (MAC-Z1, plan §11 2026-12-16) into
# third_party/, checked against a pinned SHA-256. The Mac build compiles it into the app through
# crates/xx-archive/build.rs, because macOS's own libarchive (3.7.4) can't read RAR5 archives
# that 3.8 reads. The Windows build needs it too, since Windows has none. Linux uses the
# system's. Safe to re-run.
#
# The tarball is the release Martin Matuska signed (key 659C84C0E23EA1FA97E0B58CC040B508D63D2B36);
# the hash below was taken after that signature was checked.
set -euo pipefail
VERSION="${LIBARCHIVE_VERSION:-3.8.10}"
SHA256="${LIBARCHIVE_SHA256:-56cad765459d5ee25a3b761f90c47d99379d28297fbfb72d908880d6b875fb96}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="$ROOT/third_party/libarchive-$VERSION"

patch_rar_time() {
    [[ "$VERSION" == "3.8.10" ]] || return 0
    if ! grep -Fq 'nsec = (long)rem * 100;' "$1/libarchive/archive_read_support_format_rar.c"; then
        patch -f -d "$1" -p1 < "$ROOT/patches/libarchive-3.8.10-rar4-time.patch"
    fi
}

if [[ -f "$DEST/CMakeLists.txt" ]]; then
    patch_rar_time "$DEST"
    echo "libarchive $VERSION in $DEST"
    exit 0
fi
mkdir -p "$ROOT/third_party"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -sSfL -o "$tmp/src.tar.xz" "https://libarchive.org/downloads/libarchive-$VERSION.tar.xz"
got=$(shasum -a 256 "$tmp/src.tar.xz" 2>/dev/null || sha256sum "$tmp/src.tar.xz")
if [[ "${got%% *}" != "$SHA256" ]]; then
    echo "libarchive-$VERSION.tar.xz has SHA-256 ${got%% *}, expected $SHA256" >&2
    exit 1
fi
tar=tar
if [[ "${OSTYPE:-}" == msys* ]]; then
    # Git's tar may have no xz; Windows' own has.
    tar="$(cygpath "$SYSTEMROOT")/System32/tar.exe"
fi
"$tar" -xJf "$tmp/src.tar.xz" -C "$tmp"
patch_rar_time "$tmp/libarchive-$VERSION"
mv "$tmp/libarchive-$VERSION" "$DEST"
echo "libarchive $VERSION in $DEST"
