#!/usr/bin/env bash
# Vendor gpui-pre-linux (the exact version Cargo.toml pins) into third_party/gpui-pre-linux,
# apply xxplorer's local patches from patches/, and point the build at it through the local,
# gitignored .cargo/config.toml (the same arrangement as mkit, plan §2.1).
#   ark-dnd: accept drags out of Ark (KDE's archiver), which offer a D-Bus extract service
#            instead of a file list; xx_sys::ark_dnd and Shell::drop_files do the rest.
#   file-drop-input: switch GPUI to pointer input for native drops after keyboard input.
# Rerun after bumping the GPUI family; a patch that no longer applies stops the script.
#   scripts/patch-gpui.sh
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
version=0.3.5
cd "$root"
cargo fetch --quiet
src=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -maxdepth 2 -type d -name "gpui-pre-linux-$version" -print -quit)
[[ -n "$src" ]] || { echo "gpui-pre-linux $version is not in the cargo registry" >&2; exit 1; }
rm -rf third_party/gpui-pre-linux
mkdir -p third_party
cp -r "$src" third_party/gpui-pre-linux
for patch in patches/gpui-pre-linux-"$version"-*.patch; do
    patch -d third_party/gpui-pre-linux -p1 --forward --quiet < "$patch"
    echo "applied $patch"
done
config=.cargo/config.toml
mkdir -p .cargo
if ! grep -q '^gpui-pre-linux = ' "$config" 2>/dev/null; then
    grep -q '^\[patch.crates-io\]' "$config" 2>/dev/null || printf '\n[patch.crates-io]\n' >> "$config"
    sed -i '/^\[patch.crates-io\]/a gpui-pre-linux = { path = "third_party/gpui-pre-linux" }' "$config"
fi
echo "third_party/gpui-pre-linux is patched; $config points the build at it"
