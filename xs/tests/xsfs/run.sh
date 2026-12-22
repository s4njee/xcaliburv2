#!/usr/bin/env bash
# Gate 1 in a throwaway VM: build xsfs.ko for KVER, the server and handshake agent, test
# certificates and the C codec test, then run t_gate1.sh as the VM's init.
#
#   tests/xsfs/run.sh [KVER]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
xs=$(cd "$here/../.." && pwd)
repo=$(cd "$xs/.." && pwd)
kver=${1:-6.18.66-2-cachyos-lts}
target=${CARGO_TARGET_DIR:-$repo/target}

work=$(mktemp -d "${TMPDIR:-/tmp}/xsfs-run.XXXXXX")
trap 'rm -rf "$work"' EXIT

echo "== the C codec against the sample frames"
cc -std=gnu11 -Wall -Wextra -Werror -o "$work/golden_test" "$here/golden_test.c"
"$work/golden_test" "$here/golden"

echo "== xsfs.ko for $kver"
mkdir "$work/kernel"
cp "$xs"/kernel/Kbuild "$xs"/kernel/Makefile "$xs"/kernel/*.c "$xs"/kernel/*.h "$work/kernel/"
make -s -C "$work/kernel" KVER="$kver" W=1

echo "== xsfs-server and xsfs-tlshd"
(cd "$repo" && CARGO_TARGET_DIR="$target" cargo build -q --offline -p xsfs)

"$here/make-certs.sh" "$work/certs"

echo "== the VM"
XSFS_VM_TOOLS="$target/debug/xsfs-server $target/debug/xsfs-tlshd" \
XSFS_VM_FILES="$(echo "$work"/certs/*.pem "$work"/certs/*.key)" \
    "$here/vm.sh" "$work/kernel/xsfs.ko" "$here/t_gate1.sh" "$kver"
