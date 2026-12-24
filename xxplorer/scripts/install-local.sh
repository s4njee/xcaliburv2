#!/usr/bin/env bash
# Install xxplorer, Disk Usage (xxdu) and Disk Imager (xximg) for the current user under ~/.local (no root).
#
#   scripts/install-local.sh            build release, install the apps' binaries, .desktop
#                                       files and icons, and xxplorer's D-Bus service
#   scripts/install-local.sh --default  also make xxplorer the default file manager:
#                                       inode/directory, x-scheme-handler/smb and
#                                       x-scheme-handler/nfs in ~/.config/mimeapps.list, and the
#                                       org.freedesktop.FileManager1 activation file
#   scripts/install-local.sh --uninstall
#
# In a release package (scripts/package-linux.sh) it installs the binaries in bin/ instead of
# building them.
#
# Disk Imager stays out of the menus until it has been tried on real desktops; XXPLORER_IMAGER=1
# adds its .desktop file and icons, with writing turned on in it.
#
# Everything it changes is listed when it runs. Dolphin stays installed and can be made the
# default again in System Settings → Default Applications → File manager.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$ROOT/../target}")
BIN="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}"
APPS="$DATA/applications"
DBUS="$DATA/dbus-1/services"
DESKTOP=dev.xxplorer.Xxplorer.desktop
ICONS="$DATA/icons/hicolor"
ICON=apps/dev.xxplorer.Xxplorer.png
DU_DESKTOP=dev.xxplorer.DiskUsage.desktop
DU_ICON=apps/dev.xxplorer.DiskUsage.png
IMG_DESKTOP=dev.xxplorer.DiskImager.desktop
IMG_ICON=apps/dev.xxplorer.DiskImager.png
MAN="$DATA/man/man1"
METAINFO="$DATA/metainfo/dev.xxplorer.Xxplorer.metainfo.xml"
SIZES="16 22 24 32 48 64 128 256 512"
# What --default makes xxplorer the handler of; --uninstall takes them back.
DEFAULT_TYPES="inode/directory x-scheme-handler/smb x-scheme-handler/nfs"

if [ "${1:-}" = "--uninstall" ]; then
  rm -vf "$BIN/xxplorer" "$BIN/xxplorer-thumbnailer" "$BIN/xxdu" "$BIN/xximg" "$APPS/$DESKTOP" "$APPS/$DU_DESKTOP" "$APPS/$IMG_DESKTOP" "$DBUS/dev.xxplorer.Xxplorer.service" "$DBUS/org.freedesktop.FileManager1.service" "$MAN/xxplorer.1" "$MAN/xxdu.1" "$MAN/xximg.1" "$METAINFO"
  for size in $SIZES; do rm -vf "$ICONS/${size}x${size}/$ICON" "$ICONS/${size}x${size}/$DU_ICON" "$ICONS/${size}x${size}/$IMG_ICON"; done
  for type in $DEFAULT_TYPES; do
    if [ -f "$CONFIG/mimeapps.list" ] && grep -q "^$type=$DESKTOP" "$CONFIG/mimeapps.list"; then
      sed -i "\|^$type=$DESKTOP|d" "$CONFIG/mimeapps.list"
      echo "removed $type default from $CONFIG/mimeapps.list"
    fi
  done
  exit 0
fi

if [ -x "$ROOT/bin/xxplorer" ]; then
  built="$ROOT/bin"
else
  (cd "$ROOT" && cargo build --release -p xxplorer)
  built="$cargo_target/release"
