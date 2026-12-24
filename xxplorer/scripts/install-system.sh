#!/usr/bin/env bash
# Put a built xxplorer into a package's folder, for every user of the machine (PLAN-PKG):
#
#   cargo build --release -p xxplorer
#   scripts/install-system.sh DESTDIR
#
# The files go below DESTDIR/usr, as the paths in them expect. This is for packagers; to install
# for yourself, use install-local.sh. It doesn't make xxplorer the default file manager, which is
# each user's choice, and leaves Disk Imager out of the menus as install-local.sh does.
set -euo pipefail
if [ $# -ne 1 ] || [ -z "$1" ]; then
  echo "usage: $0 DESTDIR" >&2
  exit 2
fi
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILT="${CARGO_TARGET_DIR:-$ROOT/../target}/release"
USR="$1/usr"

# put MODE SOURCE FOLDER: BSD's install has no -D.
put() {
  mkdir -p "$3"
  install -m "$1" "$2" "$3/"
}

for program in xxplorer xxplorer-thumbnailer xxdu xximg; do
  put 755 "$BUILT/$program" "$USR/bin"
done
# pkexec runs this one as root, by the path in its policy (N16).
put 755 "$BUILT/xxplorer-mount-helper" "$USR/lib/xxplorer"
put 644 "$ROOT/assets/dev.xxplorer.mount-helper.policy" "$USR/share/polkit-1/actions"
# The administrator helper (PLAN-ADMIN) isn't part of a package: it can change any file, so each
# owner installs it themself, with install-admin-helper.sh.

for app in Xxplorer DiskUsage; do
  put 644 "$ROOT/assets/dev.xxplorer.$app.desktop" "$USR/share/applications"
  for size in 16 22 24 32 48 64 128 256 512; do
    folder="icons/hicolor/${size}x${size}/apps"
    put 644 "$ROOT/assets/$folder/dev.xxplorer.$app.png" "$USR/share/$folder"
  done
done
for page in xxplorer xxdu xximg; do
  put 644 "$ROOT/docs/man/$page.1" "$USR/share/man/man1"
done
put 644 "$ROOT/assets/dev.xxplorer.Xxplorer.metainfo.xml" "$USR/share/metainfo"

services="$USR/share/dbus-1/services"
mkdir -p "$services"
sed 's|@BINDIR@|/usr/bin|' "$ROOT/assets/dev.xxplorer.Xxplorer.service" \
  > "$services/dev.xxplorer.Xxplorer.service"
chmod 644 "$services/dev.xxplorer.Xxplorer.service"
