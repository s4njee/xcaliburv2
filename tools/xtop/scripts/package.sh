#!/usr/bin/env bash
# Build xtop for download: OUT/xtop-NAME.tar.gz with the program, its man page and completions.
# Needs nothing but the system's C library: glibc 2.28 (Debian 10, RHEL 8) on Linux, macOS 11.
#
#   package.sh linux-x86_64|linux-aarch64|macos-universal OUT
#
# Linux needs Zig and cargo-zigbuild, which link against the old glibc. It is not a static musl
# build, because xtop loads NVIDIA's library at run time.
set -euo pipefail

name=${1:?platform required}
mkdir -p "${2:?output folder required}"
out=$(cd -- "$2" && pwd)
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.."
work=$(mktemp -d "${TMPDIR:-/tmp}/xtop-package.XXXXXX")
trap 'rm -rf "$work"' EXIT
export CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=symbols
export LC_ALL=C MACOSX_DEPLOYMENT_TARGET=11.0
target=${CARGO_TARGET_DIR:-target}
package="$work/xtop-$name"
mkdir -p "$package/completions"

case "$name" in
  linux-x86_64|linux-aarch64)
    triple=${name#linux-}-unknown-linux-gnu
    cargo zigbuild --locked --release -p xtop --bin xtop --target "$triple.2.28"
    install -m755 "$target/$triple/release/xtop" "$package/xtop"
    ;;
  macos-universal)
    slices=()
    for triple in aarch64-apple-darwin x86_64-apple-darwin; do
      cargo build --locked --release -p xtop --bin xtop --target "$triple"
      slices+=("$target/$triple/release/xtop")
    done
    xcrun lipo -create "${slices[@]}" -output "$package/xtop"
    # Ad hoc: a certificate would put its owner's name in the download.
    codesign --force --sign - "$package/xtop"
    ;;
  *)
    echo "unknown platform: $name" >&2
    exit 2
    ;;
esac

cp man/xtop.1 LICENSE-APACHE LICENSE-MIT "$package/"
cp completions/bash/xtop "$package/completions/xtop.bash"
cp completions/fish/xtop.fish completions/zsh/_xtop "$package/completions/"
COPYFILE_DISABLE=1 tar --no-xattrs -C "$work" -czf "$out/xtop-$name.tar.gz" "xtop-$name"
echo "$out/xtop-$name.tar.gz"
