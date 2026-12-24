#!/usr/bin/env bash
# Vendor gpui-pre-linux (the exact version the workspace pins) into vendor/gpui-pre-linux-<version>
# with xxplorer's local patches from patches/ applied. The copy is committed, and the xcalibur root
# Cargo.toml's [patch.crates-io] points every build at it, CI's included (the same arrangement as
# xs-rs's vendored netwatch; xcalibur plan.md, MONO-2).
#   ark-dnd: accept drags out of Ark (KDE's archiver), which offer a D-Bus extract service
#            instead of a file list; xx_sys::ark_dnd and Shell::drop_files do the rest.
#   link-drop: hand on links dragged from a browser; xx_sys::link_dnd reads them back. It is
#            made on top of the other two, and its name keeps it last.
#   file-drop-input: switch GPUI to pointer input for native drops after keyboard input.
# Rerun after bumping the GPUI family (and update the [patch] path); a patch that no longer
# applies stops the script.
#   scripts/patch-gpui.sh
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
version=0.3.5
cd "$root"
dest=vendor/gpui-pre-linux-$version
src=${CARGO_HOME:-$HOME/.cargo}/registry/src
found=$(find "$src" -maxdepth 2 -type d -name "gpui-pre-linux-$version" -print -quit 2>/dev/null || true)
if [[ -z "$found" ]]; then
    # The workspace's own [patch] hides the registry copy from `cargo fetch`: download it directly.
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    curl -sSfL "https://static.crates.io/crates/gpui-pre-linux/gpui-pre-linux-$version.crate" | tar -xz -C "$tmp"
    found=$tmp/gpui-pre-linux-$version
fi
rm -rf "$dest"
mkdir -p vendor
cp -r "$found" "$dest"
rm -f "$dest/Cargo.lock" "$dest/.cargo_vcs_info.json" "$dest/.cargo-ok"
for patch in patches/gpui-pre-linux-"$version"-*.patch; do
    patch -d "$dest" -p1 --forward --quiet < "$patch"
    echo "applied $patch"
done
echo "$dest is patched; the xcalibur root Cargo.toml's [patch.crates-io] points the build at it"
