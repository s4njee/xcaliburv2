#!/bin/sh
# Test backups from file system snapshots on file systems in image files, in a privileged
# container. XXBACKUP_LINUX is the program to test. Linux can do without it and builds one.
# btrfs is real. For LVM the volume is an ordinary loop device with ext4 and stand-ins for the LVM
# tools, because few container hosts have thin volumes. ZFS is not tested.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
if [ "${1:-}" != inside ]; then
    program=${XXBACKUP_LINUX:-}
    if [ -z "$program" ]; then
        [ "$(uname -s)" = Linux ] || { echo "set XXBACKUP_LINUX to a Linux build of xxbackup" >&2; exit 1; }
        (cd "$root" && cargo build --locked -p xxbackup)
        program=${CARGO_TARGET_DIR:-$root/../../target}/debug/xxbackup
    fi
    docker build -q -t xxbackup-fs - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends btrfs-progs e2fsprogs
DOCKER
    exec docker run --rm --privileged --name "xxbackup-fs-$$" \
        -v "$(cd "$(dirname "$program")" && pwd)/$(basename "$program"):/usr/local/bin/xxbackup:ro" \
        -v "$root/scripts/test-fs-snapshot.sh:/test.sh:ro" xxbackup-fs sh /test.sh inside
fi

[ -f /.dockerenv ] || { echo "this part belongs in the container" >&2; exit 1; }
work=/work
mkdir -p $work/mnt $work/bin
writer=
loop=
cleanup() {
    [ -z "$writer" ] || kill "$writer" 2>/dev/null || true
    umount $work/mnt $work/thin 2>/dev/null || true
    [ -z "$loop" ] || losetup -d "$loop" 2>/dev/null || true
}
trap cleanup 0
trap 'exit 1' HUP INT TERM
fail() { echo "FAILED: $*" >&2; exit 1; }
export XXB_REPO=$work/repo XXB_CACHE_DIR=$work/cache
xxbackup init --encryption off -q

truncate -s 2G $work/btrfs.img
mkfs.btrfs -q $work/btrfs.img
mount -o loop $work/btrfs.img $work/mnt
btrfs -q subvolume create $work/mnt/data
btrfs -q subvolume create $work/mnt/data/inner
data=$work/mnt/data
mkdir "$data/files" "$data/skipped"
echo inner > "$data/inner/file"
echo no > "$data/skipped/file"
for n in $(seq 1000 1999); do echo 0 > "$data/files/$n"; done
head -c 200000000 /dev/urandom > "$data/large"

# Writes each round into the first file and then into the last. In one moment they differ by one at
# most. A single thread reads the large file between them.
echo 0 > "$data/a-first"
echo 0 > "$data/z-last"
(
    round=1
    while :; do
        for name in a-first z-last; do echo $round > "$data/new"; mv "$data/new" "$data/$name"; done
        round=$((round + 1))
    done
) &
writer=$!
one_moment() {
    first=$(cat "$1/a-first") last=$(cat "$1/z-last")
    echo "round $first and $last"
    [ "$first" -gt 0 ] && [ $((first - last)) -ge 0 ] && [ $((first - last)) -le 1 ]
}
left() { btrfs subvolume list $work/mnt | grep -c xxbackup || true; }
sleep 2

# Without a snapshot they are from different moments, or this test would prove nothing.
xxbackup backup "$data" --threads 1 --exclude skipped --files-cache off -q || [ $? = 3 ]
xxbackup restore latest --target $work/live -q
! one_moment "$work/live$data" || fail "the writer is too slow for this test"

code=0
xxbackup backup "$data" --threads 1 --files-cache off --exclude skipped --fs-snapshot btrfs 2> $work/err || code=$?
cat $work/err
[ $code = 3 ] || fail "the inner subvolume is missing without a warning ($code)"
grep -q "data/inner.*another file system" $work/err || fail "no word about the inner subvolume"
[ "$(grep -c "another file system" $work/err)" = 1 ] || fail "too many warnings"
[ "$(left)" = 0 ] || fail "a snapshot is left after success"
xxbackup restore latest --target $work/out -q
one_moment "$work/out$data" || fail "the files are from different moments"
[ ! -e "$work/out$data/skipped" ] || fail "the excluded directory is there"
cmp "$data/large" "$work/out$data/large"
! ls -A "$work/out$data" | grep xxbackup || fail "the snapshot has itself"
echo "ok: one moment, original paths"

# Named as well, the inner subvolume comes from its own snapshot. What did not change is not read.
xxbackup backup "$data" "$data/inner" --threads 1 --files-cache off --exclude skipped --fs-snapshot auto --json > $work/events
rm -rf $work/out
xxbackup restore latest --target $work/out -q
[ "$(cat "$work/out$data/inner/file")" = inner ] || fail "the inner file is missing"
one_moment "$work/out$data" || fail "the files are from different moments"
[ "$(left)" = 0 ] || fail "a snapshot is left after two sources"
kill $writer; wait $writer 2>/dev/null || true; writer=
sleep 3
xxbackup backup "$data" "$data/inner" --exclude skipped --fs-snapshot btrfs -q
xxbackup backup "$data" "$data/inner" --exclude skipped --fs-snapshot btrfs --json > $work/events
# Files that come from the cache are not announced.
grep -q entry_started $work/events || fail "no events"
! grep entry_started $work/events | grep -q "data/large" || fail "a file was read again"
echo "ok: inner subvolume, files cache"

