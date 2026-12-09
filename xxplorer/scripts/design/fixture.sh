#!/usr/bin/env bash
# Build the design's sample data (design/Main.dc.html `FILES`, `HOME`) as a fake home directory:
#   scripts/design/fixture.sh OUT_DIR HOME_PATH
# OUT_DIR/home becomes HOME_PATH inside scripts/design/run.sh's private namespace, so paths read
# "/home/<you>/Projects" as in the mock. Big files are sparse (no disk use).
set -euo pipefail
out=$1
home_path=$2
h="$out/home"
rm -rf "$h"
mkdir -p "$h"/{Desktop,Documents,Downloads,Music,Pictures,Videos,Projects}
mkdir -p "$h/.local/share/Trash/files" "$h/.local/state/xxplorer" "$h/.config"
p="$h/Projects"

folder() { # name items "date"
  mkdir -p "$p/$1"
  for i in $(seq 1 "$2"); do : > "$p/$1/item$i"; done
  touch -d "$3" "$p/$1"
}
folder hearth 14 "2026-11-20 21:14"
folder xsync 22 "2026-11-12 09:02"
folder mkit 61 "2026-10-01 17:40"
folder k8s-study 9 "2026-09-03 11:26"
folder rover-vlm 17 "2026-08-23 19:05"

file() { # name bytes "date" [mode]
  truncate -s "$2" "$p/$1"
  touch -d "$3" "$p/$1"
  chmod "${4:-644}" "$p/$1"
}
printf '[package]\nname = "hearth"\n' > "$p/Cargo.toml"
file Cargo.toml 1200 "2026-11-21 08:12"
printf '# hearth\n' > "$p/README.md"
file README.md 4800 "2026-11-21 08:15"
file hearth-demo.mp4 182400000 "2026-11-18 22:47"
file sidebar-ref.png 2100000 "2026-11-17 14:03"
file backup-2026-11.tar.zst 3400000000 "2026-11-01 03:00" 600

# The design's sidebar: Places (Recent … Trash) and one saved host.
places() {
  local href=$1 title=$2 icon=$3
  printf ' <bookmark href="%s"><title>%s</title><info><metadata owner="http://freedesktop.org"><bookmark:icon name="%s"/></metadata></info></bookmark>\n' \
    "$href" "$title" "$icon"
}
{
  echo '<?xml version="1.0" encoding="UTF-8"?>'
  echo '<!DOCTYPE xbel>'
  echo '<xbel xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks">'
  places "recentlyused:/files" Recent document-open-recent
  places "file://$home_path" Home user-home
  places "file://$home_path/Desktop" Desktop user-desktop
  places "file://$home_path/Documents" Documents folder-documents
  places "file://$home_path/Downloads" Downloads folder-download
  places "file://$home_path/Pictures" Pictures folder-pictures
  places "file://$home_path/Videos" Videos folder-videos
  places "file://$home_path/Projects" Projects folder
  places "trash:/" Trash user-trash
  places "sftp://mars/" mars network-server
  echo '</xbel>'
} > "$h/.local/share/user-places.xbel"
echo "fixture ready: $h"
