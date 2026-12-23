#!/bin/sh
# Only for the trusted, single-file example in format.md §10.
set -eu
umask 077
usage() { echo "usage: restore.sh [--repo DIR] [--identity FILE] TARGET" >&2; exit 1; }
repo=.
while [ "$#" -gt 1 ]; do
    case "$1" in
        --repo) repo=$2 ;;
        --identity) : ;; # The worked example is unencrypted.
        *) usage ;;
    esac
    shift 2
done
[ "$#" -eq 1 ] || usage
case "$repo" in /*) ;; *) repo="$PWD/$repo" ;; esac
case "$1" in
    ''|--*) usage ;;
    /*) target=$1 ;;
    *) target="$PWD/$1" ;;
esac
if [ -e "$target" ] || [ -L "$target" ]; then
    echo "Destination already exists" >&2
    exit 1
fi
kit=$(cd "$(dirname "$0")" && pwd)
snap="$repo/snapshots/20261219T000000Z-0123456789abcdef"
for tool in b3sum tar mktemp mv id; do command -v "$tool" >/dev/null; done
(cd "$repo" && b3sum --check "$snap/parts.b3")
stage=$(mktemp -d "$target.XXXXXXXX")
IFS= read -r part < "$kit/parts.txt"
id=63d3234b9669aa6afbf3bd2ee64600755c6cdfb1bffb78361be53c865e449493
[ "$part" = "parts/63/$id.tar" ]
tar -xpf "$repo/$part" -C "$stage" --null -T "$kit/members/$id.lst0"
(cd "$stage" && b3sum --check "$snap/files.b3")
if [ "$(id -u)" != 1000 ] || [ "$(id -g)" != 1000 ]; then
    echo "Check ownership of hello.txt against uid/gid 1000" >&2
fi
mv "$stage" "$target"
