#!/usr/bin/env bash
# M1 end-to-end checks for single instance, --select, the watcher and org.freedesktop.FileManager1.
# Runs on a PRIVATE session bus so it never touches the desktop's Dolphin or FileManager1 owner:
#
#   cargo build -p xxplorer && dbus-run-session --config-file=scripts/e2e/session.conf -- scripts/e2e/m1-dbus-cli.sh > /tmp/m1.log 2>&1
#
# (Redirect to a file: services the private bus activates can hold a pipe open after it exits.)
# Needs a Wayland session (windows appear briefly). Exit status is the number of failures.
set -u
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$ROOT/../target}")
X="$cargo_target/debug/xxplorer"
W="$(mktemp -d)"
export XDG_STATE_HOME="$W/state"
fails=0
loc() { qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null; }
expect() {
  for _ in $(seq 1 50); do out=$(loc); grep -qP "$1" <<<"$out" && { echo "  ok"; return 0; }; sleep 0.1; done
  echo "  FAIL: wanted /$1/, got: $out"; fails=$((fails + 1))
}
mkdir -p "$W/a/sub" "$W/b"; echo x > "$W/a/one.txt"; echo y > "$W/b/two.md"

echo "1. first launch"; "$X" "$W/a" > "$W/app.log" 2>&1 & APP=$!
expect "^$W/a\t2(\t|$)"
echo "2. second launch forwards and exits"; "$X" "$W/b"; expect "^$W/b\t1(\t|$)"
echo "3. --select"; "$X" --select "$W/a/one.txt"; expect "^$W/a\t2\t$W/a/one.txt$"
echo "4. watcher create/delete"; touch "$W/a/new.txt"; expect "^$W/a\t3\t"; rm "$W/a/new.txt"; expect "^$W/a\t2\t"
echo "5. claim FileManager1 via a second launch"; "$X" --service --claim-file-manager1
owner=$(busctl --user status org.freedesktop.FileManager1 2>/dev/null | sed -n 's/^Comm=//p')
if [ "$owner" = xxplorer ]; then
  echo "  ok"
  echo "6. ShowItems"; dbus-send --session --type=method_call --dest=org.freedesktop.FileManager1 /org/freedesktop/FileManager1 \
    org.freedesktop.FileManager1.ShowItems array:string:"file://$W/b/two.md" string:""
  expect "^$W/b\t1\t$W/b/two.md$"
  echo "7. ShowFolders"; dbus-send --session --type=method_call --dest=org.freedesktop.FileManager1 /org/freedesktop/FileManager1 \
    org.freedesktop.FileManager1.ShowFolders array:string:"file://$W/a/sub" string:""
  expect "^$W/a/sub\t0"
else
  echo "  FAIL: owner is '${owner:-none}'; skipping FileManager1 calls so nothing else is activated"; fails=$((fails + 1))
fi
echo "8. shown folder deleted -> parent"; rm -rf "$W/a/sub"; expect "^$W/a\t"
kill "$APP"; wait "$APP" 2>/dev/null; rm -rf "$W"
echo "failures: $fails"; exit "$fails"
