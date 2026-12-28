#!/bin/sh
# Write snapshots to a tape and bring them back with GNU tar (STO-9). Two imitated drives stand behind the tape
# driver of the Linux kernel, and this never touches a real one:
#   - tgt, an iSCSI target on this computer, keeps what is written. But when the kernel skips to the end of the
#     tape, tgt does not say how many files there were, so the number of the file is wrong afterwards.
#   - scsi_debug of the kernel counts files as real drives do, but keeps only a few bytes of each record.
# It needs Linux 6.15 or later with root, and the packages tgt, open-iscsi and mt-st. XXBACKUP_LINUX is the
# program to test, or this builds one.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
[ "$(uname -s)" = Linux ] || { echo "this needs Linux" >&2; exit 1; }
program=${XXBACKUP_LINUX:-}
if [ -z "$program" ]; then
    (cd "$root" && cargo build --locked -p xxbackup)
    program=${CARGO_TARGET_DIR:-$root/../../target}/debug/xxbackup
fi
program=$(CDPATH='' cd -- "$(dirname -- "$program")" && pwd)/$(basename -- "$program")
as_root() { if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi; }
fail() { echo "FAILED: $*" >&2; as_root dmesg | tail -n 30 >&2 || true; exit 1; }
as_root modprobe st || fail "this kernel has no tape driver (linux-modules-extra)"
[ -z "$(find /dev -maxdepth 1 -name 'nst*')" ] || fail "there is a tape drive already, which this must not touch"

lab=$(mktemp -d)
name=iqn.2026-12.local.xxbackup:tape-$$
tid=$((($$ % 30000) + 100))
# shellcheck disable=SC2329 # the trap runs it
clean() {
    as_root iscsiadm -m node -T "$name" -p 127.0.0.1 --logout >/dev/null 2>&1 || true
    as_root iscsiadm -m node -T "$name" -p 127.0.0.1 -o delete >/dev/null 2>&1 || true
    as_root tgtadm --lld iscsi --mode target --op delete --force --tid "$tid" >/dev/null 2>&1 || true
    as_root modprobe -r scsi_debug >/dev/null 2>&1 || true
    as_root rm -rf "$lab"
}
trap clean 0
trap 'exit 1' HUP INT TERM

as_root systemctl start tgt iscsid
target() { as_root tgtadm --lld iscsi "$@"; }
as_root tgtimg --op new --device-type tape --barcode XXB00001 --size 150 --type data --file "$lab/tape.img" >/dev/null
target --mode target --op new --tid "$tid" --targetname "$name"
target --mode logicalunit --op new --tid "$tid" --lun 1 --device-type tape --bstype ssc \
    --backing-store "$lab/tape.img"
target --mode target --op bind --tid "$tid" --initiator-address 127.0.0.1
as_root iscsiadm -m discovery -t sendtargets -p 127.0.0.1 >/dev/null
as_root iscsiadm -m node -T "$name" -p 127.0.0.1 --login >/dev/null
wait_for() { # DEVICE
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        [ ! -c "$1" ] || { sleep 1; as_root chown "$(id -u)" "$1"; return; }
        sleep 1
    done
    fail "there is no drive $1"
}
tape=/dev/nst0
wait_for "$tape"
as_root modprobe scsi_debug ptype=1
counting=/dev/nst1
wait_for "$counting"

echo "correct horse" > "$lab/password"
echo "on the tape" > "$lab/tape-password"
export XXB_CACHE_DIR="$lab/cache" XXB_PASSWORD_FILE="$lab/password" XXB_REPO="$lab/repo"
catalog=$lab/tapes.jsonl
mkdir -p "$lab/data/deep"
head -c 40000000 /dev/urandom > "$lab/data/large"
echo small > "$lab/data/deep/small"
"$program" init -q
"$program" backup -q "$lab/data"
to_tape() {
    "$program" export latest --to-tape "${drive:-$tape}" --catalog "$catalog" --dest-password-file "$lab/tape-password" "$@"
}
to_tape --label "first copy" --overwrite-tape || fail "no copy on the tape"
echo changed > "$lab/data/deep/small"
"$program" backup -q "$lab/data"
to_tape --no-verify || fail "no second copy on the tape"
"$program" tapes --catalog "$catalog"
"$program" tapes --catalog "$catalog" --json | grep -q '"verified": *true' || fail "the tape was not read back"

bring_back() { # FILE WHAT-IS-IN-SMALL
    rm -rf "$lab/back" "$lab/restored"
    mkdir "$lab/back"
    mt -f "$tape" rewind
    [ "$1" = 0 ] || mt -f "$tape" fsf "$1"
    tar -b 512 -xf "$tape" -C "$lab/back" || fail "tar cannot read file $1"
    set -- "$1" "$2" "$lab/back"/xxbackup-*
    [ -s "$3/RECOVERY.md" ] || fail "there is no RECOVERY.md"
    XXB_PASSWORD_FILE="$lab/tape-password" "$program" --repo "$3" check --read-data -q || fail "file $1 is damaged"
    XXB_PASSWORD_FILE="$lab/tape-password" "$program" --repo "$3" restore "latest:$lab/data" \
        --target "$lab/restored" -q || fail "no restore of file $1"
    [ "$(cat "$lab/restored/deep/small")" = "$2" ] || fail "file $1 has another snapshot"
    cmp "$lab/data/large" "$lab/restored/large" || fail "file $1 differs"
}
bring_back 0 small
bring_back 1 changed
mt -f "$tape" rewind
tar -b 512 -tvf "$tape" 2>/dev/null | head -n 1 | grep "first copy" || fail "the label is not there"
as_root grep -q "first copy" "$lab/tape.img" || fail "the file of the tape cannot be searched"
as_root grep -qE "correct horse|on the tape" "$lab/tape.img" && fail "a password is on the tape"

# The third and fourth do not fit any more. What was there stays.
full=0
for _ in 3 4; do to_tape --no-verify 2> "$lab/full" || { full=1; break; }; done
cat "$lab/full"
[ "$full" = 1 ] || fail "150 MB took 160"
grep -q "tape is full" "$lab/full" || fail "nobody said that the tape is full"
grep -q "is not complete" "$lab/full" || fail "nobody said which file is of no use"
bring_back 0 small

to_tape --overwrite-tape --label again || fail "cannot start over"
bring_back 0 changed

# The other drive. Copies go behind each other, and the list has the right numbers.
drive=$counting
catalog=$lab/counted.jsonl
for _ in 0 1 2; do to_tape --no-verify || fail "no copy on the drive that counts"; done
[ "$(sed 's/.*"file":\([0-9]*\).*/\1/' "$catalog" | tr '\n' ' ')" = "0 1 2 " ] || { cat "$catalog"; fail "wrong numbers"; }
# It has lost what was written, and reading back finds that out.
to_tape 2> "$lab/lost" && fail "nobody saw that the tape is bad"
cat "$lab/lost"
grep -q "file 3 on the tape .* does not have what was written" "$lab/lost" || fail "another error than expected"
[ "$(wc -l < "$catalog")" -eq 3 ] || fail "a bad copy is in the list"
to_tape --overwrite-tape --no-verify || fail "cannot start over on the drive that counts"
mt -f "$drive" rewind
mt -f "$drive" eod
mt -f "$drive" status | grep "File number=1," || { mt -f "$drive" status; fail "the old copies are still there"; }
echo "Tapes passed."
