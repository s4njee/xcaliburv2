#!/usr/bin/env bash
# Build one release slice against the same pinned C libraries used by the C++ xs.
set -euo pipefail

target=${1:?Rust target triple required}
output=${2:?output path required}
output=$(cd -- "$(dirname -- "$output")" && pwd)/$(basename -- "$output")
# Without the owner's public keys (K20) the binary works, but refuses to download releases itself.
if [[ -n "${XS_RS_RELEASE_KEY_DIR:-}" ]]; then
  XS_RS_RELEASE_KEY_DIR=$(cd -- "$XS_RS_RELEASE_KEY_DIR" && pwd)
  export XS_RS_RELEASE_KEY_DIR
elif [[ "${XS_RS_ALLOW_NO_KEYS:-}" == 1 ]]; then
  unset XS_RS_RELEASE_KEY_DIR
else
  echo "Set XS_RS_RELEASE_KEY_DIR to the two trusted release public keys, or XS_RS_ALLOW_NO_KEYS=1" >&2
  exit 2
fi
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
workspace=$(cd -- "$repo/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/xs-native.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/lib"
cd "$repo"

revision=$(git -C "$workspace" rev-parse HEAD)
source_state=clean
if [[ -n $(git -C "$workspace" status --porcelain) ]]; then source_state=dirty; fi
export SOURCE_DATE_EPOCH=$(git -C "$workspace" log -1 --format=%ct "$revision")
export XS_RS_GIT_HASH=${revision:0:12}
if [[ "$source_state" == dirty ]]; then XS_RS_GIT_HASH+=-dirty; fi
export LC_ALL=C TZ=UTC ZERO_AR_DATE=1 CARGO_INCREMENTAL=0
export CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=symbols
target_dir=${CARGO_TARGET_DIR:-"$repo/rs/target"}
mkdir -p "$target_dir"
export CARGO_TARGET_DIR=$(cd -- "$target_dir" && pwd)
cargo_home=${CARGO_HOME:-"$HOME/.cargo"}
remap=("--remap-path-prefix=$workspace=/src/xcalibur" "--remap-path-prefix=$work=/build/xs"
       "--remap-path-prefix=$cargo_home=/cargo" "--remap-path-prefix=$CARGO_TARGET_DIR=/target")
export CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; printf '%s' "${remap[*]}")
cflags_map="-ffile-prefix-map=$workspace=/src/xcalibur -ffile-prefix-map=$work=/build/xs -ffile-prefix-map=$cargo_home=/cargo -ffile-prefix-map=$CARGO_TARGET_DIR=/target"
export "CFLAGS_${target//-/_}=$cflags_map"

cflags=(-O2)
cmake_platform=()
cargo_action=build
archiver=(ar)
sdk=""
case "$target" in
  x86_64-unknown-linux-musl|aarch64-unknown-linux-musl)
    arch=${target%%-*}
    export XS_ZIG_TARGET="$arch-linux-musl"
    zig_version=$(zig version)
    [[ "$zig_version" == 0.17.1 ]] || { echo "xs releases require Zig 0.17.1, found $zig_version" >&2; exit 2; }
    c_compiler="$work/zig-cc"
    printf '%s\n' '#!/bin/sh' 'exec zig cc -target "$XS_ZIG_TARGET" -mcpu=baseline "$@"' > "$c_compiler"
    printf '%s\n' '#!/bin/sh' 'exec zig ar "$@"' > "$work/zig-ar"
    printf '%s\n' '#!/bin/sh' 'exec zig ranlib "$@"' > "$work/zig-ranlib"
    chmod +x "$c_compiler" "$work/zig-ar" "$work/zig-ranlib"
    archiver=(zig ar)
    cargo_action=zigbuild
    cmake_platform+=(-DCMAKE_SYSTEM_NAME=Linux "-DCMAKE_SYSTEM_PROCESSOR=$arch"
                     -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY
                     "-DCMAKE_AR=$work/zig-ar" "-DCMAKE_RANLIB=$work/zig-ranlib")
    ;;
  x86_64-apple-darwin|aarch64-apple-darwin)
    c_compiler=clang
    arch=x86_64
    if [[ "$target" == aarch64-* ]]; then arch=arm64; fi
    export MACOSX_DEPLOYMENT_TARGET=11.0
    sdk=$(xcrun --sdk macosx --show-sdk-version)
    cflags+=(-arch "$arch" "-mmacosx-version-min=$MACOSX_DEPLOYMENT_TARGET")
    cmake_platform+=("-DCMAKE_OSX_ARCHITECTURES=$arch" "-DCMAKE_OSX_DEPLOYMENT_TARGET=$MACOSX_DEPLOYMENT_TARGET")
    ;;
  *)
    echo "Unsupported release target: $target" >&2
    exit 2
    ;;
esac

archives=(zstd-1.5.7.tar.gz xxhash-0.8.3.tar.gz)
python3 - "${archives[@]}" <<'PY'
import hashlib
import json
from pathlib import Path
import sys

vendor = Path("third_party")
manifest = json.loads((vendor / "manifest.json").read_text())
for name in sys.argv[1:]:
    if hashlib.sha256((vendor / name).read_bytes()).hexdigest() != manifest[name]["sha256"]:
        sys.exit(f"Checksum mismatch: {name}")
PY

for archive in "${archives[@]}"; do tar -xzf "third_party/$archive" -C "$work"; done
cmake -S "$work/zstd-1.5.7/build/cmake" -B "$work/zstd-build" \
  -G 'Unix Makefiles' "-DCMAKE_C_COMPILER=$c_compiler" "-DCMAKE_C_FLAGS=$cflags_map" -DCMAKE_BUILD_TYPE=Release \
  -DZSTD_BUILD_STATIC=ON -DZSTD_BUILD_SHARED=OFF -DZSTD_BUILD_PROGRAMS=OFF \
  -DZSTD_BUILD_TESTS=OFF -DZSTD_LEGACY_SUPPORT=OFF -DZSTD_DISABLE_ASM=ON \
  -DZSTD_MULTITHREAD_SUPPORT=OFF ${cmake_platform[@]+"${cmake_platform[@]}"}
cmake --build "$work/zstd-build" --target libzstd_static --parallel 4
cp "$work/zstd-build/lib/libzstd.a" "$work/lib/"

"$c_compiler" "${cflags[@]}" "-ffile-prefix-map=$work=/build/xs" -c "$work/xxHash-0.8.3/xxhash.c" -o "$work/xxhash.o"
"${archiver[@]}" rcs "$work/lib/libxxhash.a" "$work/xxhash.o"

export XS_RS_STATIC_LIB_DIR="$work/lib"
cargo "$cargo_action" --release --locked --manifest-path "$workspace/Cargo.toml" -p xs --target "$target"
install -m 755 "$CARGO_TARGET_DIR/$target/release/xs" "$output"
python3 "$repo/rs/scripts/release-build-record.py" "$workspace" "$output" "$target" "$revision" "$source_state" "$sdk"
