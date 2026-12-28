#!/bin/sh
# Generate with the project. Restore in an isolated environment with stock tools.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
case ${1:-debian} in
    prepare)
        [ "$#" -ge 2 ] && [ "$#" -le 3 ] || { echo 'Usage: doomsday.sh prepare DIRECTORY [MODE]' >&2; exit 2; }
        case $2 in /*) output=$2 ;; *) output=$PWD/$2 ;; esac
        cd "$root"
        XXBACKUP_DOOMSDAY_FIXTURE="$output" XXBACKUP_DOOMSDAY_MODE="${3:-plain}" cargo test --locked -p xb-store \
            --test restore_kit write_doomsday_fixture -- --ignored --exact ;;
    debian|alpine)
        [ "$#" -le 1 ] || { echo 'Usage: doomsday.sh [debian|alpine]' >&2; exit 2; }
        distro=${1:-debian}
        work=$(mktemp -d)
        trap 'rm -rf "$work"' 0
        trap 'exit 1' HUP INT TERM
        image="xxbackup-doomsday:$distro"
        docker build -t "$image" -f "$root/tests/doomsday/Dockerfile.$distro" "$root/tests/doomsday"
        # What this source writes now, then the frozen repositories (FMT-7).
        for mode in plain zstd age auto-age rotated "$root"/tests/golden/*/*.tar; do
            case $mode in
                rotated)
                    # With another key than it was written with, and nothing left of the old one (SEC-7).
                    sh "$0" prepare "$work/$mode" auto-age
                    page=$work/$mode.identity
                    (umask 077
                        sed -n 's/^<pre id="key">\(.*\)<\/pre>$/\1/p' "$page" > "$work/old.key"
                        echo "correct horse" > "$work/password")
                    rm "$page"
                    (cd "$root" && cargo build --locked -p xxbackup)
                    tool=${CARGO_TARGET_DIR:-$root/../../target}/debug/xxbackup
                    export XXB_REPO="$work/$mode" XXB_CACHE_DIR="$work/cache"
                    "$tool" --identity "$work/old.key" key rotate --rewrite --new-password-file "$work/password"
                    "$tool" --password-file "$work/password" prune --grace 0s
                    "$tool" --password-file "$work/password" key export "$page" ;;
                *.tar)
                    frozen=$mode
                    mode=frozen-$(basename "$(dirname "$frozen")")-$(basename "$frozen" .tar)
                    mkdir "$work/$mode"
                    tar -xf "$frozen" -C "$work/$mode"
                    if [ -f "${frozen%.tar}.html" ]; then
                        cp "${frozen%.tar}.html" "$work/$mode.identity"
                    fi ;;
                *) sh "$0" prepare "$work/$mode" "$mode" ;;
            esac
            if [ -f "$work/$mode.identity" ]; then
                set -- --mount "type=bind,source=$work/$mode.identity,target=/identity,readonly"
                identity=/identity
            else
                set --
                identity=
            fi
            docker run --rm --network none --read-only --tmpfs /tmp:rw,nosuid,nodev \
                --mount "type=bind,source=$work/$mode,target=/fixture,readonly" "$@" \
                "$image" /fixture ${identity:+"$identity"}
        done
        if [ "$distro" = debian ]; then
            docker run --rm --network none --read-only --tmpfs /tmp:rw,nosuid,nodev \
                --mount "type=bind,source=$root/docs,target=/format/docs,readonly" \
                --mount "type=bind,source=$root/scripts/check-format.py,target=/format/scripts/check-format.py,readonly" \
                --entrypoint python3 "$image" /format/scripts/check-format.py
        fi ;;
    *) echo 'Usage: doomsday.sh [debian|alpine|prepare DIRECTORY [MODE]]' >&2; exit 2 ;;
esac
