#!/bin/sh
# Generate with the project. Restore in an isolated environment with stock tools.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
case ${1:-debian} in
    prepare)
        [ "$#" -eq 2 ] || { echo 'Usage: doomsday.sh prepare DIRECTORY' >&2; exit 2; }
        case $2 in /*) output=$2 ;; *) output=$PWD/$2 ;; esac
        cd "$root"
        XXBACKUP_DOOMSDAY_FIXTURE="$output" cargo test --locked -p xb-store \
            --test restore_kit write_doomsday_fixture -- --ignored --exact ;;
    debian|alpine)
        [ "$#" -le 1 ] || { echo 'Usage: doomsday.sh [debian|alpine]' >&2; exit 2; }
        distro=${1:-debian}
        work=$(mktemp -d)
        trap 'rm -rf "$work"' 0
        trap 'exit 1' HUP INT TERM
        sh "$0" prepare "$work/repo"
        image="xxbackup-doomsday:$distro"
        docker build -t "$image" -f "$root/tests/doomsday/Dockerfile.$distro" "$root/tests/doomsday"
        docker run --rm --network none --read-only --tmpfs /tmp:rw,nosuid,nodev \
            --mount "type=bind,source=$work/repo,target=/fixture,readonly" "$image" /fixture
        if [ "$distro" = debian ]; then
            docker run --rm --network none --read-only --tmpfs /tmp:rw,nosuid,nodev \
                --mount "type=bind,source=$root/docs,target=/format/docs,readonly" \
                --mount "type=bind,source=$root/scripts/check-format.py,target=/format/scripts/check-format.py,readonly" \
                --entrypoint python3 "$image" /format/scripts/check-format.py
        fi ;;
    *) echo 'Usage: doomsday.sh [debian|alpine|prepare DIRECTORY]' >&2; exit 2 ;;
esac