fi
install -Dm755 "$built/xxplorer" "$BIN/xxplorer"
# Thumbnail helper: looked up next to the main binary.
install -Dm755 "$built/xxplorer-thumbnailer" "$BIN/xxplorer-thumbnailer"
# Disk Usage, its own app (plan-ncdu.md §9.2).
install -Dm755 "$built/xxdu" "$BIN/xxdu"
# Disk Imager, the same (plan-imager.md §9).
install -Dm755 "$built/xximg" "$BIN/xximg"
install -Dm644 "$ROOT/assets/$DESKTOP" "$APPS/$DESKTOP"
sed -i "s|^Exec=xxplorer|Exec=$BIN/xxplorer|" "$APPS/$DESKTOP"
install -Dm644 "$ROOT/assets/$DU_DESKTOP" "$APPS/$DU_DESKTOP"
sed -i "s|^Exec=xxdu|Exec=$BIN/xxdu|" "$APPS/$DU_DESKTOP"
install -Dm644 "$ROOT/docs/man/xxplorer.1" "$MAN/xxplorer.1"
install -Dm644 "$ROOT/docs/man/xxdu.1" "$MAN/xxdu.1"
install -Dm644 "$ROOT/docs/man/xximg.1" "$MAN/xximg.1"
install -Dm644 "$ROOT/assets/${METAINFO##*/}" "$METAINFO"
for size in $SIZES; do
  install -Dm644 "$ROOT/assets/icons/hicolor/${size}x${size}/$ICON" "$ICONS/${size}x${size}/$ICON"
  install -Dm644 "$ROOT/assets/icons/hicolor/${size}x${size}/$DU_ICON" "$ICONS/${size}x${size}/$DU_ICON"
done
if [ "${XXPLORER_IMAGER:-}" = 1 ]; then
  install -Dm644 "$ROOT/assets/$IMG_DESKTOP" "$APPS/$IMG_DESKTOP"
  sed -i "s|^Exec=xximg|Exec=env XXPLORER_IMAGER=1 $BIN/xximg|" "$APPS/$IMG_DESKTOP"
  for size in $SIZES; do
    install -Dm644 "$ROOT/assets/icons/hicolor/${size}x${size}/$IMG_ICON" "$ICONS/${size}x${size}/$IMG_ICON"
  done
  echo "installed: $APPS/$IMG_DESKTOP, $ICONS/*/$IMG_ICON"
fi
# Icon themes notice new files by the directory's modification time.
touch "$ICONS"
mkdir -p "$DBUS"
sed "s|@BINDIR@|$BIN|" "$ROOT/assets/dev.xxplorer.Xxplorer.service" > "$DBUS/dev.xxplorer.Xxplorer.service"
echo "installed: $BIN/xxplorer, $BIN/xxplorer-thumbnailer, $BIN/xxdu, $BIN/xximg, $APPS/$DESKTOP, $APPS/$DU_DESKTOP, $DBUS/dev.xxplorer.Xxplorer.service, $ICONS/*/$ICON, $ICONS/*/$DU_ICON, $MAN/xxplorer.1, $MAN/xxdu.1, $MAN/xximg.1, $METAINFO"

if [ "${1:-}" = "--default" ]; then
  sed "s|@BINDIR@|$BIN|" "$ROOT/assets/org.freedesktop.FileManager1.service" > "$DBUS/org.freedesktop.FileManager1.service"
  for type in $DEFAULT_TYPES; do
    if command -v xdg-mime >/dev/null; then
      xdg-mime default "$DESKTOP" "$type"
    else
      mkdir -p "$CONFIG"; touch "$CONFIG/mimeapps.list"
      grep -q '^\[Default Applications\]' "$CONFIG/mimeapps.list" || printf '[Default Applications]\n' >> "$CONFIG/mimeapps.list"
      sed -i "\|^$type=|d; /^\[Default Applications\]/a $type=$DESKTOP" "$CONFIG/mimeapps.list"
    fi
  done
  command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true
  echo "default file manager: ${DEFAULT_TYPES// /, } → $DESKTOP in $CONFIG/mimeapps.list; $DBUS/org.freedesktop.FileManager1.service"
  echo "Note: a running Dolphin keeps org.freedesktop.FileManager1 until it exits."
fi