# The repository is left out of its own backup, in a snapshot too.
xxbackup --repo "$data/repo" init --encryption off -q
xxbackup --repo "$data/repo" backup "$data" --exclude inner --fs-snapshot btrfs -q
! xxbackup --repo "$data/repo" ls latest "$data" | grep -q "/repo$" || fail "the repository is in its backup"
rm -rf "$data/repo"
echo "ok: the repository is left out"

# A failure and a cancelled backup clean up as well.
mkdir $work/broken
XXB_REPO=$work/broken xxbackup init --encryption off -q
mkdir -p $work/broken/parts
mount -t tmpfs -o size=1M none $work/broken/parts
code=0; xxbackup --repo $work/broken backup "$data" --fs-snapshot btrfs -q 2> $work/err || code=$?
grep -qi "space" $work/err && [ $code = 1 ] || fail "a full disk: $code $(cat $work/err)"
umount $work/broken/parts
[ "$(left)" = 0 ] || fail "a snapshot is left after a failure"
xxbackup backup "$data" --fs-snapshot btrfs --files-cache off --standalone --limit-upload 1M -q &
job=$!
for _ in $(seq 200); do [ "$(left)" = 1 ] && break; sleep 0.05; done
[ "$(left)" = 1 ] || fail "the backup took no snapshot"
kill -INT $job
wait $job && fail "a cancelled backup succeeded"
[ "$(left)" = 0 ] || fail "a snapshot is left after a cancelled backup"
echo "ok: cleaned up after failure and cancel"

# What a killed backup leaves is named.
xxbackup backup "$data" --fs-snapshot btrfs --files-cache off --standalone --limit-upload 1M -q &
job=$!
for _ in $(seq 200); do [ "$(left)" = 1 ] && break; sleep 0.05; done
kill -9 $job; wait $job 2>/dev/null || true
xxbackup backup "$data" --exclude inner --fs-snapshot btrfs 2> $work/err || true
grep -q "an earlier backup was killed" $work/err || fail "no word about the snapshot of a killed backup"
[ "$(left)" = 1 ] || fail "only the old snapshot should be there"
echo "ok: old snapshots are named"

# LVM: the stand-ins copy the device.
mkdir $work/thin
truncate -s 64M $work/ext4.img
mkfs.ext4 -q $work/ext4.img
loop=$(losetup -f --show $work/ext4.img)
mount "$loop" $work/thin
echo before > $work/thin/file
major=$((0x$(stat -c %t "$loop"))) minor=$((0x$(stat -c %T "$loop")))
cat > $work/bin/lvs <<SH
#!/bin/sh
echo "  $major|$minor|vg|data|pool"
SH
cat > $work/bin/lvcreate <<SH
#!/bin/sh
set -e
[ "\$1 \$2 \$3 \$4 \$6" = "--snapshot --setactivationskip n --name vg/data" ]
fsfreeze -f $work/thin
cp $work/ext4.img $work/copy.img
fsfreeze -u $work/thin
mkdir -p /dev/vg
ln -s "\$(losetup -r -f --show $work/copy.img)" "/dev/vg/\$5"
echo later > $work/thin/file
SH
cat > $work/bin/lvremove <<SH
#!/bin/sh
set -e
[ "\$1" = --yes ]
losetup -d "\$(readlink "/dev/\$2")"
rm "/dev/\$2" $work/copy.img
SH
chmod +x $work/bin/*
PATH=$work/bin:$PATH xxbackup backup $work/thin --fs-snapshot lvm -q
rm -rf $work/out
xxbackup restore latest --target $work/out -q
[ "$(cat $work/out$work/thin/file)" = before ] || fail "the file is not from the snapshot"
[ -z "$(ls /dev/vg)" ] || fail "the volume is left"
! ls /tmp | grep -q xxbackup-lvm || fail "the mount point is left"
! grep -q xxbackup-lvm /proc/mounts || fail "the mount is left"
echo "ok: LVM with stand-ins"

# Without snapshots `auto` goes on with a warning, and a kind that was asked for does not.
umount $work/thin
mkdir -p $work/plain && echo x > $work/plain/file
code=0; xxbackup backup $work/plain --fs-snapshot auto 2> $work/err || code=$?
[ $code = 3 ] && grep -q "read as they change" $work/err || fail "auto: $code $(cat $work/err)"
code=0; xxbackup backup $work/plain --fs-snapshot btrfs 2> $work/err || code=$?
[ $code = 1 ] || fail "a missing kind: $code"
xxbackup check --read-data -q
echo "File system snapshots passed."
