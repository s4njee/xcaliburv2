#!/usr/bin/env bash
# Put FFmpeg, libvips and the JPEG XL tools in a folder for conversion tests on Windows (Git Bash).
# Fixed versions, checked against their digests. In GitHub Actions the folders go on PATH
# for the next steps. xxplorer itself only uses what the user has installed.
#   fetch-converters.sh FOLDER
set -euo pipefail

FFMPEG=9.1
FFMPEG_SHA256=f9a83be8f97b8989a223a15e4af234accd0842bacf7c126af5a3aae759785e48
VIPS=8.19.0
VIPS_SHA256=93ec360ed025340fc50772a1cf708713c2b2f0031f79aaa56887073ec9ca49e9
JXL=0.13.0
JXL_SHA256=d97b753ffcd0f992db2ab3ef7e896a6ba425cafe8332e5e6df6376f70e2b9ada

mkdir -p "$1"
cd "$1"
fetch() { # NAME URL SHA256
  local archive="$1.${2##*.}"
  curl --fail --silent --show-error --location --retry 5 --retry-all-errors -o "$archive" "$2"
  echo "$3 *$archive" | sha256sum --check
  mkdir -p "$1"
  # Windows' tar can read ZIP and 7z archives.
  "$(cygpath "$SYSTEMROOT")/System32/tar.exe" -xf "$archive" -C "$1"
  rm "$archive"
  local executable bin
  executable=$(find "$PWD/$1" -name "$1.exe" -print -quit)
  if [[ -z $executable ]]; then
    echo "$archive did not contain $1.exe" >&2
    return 1
  fi
  bin=$(dirname "$executable")
  echo "$bin"
  if [[ -n ${GITHUB_PATH:-} ]]; then
    cygpath -w "$bin" >> "$GITHUB_PATH"
  fi
}
# The full build includes libsvtav1, which the Windows conversion tests exercise.
fetch ffmpeg "https://github.com/GyanD/codexffmpeg/releases/download/$FFMPEG/ffmpeg-$FFMPEG-full_build.zip" "$FFMPEG_SHA256"
fetch vips "https://github.com/libvips/build-win64-mxe/releases/download/v$VIPS/vips-dev-x64-all-$VIPS.zip" "$VIPS_SHA256"
# cjxl and djxl are the encoder and preview decoder used by Convert.
fetch cjxl "https://github.com/libjxl/libjxl/releases/download/v$JXL/jxl-x64-windows-static.7z" "$JXL_SHA256"
