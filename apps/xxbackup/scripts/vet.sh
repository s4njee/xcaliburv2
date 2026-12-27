#!/bin/sh
# Check who has reviewed the libraries in xxbackup's programs (SEC-9), with cargo-vet:
#
#   scripts/vet.sh [COMMAND OF cargo vet [ARGUMENTS]]
#
# Without arguments it checks. The list is in supply-chain/, and README.md there says how to keep it. Only
# the programs that xxbackup ships count: tests, and the other projects of the suite, do not.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
# A filter takes packages away before the graph is walked from the members that are left, so the members
# that the four use have to stay. Those are found with cargo tree.
members=$(cd "$root" && cargo tree --locked --workspace --depth 0 --prefix none --format '{p}' | awk 'NF { print $1 }' | sort -u)
used=$(cd "$root" && cargo tree --locked --target all --edges normal,build --prefix none --format '{p}' \
    -p xxbackup -p xxbackupd -p xxbackup-desktop -p xxbackup-tray | awk 'NF { print $1 }' | sort -u)
away=""
for member in $members; do
    echo "$used" | grep -qx -- "$member" || away="$away${away:+,}name($member)"
done
[ $# -gt 0 ] || set -- check
command=$1
shift
exec cargo vet "$command" --manifest-path "$root/../../Cargo.toml" --store-path "$root/supply-chain" \
    --no-all-features --filter-graph "exclude(any(is_dev_only(true),$away))" "$@"
