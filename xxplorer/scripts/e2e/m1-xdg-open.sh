#!/usr/bin/env bash
# M1 exit check: `xdg-open <folder>` and a browser's "Show in folder" land in xxplorer.
# Uses a throwaway XDG config/data/cache where xxplorer is the inode/directory default, on a
# PRIVATE session bus — the desktop's mimeapps.list, ksycoca cache and Dolphin are untouched.
#
#   cargo build -p xxplorer && dbus-run-session --config-file=scripts/e2e/session.conf -- scripts/e2e/m1-xdg-open.sh > /tmp/m1x.log 2>&1
set -u
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$ROOT/../target}")
X="$cargo_target/debug/xxplorer"
W="$(mktemp -d)"
fails=0
export XDG_DATA_HOME=$W/data XDG_CONFIG_HOME=$W/config XDG_CACHE_HOME=$W/cache XDG_STATE_HOME=$W/state
mkdir -p "$XDG_DATA_HOME/applications" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" "$W/Downloads" "$W/Other"
echo hi > "$W/Downloads/report.pdf"
sed "s|^Exec=xxplorer|Exec=$X|" "$ROOT/assets/dev.xxplorer.Xxplorer.desktop" > "$XDG_DATA_HOME/applications/dev.xxplorer.Xxplorer.desktop"
printf '[Default Applications]\ninode/directory=dev.xxplorer.Xxplorer.desktop\n' > "$XDG_CONFIG_HOME/mimeapps.list"
cp "$HOME/.config/kdeglobals" "$XDG_CONFIG_HOME/" 2>/dev/null
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 --noincremental >/dev/null 2>&1
loc() { qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null; }
instance_pid() {
  busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
    GetConnectionUnixProcessID s dev.xxplorer.Xxplorer 2>/dev/null | sed -n 's/^u //p'
}
expect() {
  for _ in $(seq 1 80); do out=$(loc); grep -qP "$1" <<<"$out" && { echo "  ok"; return 0; }; sleep 0.1; done
  echo "  FAIL: wanted /$1/, got: $out"; fails=$((fails + 1))
}
echo "default for inode/directory: $(xdg-mime query default inode/directory)"
echo "1. xdg-open a folder with nothing running"; xdg-open "$W/Downloads"; expect "^$W/Downloads\t1(\t|$)"
APP=$(instance_pid)
echo "2. Show in folder (FileManager1.ShowItems)"; "$X" --service --claim-file-manager1
if [ "$(busctl --user status org.freedesktop.FileManager1 2>/dev/null | sed -n 's/^Comm=//p')" = xxplorer ]; then
  dbus-send --session --type=method_call --dest=org.freedesktop.FileManager1 /org/freedesktop/FileManager1 \
    org.freedesktop.FileManager1.ShowItems array:string:"file://$W/Downloads/report.pdf" string:""
  expect "^$W/Downloads\t1\t$W/Downloads/report.pdf$"
else
  echo "  FAIL: FileManager1 not owned by xxplorer"; fails=$((fails + 1))
fi
echo "3. xdg-open reuses the instance"; xdg-open "$W/Other"; expect "^$W/Other\t0"
[ -n "$APP" ] && [ "$(instance_pid)" = "$APP" ] && echo "  ok: same instance on private bus" || { echo "  FAIL: private-bus owner changed"; fails=$((fails + 1)); }
[ -n "${APP:-}" ] && kill "$APP"; rm -rf "$W"
echo "failures: $fails"; exit "$fails"
