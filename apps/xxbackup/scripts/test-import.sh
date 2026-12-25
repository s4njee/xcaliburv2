#!/bin/sh
# Import what borg and restic write as tar, restore it and compare (FMT-8).
# Needs borg, restic and rsync. XXBACKUP is the program to test.
set -eu
xxbackup=${XXBACKUP:-xxbackup}
work=$(mktemp -d)
trap 'rm -rf "$work"' 0
trap 'exit 1' HUP INT TERM
export HOME="$work/home" XXB_REPO="$work/repo" XXB_CACHE_DIR="$work/cache"
export BORG_UNKNOWN_UNENCRYPTED_REPO_ACCESS_IS_OK=yes RESTIC_PASSWORD=test
mkdir -p "$HOME" "$work/in/tree/deep/er" "$work/in/tree/empty"
cd "$work/in"

printf small > tree/deep/small
head -c 20000000 /dev/urandom > tree/large
ln tree/large tree/deep/er/again
ln -s ../large tree/deep/link
ln -s nowhere tree/broken
truncate -s 30M tree/sparse
printf end >> tree/sparse
: > tree/nothing
mkfifo tree/pipe
long=$(printf '%0200d' 0)
printf long > "tree/$long"
printf byte > "$(printf 'tree/not-\377-text')"
chmod 4711 tree/deep/small
touch -d '2001-02-03 04:05:06.123456789' tree/deep/small tree/nothing
chmod 1755 tree/empty
touch -d '1969-01-02 03:04:05' tree/empty

# Nothing may differ: content, times, modes, owners or hard links.
same() {
    differences=$(rsync -anciHAX --delete "$1/" "$2/")
    [ -z "$differences" ] || { echo "$3: $differences" >&2; exit 1; }
    echo "$3: the same"
}

"$xxbackup" init --encryption off
borg init -e none "$work/borg"
borg create "$work/borg::one" tree
# This format has whole seconds only, so tar says what is right.
borg export-tar "$work/borg::one" "$work/gnu.tar"
mkdir "$work/gnu-tar"
tar -xpf "$work/gnu.tar" -C "$work/gnu-tar"
borg export-tar "$work/borg::one" - | "$xxbackup" import-tar - --host gnu
"$xxbackup" restore latest --host gnu --target "$work/gnu-out"
same "$work/gnu-tar/tree" "$work/gnu-out/tree" 'borg, GNU'

# Older versions of borg cannot write this one, which has everything.
if borg help export-tar | grep -q -e --tar-format; then
    borg export-tar --tar-format=PAX "$work/borg::one" - | "$xxbackup" import-tar - --host pax
    "$xxbackup" restore latest --host pax --target "$work/pax-out"
    same tree "$work/pax-out/tree" 'borg, PAX'
fi

restic -q -r "$work/restic" init
restic -q -r "$work/restic" backup tree
restic -q -r "$work/restic" dump latest / > "$work/restic.tar"
mkdir "$work/restic-tar"
tar -xpf "$work/restic.tar" -C "$work/restic-tar"
"$xxbackup" import-tar "$work/restic.tar" --host restic
"$xxbackup" restore latest --host restic --target "$work/restic-out"
same "$work/restic-tar/tree" "$work/restic-out/tree" restic

"$xxbackup" check --read-data
echo 'Imports passed.'
