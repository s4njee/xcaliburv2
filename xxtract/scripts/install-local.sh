#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
prefix=${XXTRACT_PREFIX:-"$HOME/.local"}
data=${XDG_DATA_HOME:-"$HOME/.local/share"}
binary=
set_default=false
while (($#)); do
  case $1 in
    --bin) binary=${2:?--bin needs a path}; shift ;;
    --default) set_default=true ;;
    --help|-h)
      printf '%s\n' 'Usage: install-local.sh [--bin /path/to/xxtract] [--default]' \
        'Install under ~/.local (XXTRACT_PREFIX overrides the executable prefix).' \
        'Desktop integration goes under XDG_DATA_HOME. --default changes MIME defaults.'
      exit 0 ;;
    *) printf 'Unknown option: %s\n' "$1" >&2; exit 2 ;;
  esac
  shift
done

if [[ -z $binary ]]; then
  (cd -- "$root" && cargo build --locked --release -p xxtract)
  binary=${CARGO_TARGET_DIR:-"$root/target"}/release/xxtract
  [[ $binary = /* ]] || binary=$root/$binary
fi
[[ $prefix = /* && $data = /* ]] || { printf '%s\n' 'The install prefix and XDG_DATA_HOME must be absolute.' >&2; exit 2; }
if $set_default; then command -v xdg-mime >/dev/null; fi
mime_types=$("$binary" --archive-mime-types)
destination=$prefix/bin/xxtract
scratch=$(mktemp -d)
trap 'find "$scratch" -maxdepth 1 -type f -delete; rmdir "$scratch"' EXIT

python3 - "$root" "$scratch" "$destination" "$mime_types" <<'PY'
import shlex, sys
from pathlib import Path

root, scratch, exe, mime = sys.argv[1:]
if any(ord(c) < 32 or c == '=' for c in exe):
    raise SystemExit('The install path cannot be represented in a desktop Exec entry.')
exe.encode('utf-8')  # Desktop entries cannot encode arbitrary Unix path bytes.
def desktop_value(value):
    return value.replace('\\', '\\\\')
escaped = ''.join('\\' + c if c in '\\"`$' else c for c in exe).replace('%', '%%')
for source in ('dev.xxtract.Xxtract.desktop', 'kio/xxtract-extract.desktop', 'kio/xxtract-compress.desktop'):
    template = Path(root, 'assets', source)
    result = []
    for line in template.read_text().splitlines():
        if line.startswith('Exec=xxtract '):
            line = 'Exec="' + desktop_value(escaped) + '" ' + line.removeprefix('Exec=xxtract ')
        elif line == 'TryExec=xxtract':
            # The installed Exec is already absolute. KService may split a
            # TryExec containing spaces and hide an otherwise valid entry.
            continue
        elif line.startswith('MimeType=') and source != 'kio/xxtract-compress.desktop':
            line = 'MimeType=' + mime
        result.append(line)
    Path(scratch, template.name).write_text('\n'.join(result) + '\n')
service = Path(root, 'assets', 'dev.xxtract.Xxtract.service').read_text()
Path(scratch, 'dev.xxtract.Xxtract.service').write_text(service.replace('Exec=xxtract\n', 'Exec=' + shlex.quote(exe) + '\n'))
PY

if [[ ! $binary -ef $destination ]]; then
  install -Dm755 -- "$binary" "$destination"
fi
install -Dm644 -- "$scratch/dev.xxtract.Xxtract.desktop" "$data/applications/dev.xxtract.Xxtract.desktop"
install -Dm644 -- "$scratch/dev.xxtract.Xxtract.service" "$data/dbus-1/services/dev.xxtract.Xxtract.service"
install -Dm644 -- "$root/assets/dev.xxtract.Xxtract.metainfo.xml" "$data/metainfo/dev.xxtract.Xxtract.metainfo.xml"
install -Dm644 -- "$root/assets/icons/dev.xxtract.Xxtract.svg" "$data/icons/hicolor/scalable/apps/dev.xxtract.Xxtract.svg"
for menu in xxtract-extract.desktop xxtract-compress.desktop; do
  install -Dm755 -- "$scratch/$menu" "$data/kio/servicemenus/$menu"
done
if command -v update-desktop-database >/dev/null; then update-desktop-database "$data/applications"; fi
if $set_default; then
  IFS=';' read -r -a types <<< "$mime_types"
  xdg-mime default dev.xxtract.Xxtract.desktop "${types[@]}"
fi
printf 'Installed xxtract to %s\n' "$destination"
