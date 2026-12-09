#!/usr/bin/env bash
# Launch the fixture in one view/theme, place it at 1280×800 and capture it:
#   scripts/design/shoot.sh FIXTURE_DIR VIEW THEME OUT.png [SELECT [MENU_X MENU_Y]]
# With screen coordinates, right-click the item to capture its context menu.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
fix=$1 view=$2 theme=$3 out=$4
SELECT=${5:-} "$here/scripts/design/run.sh" "$fix" "$view" "$theme" >"$fix/run-$view-$theme.log" 2>&1 &
runner=$!
pid=
cleanup() {
  if [ -n "$pid" ]; then kill "$pid" 2>/dev/null || true; fi
  kill "$runner" 2>/dev/null || true
  wait "$runner" 2>/dev/null || true
}
trap cleanup EXIT
for _ in $(seq 1 50); do
  pid=$(pgrep -f -x "$fix/bin/xxplorer .*" | head -1 || true)
  [ -n "$pid" ] && break
  kill -0 "$runner" 2>/dev/null || break
  sleep 0.1
done
[ -n "$pid" ] || { cat "$fix/run-$view-$theme.log" >&2; exit 1; }
sleep 1.5
python3 "$here/spikes/dnd/drive.py" place dev.xxplorer.Xxplorer 200 150 1280 800 "$pid"
sleep 1.2
if [ "$#" -ge 7 ]; then
  python3 "$here/spikes/dnd/drive.py" rclick "$6" "$7"
fi
timeout 10s spectacle -b -n -a -o "$out"
for _ in $(seq 1 30); do [ -s "$out" ] && break; sleep 0.2; done
[ -s "$out" ]
echo "$out"
