#!/bin/sh
# Test `xxbackup mount` with real mounts in a container with /dev/fuse. rsync out of a mount has to
# give what a restore gives. XXBACKUP_LINUX is the program to test. Linux can do without it and
# builds one. FILES is the size of the large directory.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
if [ "${1:-}" != inside ]; then
    program=${XXBACKUP_LINUX:-}
    if [ -z "$program" ]; then
        [ "$(uname -s)" = Linux ] || { echo "set XXBACKUP_LINUX to a Linux build of xxbackup" >&2; exit 1; }
        (cd "$root" && cargo build --locked -p xxbackup)
        program=${CARGO_TARGET_DIR:-$root/../../target}/debug/xxbackup
    fi
    docker build -q -t xxbackup-mount - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends fuse3 rsync attr && useradd -u 1000 someone
DOCKER
    exec docker run --rm --device /dev/fuse --cap-add SYS_ADMIN --security-opt apparmor=unconfined \
        --name "xxbackup-mount-$$" -e "FILES=${FILES:-100000}" \
        -v "$(cd "$(dirname "$program")" && pwd)/$(basename "$program"):/usr/local/bin/xxbackup:ro" \
        -v "$root/scripts/test-mount.sh:/test.sh:ro" xxbackup-mount sh /test.sh inside
fi

[ -f /.dockerenv ] || { echo "this part belongs in the container" >&2; exit 1; }
work=/work
mkdir -p $work/src $work/mnt
trap 'umount $work/mnt 2>/dev/null || true' 0
trap 'exit 1' HUP INT TERM
fail() { echo "FAILED: $*" >&2; exit 1; }
wait_for() {
    tries=0
    until "$@" 2>/dev/null; do
        tries=$((tries + 1))
        [ $tries -lt 100 ] || fail "waited too long for: $*"
        sleep 0.1
    done
}
export XXB_REPO=$work/repo XXB_CACHE_DIR=$work/cache
cd $work/src
mkdir -p deep/er many
head -c 30000000 /dev/urandom >large
printf 'small' >deep/er/small
: >empty
ln large "deep/hard link"
ln -s ../large deep/soft
mkfifo pipe
mknod null c 1 3
mknod odd b 259 70000
head -c 100 /dev/urandom >"$(printf 'not\377utf8\nline')"
chown 4321:1234 deep/er/small
chmod 4751 deep/er/small
chmod 700 deep/er
touch -d '1969-07-20 20:17:40.5' empty
setfattr -n user.note -v 'an attribute' large
seq -f 'f%07g' 1 "$FILES" | (cd many && xargs touch)
cd /
echo a-password >$work/password
export XXB_PASSWORD_FILE=$work/password
xxbackup init -q
xxbackup backup $work/src -q
printf 'changed' >$work/src/deep/er/small
xxbackup backup $work/src -q --tag second
printf 'small' >$work/src/deep/er/small
chmod 4751 $work/src/deep/er/small

xxbackup mount $work/mnt &
mount=$!
wait_for test -d $work/mnt/snapshots
[ "$(ls $work/mnt)" = "$(printf 'hosts\nlatest\nsnapshots\ntags\nversions')" ] || fail "the top"
first=$(ls $work/mnt/snapshots | head -n 1)
now() { date +%s%N; }
start=$(now)
count=$(ls "$work/mnt/snapshots/$first$work/src/many" | wc -l)
[ "$count" = "$FILES" ] || fail "$count names in the large directory"
echo "ls of $FILES names: $((($(now) - start) / 1000000)) ms"
start=$(now)
count=$(ls -l "$work/mnt/snapshots/$first$work/src/many" | wc -l)
echo "ls -l of the same: $((($(now) - start) / 1000000)) ms"

xxbackup restore "$first" -t $work/restored -q
start=$(now)
rsync -aHX --numeric-ids --specials --devices "$work/mnt/snapshots/$first/" $work/copied
echo "rsync of all: $((($(now) - start) / 1000000)) ms"
list() {
    # A directory above the source is made anew by each restore.
    (cd "$1$work/src" && find . -printf '%p %y %m %U %G %n %l %T@ ' \( -type f -printf '%s\0' -o -printf '\0' \) | sort -z)
}
list $work/restored >$work/a
list $work/copied >$work/b
cmp $work/a $work/b || { diff -a $work/a $work/b | tr '\0' '\n' | head -n 20; fail "the copy differs from a restore"; }
diff -r --no-dereference $work/restored$work/src/deep $work/copied$work/src/deep || fail "contents"
cmp $work/restored$work/src/large $work/copied$work/src/large || fail "the large file"
[ "$(stat -c %t:%T $work/copied$work/src/odd)" = "$(stat -c %t:%T $work/src/odd)" ] || fail "a device"
[ "$(getfattr --only-values -n user.note $work/copied$work/src/large)" = 'an attribute' ] || fail "an attribute"

cd "$work/mnt/versions$work/src/deep/er/small"
[ "$(ls | wc -l)" = 2 ] || fail "versions: $(ls)"
[ "$(cat ./*)" = smallchanged ] || fail "the content of versions: $(cat ./*)"
cd /
[ "$(cat $work/mnt/latest$work/src/deep/er/small)" = changed ] || fail "latest"
[ "$(cat $work/mnt/tags/second/latest$work/src/deep/er/small)" = changed ] || fail "a tag"
touch $work/mnt/new 2>/dev/null && fail "it can be written to"
# Prune waits for the mount.
xxbackup prune -q 2>/dev/null && fail "prune did not see the mount"
kill -INT $mount
wait $mount || fail "the end of the mount: $?"
[ -z "$(ls $work/mnt)" ] || fail "it is still there"
xxbackup prune -q || fail "the lock stays"

# As somebody else, who cannot read the repository but the mount as far as the modes allow.
echo user_allow_other >>/etc/fuse.conf
xxbackup mount $work/mnt --allow-other -q &
mount=$!
wait_for test -d $work/mnt/snapshots
as() { setpriv --reuid 1000 --regid 1000 --clear-groups "$@"; }
as cat $work/mnt/latest$work/src/large >/dev/null || fail "others cannot read what they may"
as cat $work/mnt/latest$work/src/deep/er/small 2>/dev/null && fail "others can read everything"
umount $work/mnt
wait $mount || fail "the end after umount: $?"

# A user who is not root, with a repository of their own.
mkdir $work/home
chown 1000:1000 $work/home
cat >$work/user.sh <<'USER'
set -eu
cd /work/home
export HOME=/work/home XXB_REPO=/work/home/repo XXB_CACHE_DIR=/work/home/cache
mkdir src mnt
echo mine >src/file
xxbackup init --encryption off -q
xxbackup backup src -q
xxbackup mount mnt -q &
tries=0
until [ -d mnt/latest/work ]; do tries=$((tries + 1)); [ $tries -lt 100 ]; sleep 0.1; done
[ "$(cat mnt/latest/work/home/src/file)" = mine ]
fusermount3 -u mnt
wait $!
USER
as sh $work/user.sh || fail "a user's own mount"
echo "Mounts show what a restore gives."
