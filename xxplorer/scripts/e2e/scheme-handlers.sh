#!/usr/bin/env bash
# Share backlog N10: smb:// and nfs:// links open xxplorer.
#   - the .desktop file lists x-scheme-handler/smb and x-scheme-handler/nfs;
#   - scripts/install-local.sh sets them as defaults only with --default, and --uninstall takes
#     them back, leaving other apps' lines alone.
# Runs install-local.sh from a copy of the repository's script and assets, with fake binaries
# (no build), a stub cargo, and HOME and every XDG folder in a temporary directory. The owner's
# real mimeapps.list is checked to be unchanged afterwards.
#   scripts/e2e/scheme-handlers.sh
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
real="${XDG_CONFIG_HOME:-$HOME/.config}/mimeapps.list"
real_before=$(sha256sum "$real" 2>/dev/null || echo none)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
fail() { echo "FAIL $1" >&2; exit 1; }
pass() { echo "PASS $1"; }

desktop="$root/assets/dev.xxplorer.Xxplorer.desktop"
grep -q '^MimeType=.*x-scheme-handler/smb;' "$desktop" || fail "the .desktop file lists x-scheme-handler/smb"
grep -q '^MimeType=.*x-scheme-handler/nfs;' "$desktop" || fail "the .desktop file lists x-scheme-handler/nfs"
grep -q '^Exec=xxplorer %U' "$desktop" || fail "the .desktop file passes URLs (%U)"
pass "the .desktop file is the smb and nfs scheme handler"

# A copy of what install-local.sh reads, with fake binaries in place of a release build.
mkdir -p "$T/repo/scripts" "$T/repo/target/release" "$T/stubs" "$T/home" "$T/config" "$T/data" "$T/bin"
cp "$root/scripts/install-local.sh" "$T/repo/scripts/"
cp -r "$root/assets" "$T/repo/assets"
for b in xxplorer xxplorer-thumbnailer xxdu; do printf '#!/bin/sh\n' > "$T/repo/target/release/$b"; done
printf '#!/bin/sh\nexit 0\n' > "$T/stubs/cargo"
printf '#!/bin/sh\nexit 0\n' > "$T/stubs/kbuildsycoca6"
chmod +x "$T/stubs/"* "$T/repo/target/release/"*
run() {
    env -u XDG_CURRENT_DESKTOP -u KDE_FULL_SESSION -u DESKTOP_SESSION \
        HOME="$T/home" XDG_CONFIG_HOME="$T/config" XDG_DATA_HOME="$T/data" XDG_BIN_HOME="$T/bin" \
        XDG_DATA_DIRS="$T/data:/usr/share" PATH="$T/stubs:$PATH" \
        bash "$T/repo/scripts/install-local.sh" "$@" >>"$T/install.log" 2>&1
}
list="$T/config/mimeapps.list"
# Another app's choices, which must survive.
printf '[Default Applications]\ntext/plain=org.kde.kate.desktop\nx-scheme-handler/sftp=org.kde.dolphin.desktop\n' > "$list"

run
grep -q 'x-scheme-handler/smb=\|x-scheme-handler/nfs=' "$list" && fail "a plain install sets no handlers ($(cat "$list"))"
[[ -f "$T/data/applications/dev.xxplorer.Xxplorer.desktop" ]] || fail "the .desktop file is installed"
pass "a plain install leaves mimeapps.list alone"

run --default
for type in inode/directory x-scheme-handler/smb x-scheme-handler/nfs; do
    grep -q "^$type=dev.xxplorer.Xxplorer.desktop" "$list" || fail "--default sets $type ($(cat "$list"))"
done
grep -q '^text/plain=org.kde.kate.desktop' "$list" || fail "--default keeps other apps' lines"
grep -q '^x-scheme-handler/sftp=org.kde.dolphin.desktop' "$list" || fail "--default leaves sftp alone"
pass "--default makes xxplorer the smb, nfs and folder handler"

run --uninstall
grep -q 'dev.xxplorer.Xxplorer' "$list" && fail "--uninstall takes every handler back ($(cat "$list"))"
grep -q '^text/plain=org.kde.kate.desktop' "$list" || fail "--uninstall keeps other apps' lines"
grep -q '^x-scheme-handler/sftp=org.kde.dolphin.desktop' "$list" || fail "--uninstall leaves sftp alone"
pass "--uninstall removes them and keeps other apps' choices"

[[ "$(sha256sum "$real" 2>/dev/null || echo none)" == "$real_before" ]] || fail "the owner's mimeapps.list changed"
pass "the owner's mimeapps.list is untouched"
