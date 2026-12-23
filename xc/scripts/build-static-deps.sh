#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
    printf 'Usage: %s prefix\n' "$0" >&2
    exit 2
fi
scripts=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
manifest=$scripts/static-sources.tsv
os=$(uname -s)
arch=$(uname -m)
case "$os:$arch" in
    Linux:x86_64|Linux:aarch64|Darwin:x86_64|Darwin:arm64) ;;
    *) printf 'Unsupported native build target: %s %s\n' "$os" "$arch" >&2; exit 2 ;;
esac
jobs=${XC_STATIC_JOBS:-4}
mkdir -p -- "$1"
prefix=$(CDPATH='' cd -- "$1" && pwd)
cache=${XC_STATIC_SOURCE_CACHE:-"$prefix/sources"}
mkdir -p -- "$cache"
cache=$(CDPATH='' cd -- "$cache" && pwd)
stamp=$(
    {
        cat "$manifest" "$scripts/build-static-deps.sh"
        printf '%s\n' "$os" "$arch" "${CC:-}" "${AR:-}" "${SDKROOT:-}" "${MACOSX_DEPLOYMENT_TARGET:-}"
    } | shasum -a 256 | awk '{ print $1 }'
)
if [ -f "$prefix/.xc-static-build" ] && [ "$(cat "$prefix/.xc-static-build")" = "$stamp" ]; then
    exit 0
fi

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
trap 'exit 1' HUP INT TERM
cd "$work"
while read -r sha name url; do
    case "$sha" in '#'|'') continue ;; esac
    case "$name:$os" in openssl-*:Darwin) continue ;; esac
    if [ ! -f "$cache/$name" ]; then
        curl --retry 3 -fLsS -o "$work/$name" "$url"
        printf '%s  %s\n' "$sha" "$work/$name" | shasum -a 256 -c -
        mv -- "$work/$name" "$cache/$name"
    fi
    printf '%s  %s\n' "$sha" "$cache/$name" | shasum -a 256 -c -
    tar -xf "$cache/$name"
    versioned=${name%.tar.*}
    mv -- "$versioned" "${versioned%-[0-9]*}"
done < "$manifest"

cmake_install() {
    name=$1
    source=$2
    shift 2
    cmake -S "$source" -B "$work/build/$name" \
        -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" \
        -DCMAKE_INSTALL_LIBDIR=lib -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
        -DBUILD_SHARED_LIBS=OFF -DBUILD_TESTING=OFF "$@"
    cmake --build "$work/build/$name" --parallel "$jobs"
    cmake --install "$work/build/$name"
}

cmake_install zlib "$work/zlib" -DZLIB_BUILD_SHARED=OFF -DZLIB_BUILD_TESTING=OFF
(
    cd "$work/bzip2"
    make -j"$jobs" CC="${CC:-cc}" AR="${AR:-ar}" CFLAGS="-O2 -fPIC -D_FILE_OFFSET_BITS=64" libbz2.a
    mkdir -p "$prefix/lib" "$prefix/include"
    cp libbz2.a "$prefix/lib/"
    cp bzlib.h "$prefix/include/"
)
cmake_install xz "$work/xz" -DXZ_NLS=OFF -DXZ_TOOL_XZ=OFF -DXZ_TOOL_XZDEC=OFF \
    -DXZ_TOOL_LZMADEC=OFF -DXZ_TOOL_LZMAINFO=OFF
cmake_install zstd "$work/zstd/build/cmake" -DZSTD_BUILD_SHARED=OFF -DZSTD_BUILD_PROGRAMS=OFF \
    -DZSTD_BUILD_TESTS=OFF -DZSTD_LEGACY_SUPPORT=ON
cmake_install lz4 "$work/lz4/build/cmake" -DLZ4_BUILD_CLI=OFF -DLZ4_POSITION_INDEPENDENT_LIB=ON
cmake_install expat "$work/expat" -DEXPAT_SHARED_LIBS=OFF -DEXPAT_BUILD_TOOLS=OFF \
    -DEXPAT_BUILD_EXAMPLES=OFF -DEXPAT_BUILD_TESTS=OFF -DEXPAT_BUILD_DOCS=OFF
if [ "$os" = Linux ]; then
    (
        cd "$work/openssl"
        ./config no-shared no-tests no-apps no-module no-dso -fPIC --prefix="$prefix" --libdir=lib
        make -j"$jobs" build_libs
        make install_dev
    )
    crypto_args="-DOPENSSL_ROOT_DIR=$prefix"
else
    # libarchive uses the macOS SDK's CommonCrypto interfaces.
    crypto_args=-DENABLE_OPENSSL=OFF
fi

cmake_install libarchive "$work/libarchive" \
    -DCMAKE_PREFIX_PATH="$prefix" -DOPENSSL_USE_STATIC_LIBS=ON "$crypto_args" \
    -DENABLE_LIBB2=OFF -DENABLE_LZO=OFF -DENABLE_NETTLE=OFF -DENABLE_MBEDTLS=OFF \
    -DENABLE_LIBXML2=OFF -DENABLE_ACL=OFF -DENABLE_MD=OFF \
    -DENABLE_TAR=OFF -DENABLE_CPIO=OFF -DENABLE_CAT=OFF -DENABLE_UNZIP=OFF -DENABLE_TEST=OFF
for pair in z:ZLIB_H bz2:LIBBZ2 lzma:LIBLZMA zstd:LIBZSTD lz4:LIBLZ4 expat:LIBEXPAT; do
    lib=${pair%:*}
    config=${pair#*:}
    test -f "$prefix/lib/lib$lib.a"
    grep -q "^#define HAVE_$config 1$" "$work/build/libarchive/config.h" || {
        printf 'libarchive did not enable %s\n' "$lib" >&2
        exit 1
    }
done
if [ "$os" = Linux ]; then
    grep -q '^#define HAVE_LIBCRYPTO 1$' "$work/build/libarchive/config.h"
fi
test -f "$prefix/lib/libarchive.a"
licenses=$prefix/share/xc/licenses
mkdir -p "$licenses"
cp "$work/libarchive/COPYING" "$licenses/libarchive"
cp "$work/zlib/LICENSE" "$licenses/zlib"
cp "$work/bzip2/LICENSE" "$licenses/bzip2"
cp "$work/xz/COPYING.0BSD" "$licenses/xz"
cp "$work/zstd/LICENSE" "$licenses/zstd"
cp "$work/lz4/lib/LICENSE" "$licenses/lz4"
cp "$work/expat/COPYING" "$licenses/expat"
if [ "$os" = Linux ]; then
    cp "$work/openssl/LICENSE.txt" "$licenses/openssl"
fi
printf '%s\n' "$stamp" > "$prefix/.xc-static-build"
