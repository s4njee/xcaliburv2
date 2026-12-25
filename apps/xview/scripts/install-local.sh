#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
prefix=${XVIEW_PREFIX:-"$HOME/.local"}
data=${XDG_DATA_HOME:-"$HOME/.local/share"}
bin=
pdfium=
while (($#)); do
  case $1 in
    -h|--help)
      printf '%s\n' 'Usage: install-local.sh [--bin /path/to/xview] [--pdfium /path/to/libpdfium.so]' \
        'XVIEW_PREFIX defaults to ~/.local. The desktop entry and icon go under XDG_DATA_HOME.'
      exit 0 ;;
    --bin) bin=${2:?--bin requires a path}; shift ;;
    --pdfium) pdfium=${2:?--pdfium requires a path}; shift ;;
    *) printf 'Unknown option: %s\n' "$1" >&2; exit 2 ;;
  esac
  shift
done

[[ $prefix = /* && $data = /* ]] || {
  printf '%s\n' 'XVIEW_PREFIX and XDG_DATA_HOME must be absolute.' >&2
  exit 2
}
if [[ -z $bin ]]; then
  bin=$(
    cd -- "$root"
    cargo build --locked --release -p xview --message-format=json-render-diagnostics |
      python3 -c '
import json, sys
for line in sys.stdin:
    event = json.loads(line)
    if event.get("reason") == "compiler-artifact" and event.get("executable"):
        if event["target"]["name"] == "xview" and "bin" in event["target"]["kind"]:
            print(event["executable"])
'
  )
fi
[[ -f $bin && -x $bin ]] || { printf '%s\n' 'Could not find an xview executable.' >&2; exit 1; }

id=dev.xcalibur.xview
destination=$prefix/bin/xview
library=$prefix/lib/xview/libpdfium.so
if [[ -n $pdfium && ! -f $pdfium ]]; then
  printf 'PDFium library does not exist: %s\n' "$pdfium" >&2
  exit 2
fi
pdf_mime=
if [[ -n $pdfium || -f $library ]]; then
  pdf_mime='application/pdf;'
  office=${XVIEW_OFFICE:-}
  if [[ -z $office ]]; then
    for candidate in /usr/lib/libreoffice /usr/lib64/libreoffice /opt/libreoffice; do
      if [[ -x $candidate/program/soffice ]]; then office=$candidate; break; fi
    done
  fi
  if [[ -n $office && -x $office/program/soffice ]] && command -v bwrap >/dev/null; then
    pdf_mime+='application/msword;application/vnd.openxmlformats-officedocument.wordprocessingml.document;'
  fi
fi
# HEIC, AVIF and camera RAW open only with this system's libheif and LibRaw.
extra_mime=$pdf_mime$("$bin" --photo-mime-types)
scratch=$(mktemp -d)
stage=
trap 'if [[ -n $stage ]]; then rm -f -- "$stage"; fi; rm -f -- "$scratch/$id.desktop"; rmdir -- "$scratch"' EXIT
python3 - "$root/assets/$id.desktop" "$scratch/$id.desktop" "$destination" "$extra_mime" <<'PY'
import sys
from pathlib import Path

source, target, program, extra_mime = sys.argv[1:]
if any(ord(c) < 32 or c == "=" for c in program):
    raise SystemExit("The install path cannot be represented in a desktop Exec entry.")
escaped = "".join("\\" + c if c in '\\"\x60$' else c for c in program)
escaped = escaped.replace("%", "%%").replace("\\", "\\\\")
lines = Path(source).read_text().splitlines()
lines = [
    f'Exec="{escaped}" -- %F' if line == "Exec=xview -- %F"
    else line + extra_mime if line.startswith("MimeType=")
    else line
    for line in lines if line != "TryExec=xview"
]
Path(target).write_text("\n".join(lines) + "\n")
PY

if [[ ! $bin -ef $destination ]]; then
  mkdir -p -- "$prefix/bin"
  stage=$(mktemp -- "$prefix/bin/.xview.XXXXXX")
  install -m755 -- "$bin" "$stage"
  mv -fT -- "$stage" "$destination"
fi
if [[ -n $pdfium && ! $pdfium -ef $library ]]; then
  mkdir -p -- "$prefix/lib/xview"
  stage=$(mktemp -- "$prefix/lib/xview/.libpdfium.XXXXXX")
  install -m644 -- "$pdfium" "$stage"
  mv -fT -- "$stage" "$library"
fi
install -Dm644 -- "$scratch/$id.desktop" "$data/applications/$id.desktop"
install -Dm644 -- "$root/assets/$id.svg" "$data/icons/hicolor/scalable/apps/$id.svg"
if command -v update-desktop-database >/dev/null; then update-desktop-database "$data/applications"; fi
printf 'Installed xview to %s\n' "$destination"
