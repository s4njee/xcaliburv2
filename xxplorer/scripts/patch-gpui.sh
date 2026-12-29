#!/usr/bin/env bash
# Vendor gpui-pre and its Linux and Windows backends (the exact version the workspace pins) into
# vendor/<crate>-<version> with xxplorer's local patches from patches/ applied. The copies are committed, and the xcalibur root
# Cargo.toml's [patch.crates-io] points every build at them, CI's included (the same arrangement as
# xs-rs's vendored netwatch; xcalibur plan.md, MONO-2).
#   ark-dnd: accept drags out of Ark (KDE's archiver), which offer a D-Bus extract service
#            instead of a file list; xx_sys::ark_dnd and Shell::drop_files do the rest.
#   link-drop: hand on links dragged from a browser; xx_sys::link_dnd reads them back. It is
#            made on top of the other two, and its name keeps it last.
#   file-drop-input: switch GPUI to pointer input for native drops after keyboard input.
#   right-to-left (Windows): Arabic and Hebrew letters go from right to left.
#   accesskit-focus (Windows): preserve activation received before the accessibility adapter starts.
#   long-paths (GPUI): the Windows application manifest opts in to long paths.
# zbus 5.19.0 gets the fix for RUSTSEC-2026-0724 the same way: a message with an unknown header field
# or flag is read, where it cut the program off from D-Bus. It goes when nothing needs zbus 5 any more.
# Rerun after bumping the GPUI family (and update the [patch] path); a patch that no longer
# applies stops the script.
#   scripts/patch-gpui.sh
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
src=${CARGO_HOME:-$HOME/.cargo}/registry/src
mkdir -p vendor
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for pinned in gpui-pre-0.3.5 gpui-pre-linux-0.3.5 gpui-pre-windows-0.3.5 zbus-5.19.0; do
    crate=${pinned%-*} version=${pinned##*-}
    dest=vendor/$pinned
    found=$(find "$src" -maxdepth 2 -type d -name "$crate-$version" -print -quit 2>/dev/null || true)
    if [[ -z "$found" ]]; then
        # The workspace's own [patch] hides the registry copy from `cargo fetch`: download it directly.
        curl -sSfL "https://static.crates.io/crates/$crate/$crate-$version.crate" | tar -xz -C "$tmp"
        found=$tmp/$crate-$version
    fi
    rm -rf "$dest"
    cp -r "$found" "$dest"
    rm -f "$dest/Cargo.lock" "$dest/.cargo_vcs_info.json" "$dest/.cargo-ok"
    for patch in patches/"$crate-$version"-*.patch; do
        patch -d "$dest" -p1 --forward --quiet < "$patch"
        echo "applied $patch"
    done
    if [[ $crate == gpui-pre ]]; then
        # The base library is vendored for its Windows manifest, not for these GIF demos.
        rm -f "$dest/examples/gif_viewer.rs" "$dest/examples/opacity.rs" \
            "$dest/examples/image/black-cat-typing.gif"
    fi
    echo "$dest is patched; the xcalibur root Cargo.toml's [patch.crates-io] points the build at it"
done
