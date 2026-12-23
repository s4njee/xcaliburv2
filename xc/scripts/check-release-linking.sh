#!/bin/sh
set -eu

if [ "$#" -eq 0 ]; then
    printf 'Usage: %s binary [binary ...]\n' "$0" >&2
    exit 2
fi
os=$(uname -s)
for binary do
    case "$os" in
        Linux)
            dynamic=$(readelf -W --dynamic "$binary")
            dependencies=$(printf '%s\n' "$dynamic" |
                sed -n 's/^.*Shared library: \[\([^]]*\)\].*$/\1/p')
            ;;
        Darwin)
            dynamic=$(otool -L "$binary")
            dependencies=$(printf '%s\n' "$dynamic" | awk 'NR > 1 { print $1 }')
            ;;
        *) printf 'Unsupported platform: %s\n' "$os" >&2; exit 2 ;;
    esac
    for dependency in $dependencies; do
        case "$os:$dependency" in
            Linux:libc.so.6|Linux:libm.so.6|Linux:libgcc_s.so.1|Linux:libdl.so.2|Linux:libpthread.so.0|Linux:librt.so.1|Linux:ld-linux-*.so.*) ;;
            Darwin:/usr/lib/libSystem.B.dylib|Darwin:/usr/lib/libiconv.2.dylib|Darwin:/usr/lib/libc++.1.dylib|Darwin:/usr/lib/libobjc.A.dylib|Darwin:/System/Library/Frameworks/*) ;;
            *)
                printf '%s links non-system dependency %s\n' "$binary" "$dependency" >&2
                exit 1
                ;;
        esac
    done
    printf '%s\n%s\n' "$binary" "$dependencies"
done
