#!/usr/bin/env bash
# Install or uninstall xxv for the current Linux user.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
bin="${XDG_BIN_HOME:-$HOME/.local/bin}"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
app=dev.xxv.Xxv
desktop="$data/applications/$app.desktop"
icon="$data/icons/hicolor/scalable/apps/$app.svg"
manual="$data/man/man1"
pages=("$root"/../../man/xxv.1 "$root"/../../man/xxv-*.1)

case ${1:-} in
    --uninstall)
        rm -vf -- "$bin/xxv" "$desktop" "$icon"
        for page in "${pages[@]}"; do rm -vf -- "$manual/${page##*/}"; done
        exit
        ;;
    "") ;;
    *) echo "Usage: $0 [--uninstall]" >&2; exit 2 ;;
esac

(cd "$root" && cargo build --release -p xxv)
target=$(cd "$root" && cargo metadata --no-deps --format-version=1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
install -Dvm755 "$target/release/xxv" "$bin/xxv"
mkdir -p "$(dirname "$desktop")"
python3 - "$root/assets/$app.desktop" "$desktop" "$bin/xxv" <<'PYCODE'
import sys
from pathlib import Path

source, desktop, binary = map(Path, sys.argv[1:])
# Exec expands percent codes and applies two levels of desktop-entry escaping.
command = str(binary.resolve()).replace("%", "%%")
command = "".join("\\" + ch if ch in '\\"$`' else ch for ch in command)
command = '"' + command.replace("\\", "\\\\") + '"'
desktop.write_text(source.read_text().replace("Exec=xxv\n", f"Exec={command}\n"))
PYCODE
install -Dvm644 "$root/assets/$app.svg" "$icon"
for page in "${pages[@]}"; do install -Dvm644 "$page" "$manual/${page##*/}"; done
touch "$data/icons/hicolor"
