#!/usr/bin/env bash
# Put FFmpeg and libvips for Windows in a folder, for tests that convert real files there (Git
# Bash). Fixed versions, checked against their digests. In GitHub Actions the folder goes on PATH
# for the next steps. xxplorer itself only uses what the user has installed.
#   fetch-converters.sh FOLDER
set -euo pipefail

FFMPEG=9.1
FFMPEG_SHA256=b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd
VIPS=8.19.0
VIPS_SHA256=93ec360ed025340fc50772a1cf708713c2b2f0031f79aaa56887073ec9ca49e9

mkdir -p "$1"
cd "$1"
fetch() { # NAME URL SHA256
  curl --fail --silent --show-error --location --retry 5 --retry-all-errors -o "$1.zip" "$2"
  echo "$3 *$1.zip" | sha256sum --check
  mkdir -p "$1"
  # Git Bash has no unzip, and its own tar reads no zip files. Windows' does.
  "$(cygpath "$SYSTEMROOT")/System32/tar.exe" -xf "$1.zip" -C "$1"
  rm "$1.zip"
  local bin
  bin=$(dirname "$(find "$PWD/$1" -name "$1.exe" -print -quit)")
  echo "$bin"
  if [[ -n ${GITHUB_PATH:-} ]]; then
    cygpath -w "$bin" >> "$GITHUB_PATH"
  fi
}
fetch ffmpeg "https://github.com/GyanD/codexffmpeg/releases/download/$FFMPEG/ffmpeg-$FFMPEG-essentials_build.zip" "$FFMPEG_SHA256"
fetch vips "https://github.com/libvips/build-win64-mxe/releases/download/v$VIPS/vips-dev-x64-all-$VIPS.zip" "$VIPS_SHA256"
