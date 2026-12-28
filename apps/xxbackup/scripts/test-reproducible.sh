#!/bin/sh
# Build the packages twice, from copies of the source in two folders and with two target folders, and
# compare them byte for byte (SEC-9). The second build starts from nothing, as somebody else's would.
#
#   scripts/test-reproducible.sh [core|desktop]
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
suite=$(CDPATH='' cd -- "$root/../.." && pwd)
SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git -C "$suite" log -1 --format=%ct)}
export SOURCE_DATE_EPOCH
keep=""
work=$(mktemp -d)
trap '[ -n "$keep" ] || rm -rf "$work"' 0
trap 'exit 1' HUP INT TERM

for build in one another/much/longer; do
    mkdir -p "$work/$build/source"
    tar -C "$suite" --exclude=./target --exclude=./.git --exclude=./.claude -cf - . | tar -C "$work/$build/source" -xf -
    # Times of files must not matter.
    [ "$build" = one ] || find "$work/$build/source" -type f -exec touch -d '2001-02-03 04:05:06' {} +
    CARGO_TARGET_DIR=$work/$build/target "$work/$build/source/apps/xxbackup/scripts/package-linux.sh" \
        "$work/$build/packages" "$@"
    # Room for the next one.
    rm -rf "$work/$build/target"
    (cd "$work/$build/packages" && sha256sum -- *) > "$work/$build/sums"
done
cat "$work/one/sums"
if ! diff "$work/one/sums" "$work/another/much/longer/sums"; then
    keep=1
    echo "the builds differ; they are in $work" >&2
    exit 1
fi
[ -s "$work/one/sums" ]
echo "both builds are the same"
