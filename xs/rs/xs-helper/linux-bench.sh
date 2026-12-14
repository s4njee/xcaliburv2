#!/bin/bash
# xs-rs over ssh against xs-rs over xs-helper (QUIC on one connection with 1 to 8 data streams, 8
# streams over 1 to 8 connections, and 8 parallel TCP streams plain or sealed), and rsync -a as a
# reference, between this host and a
# Linux peer. This host is always the client: push sends a tree here to the peer, pull fetches the
# peer's copy of it here. Warm caches, as the Mac ↔ mars runs had; a run ends when the receiver has
# synced. Busy CPU seconds on both ends come from /proc/stat.
#
# A run counts only if what arrived is what was sent: the same files, the same file bytes, and the same
# contents for a sample (every Nth file by path, about 256, and the 4 largest). A run during which either
# end's kernel logged filesystem errors, failed I/O or a USB disk reset is void and stops the script.
#
#   linux-bench.sh PEER_SSH PEER_ID REPS TREE...
#
# Each TREE is a folder here, with the same folder at the same path on the peer (for pulls).
# Environment: BIN (xs-rs and xs-helper here and on the peer), XS_HELPER_KEY, XS_HELPER_PEER_ADDR and
# XS_HELPER_TCP_ADDR (the peer's `listen --port` and `--tcp-port`), WORK (scratch folder, both ends),
# ARMS, DIRECTIONS (default: push pull), OUT (JSON lines, default ~/xsc/results/quic.jsonl), EXTRA (a JSON object merged
# into every record, e.g. the netem delay and loss a wrapper set). Two pull-only arms send a tar stream instead of xs:
# tar-ssh (tar over ssh) and tar-blast (the same stream over xs-blast, rate-based UDP; XS_BLAST_KEY shared).
# The peer runs: xs-helper listen --allow THIS_ID --program $BIN/xs-rs --port P --tcp-port P+1
set -u
PEER=$1 ID=$2 REPS=$3
shift 3
TREES=("$@")
BIN=${BIN:?folder holding xs-rs and xs-helper on both ends}
WORK=${WORK:?scratch folder on both ends}
OUT=${OUT:-$HOME/xsc/results/quic.jsonl}
ARMS=${ARMS:-ssh quic-s1 quic-s2 quic-s4 quic-s8 quic-c2 quic-c4 quic-c8 tcp-plain tcp-aes}
HOST=$(hostname -s)
TO=${PEER#*@}
TO=${TO%%.*}
remote() { ssh -o BatchMode=yes "$PEER" "$@"; }
busy() { awk '/^cpu /{print ($2+$3+$4+$7+$8)/100}' /proc/stat; }
TROUBLE='EXT4-fs (error|warning)|Delayed block allocation failed|I/O error|uas_eh|reset SuperSpeed USB|blk_update_request'
trouble() { echo $(( $(journalctl -k -b -q --no-pager | grep -cE "$TROUBLE") + $(remote "journalctl -k -b -q --no-pager | grep -cE '$TROUBLE'") )); }
# The sample's checksums on the sending side, once per tree and direction.
SUMS=$(mktemp -d)
PICK='cd DIR && { find . -type f -printf "%P\n" | sort | awk -v n=$(( $(find . -type f | wc -l) / 256 + 1 )) "NR % n == 0"; find . -type f -printf "%s %P\n" | sort -rn | head -4 | cut -d" " -f2-; } | sort -u | tr "\n" "\0" | xargs -0 sha1sum'
sums() {  # tree direction: prints the path of the sample's checksums
  local file=$SUMS/$(basename "$1")-$2
  if [ ! -s "$file" ]; then
    if [ "$2" = push ]; then eval "${PICK/DIR/$1}" > "$file"; else remote "${PICK/DIR/$1}" > "$file"; fi
  fi
  echo "$file"
}

run() {  # tree direction arm rep
  local tree=$1 direction=$2 arm=$3 rep=$4 rsh=(ssh -o BatchMode=yes) host=$PEER streams=0 conns=0 tcp=""
  case $arm in
    quic-s*) streams=${arm#quic-s}; [ "$streams" = 1 ] && streams=0 ;;
    quic-c*) streams=8 conns=$(( ${arm#quic-c} - 1 )) ;;
    tcp-plain) streams=8 tcp=plain-insecure ;;
    tcp-*) streams=8 tcp=${arm#tcp-} ;;
  esac
  [ "$arm" != ssh ] && { rsh=("$BIN/xs-helper" connect); host=$ID; }
  if [ -n "${UNTIL:-}" ] && [ "$(date +%s)" -ge "$UNTIL" ]; then echo "past the deadline: stopping" >&2; exit 0; fi
  local mine theirs
  mine=$(cat /sys/class/net/eth0/speed) theirs=$(remote cat /sys/class/net/eth0/speed)
  if [ "${mine:-0}" -lt 1000 ] || [ "${theirs:-0}" -lt 1000 ]; then echo "link at $mine / $theirs Mb/s: stopping" >&2; exit 3; fi
  if [ "$direction" = push ]; then remote "rm -rf $WORK/dst && mkdir -p $WORK/dst"; else rm -rf "$WORK/dst" && mkdir -p "$WORK/dst"; fi
  local b0 p0 start end rc=0 b1 p1 sums before after bad
  sums=$(sums "$tree" "$direction")
  before=$(trouble)
  b0=$(busy) p0=$(remote "awk '/^cpu /{print (\$2+\$3+\$4+\$7+\$8)/100}' /proc/stat")
  start=$(date +%s.%N)
  if [ "$arm" = tar-ssh ]; then
    { remote "tar -C $tree -cf - ." | tar -C "$WORK/dst" -xf -; } 2> /tmp/linux-bench.err && sync || rc=$?
  elif [ "$arm" = tar-blast ]; then
    local key me
    key=$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n') me=$(ip -4 -o addr show eth0 | awk '{print $4}' | cut -d/ -f1)
    ( XS_BLAST_KEY=$key "$BIN/xs-blast" recv --bind 0.0.0.0:47100 --quiet | tar -C "$WORK/dst" -xf - ) 2> /tmp/linux-bench.err &
    local receiver=$!
    sleep 0.5
    remote "tar -C $tree -cf - . | XS_BLAST_KEY=$key $BIN/xs-blast send --to $me:47100 --rate 900 2>/dev/null" || rc=$?
    wait $receiver || rc=$?
    sync
  elif [ "$arm" = rsync ] && [ "$direction" = push ]; then
    rsync -a "$tree/" "$PEER:$WORK/dst/" > /dev/null 2> /tmp/linux-bench.err && remote sync || rc=$?
  elif [ "$arm" = rsync ]; then
    rsync -a "$PEER:$tree/" "$WORK/dst/" > /dev/null 2> /tmp/linux-bench.err && sync || rc=$?
  elif [ "$direction" = push ]; then
    env XS_DATA_STREAMS=$streams XS_HELPER_CONNECTIONS=$conns ${tcp:+XS_HELPER_TCP=$tcp} "$BIN/xs-rs" -a -e "${rsh[*]}" --rsync-path="$BIN/xs-rs" \
      "$tree/" "$host:$WORK/dst/" > /dev/null 2> /tmp/linux-bench.err && remote sync || rc=$?
  else
    env XS_DATA_STREAMS=$streams XS_HELPER_CONNECTIONS=$conns ${tcp:+XS_HELPER_TCP=$tcp} "$BIN/xs-rs" -a -e "${rsh[*]}" --rsync-path="$BIN/xs-rs" \
      "$host:$tree/" "$WORK/dst/" > /dev/null 2> /tmp/linux-bench.err && sync || rc=$?
  fi
  end=$(date +%s.%N)
  b1=$(busy) p1=$(remote "awk '/^cpu /{print (\$2+\$3+\$4+\$7+\$8)/100}' /proc/stat")
  # Complete means the same number of files and the same file bytes (du would add directories' sizes, which vary).
  local tally='find DIR -type f -printf "%s\n" | awk "{n++; s+=\$1} END {printf \"%d %.0f\", n, s}"' got bytes files
  if [ "$direction" = push ]; then got=$(remote "${tally/DIR/$WORK/dst}"); else got=$(eval "${tally/DIR/$WORK/dst}"); fi
  read -r files bytes <<< "$(eval "${tally/DIR/$tree}")"
  read -r got_files got <<< "$got"
  if [ "$direction" = push ]; then bad=$(remote "cd $WORK/dst && sha1sum -c --quiet 2>/dev/null" < "$sums" | grep -c .)
  else bad=$(cd "$WORK/dst" && sha1sum -c --quiet 2>/dev/null < "$sums" | grep -c .); fi
  after=$(trouble)
  local extra=${EXTRA:-}
  [ -n "$extra" ] || extra='{}'
  python3 - <<EOF | tee -a "$OUT"
import json
s = $end - $start
sender, receiver = ('$HOST', '$TO') if '$direction' == 'push' else ('$TO', '$HOST')
client, peer = $b1 - $b0, $p1 - $p0
void = ('$(( after - before )) kernel lines of disk or filesystem trouble during the run' if $(( after - before )) else
        '$got_files of $files files arrived' if $got_files != $files else '$got of $bytes file bytes arrived' if $got != $bytes else
        '$bad sampled files differ' if $bad else 'exit $rc' if $rc else None)
print(json.dumps({'corpus': '$(basename "$tree")', 'direction': '$direction', 'from': sender, 'to': receiver, 'arm': '$arm',
  'rep': $rep, 'seconds': round(s, 3), 'bytes': $bytes, 'files': $files, 'mb_s': round($bytes / s / 1e6, 1), 'rc': $rc,
  'files_received': $got_files, 'bytes_received': $got, 'sample_mismatches': $bad, 'kernel_trouble': $(( after - before )),
  **json.loads('$extra'), 'ok': void is None, 'void': void, 'sender_cpu_s': round(client if sender == '$HOST' else peer, 2),
  'receiver_cpu_s': round(peer if sender == '$HOST' else client, 2), 'at': $start}))
EOF
  [ "$rc" = 0 ] || head -c 600 /tmp/linux-bench.err
  if [ $(( after - before )) -gt 0 ]; then echo "kernel reported disk or filesystem trouble: stopping" >&2; exit 4; fi
}

read -r -a arms <<< "$ARMS"
for rep in $(seq 1 "$REPS"); do
  for tree in "${TREES[@]}"; do
    for direction in ${DIRECTIONS:-push pull}; do
      # Rotate the arms' order each rep, so drift falls on all of them alike.
      for i in $(seq 0 $((${#arms[@]} - 1))); do run "$tree" "$direction" "${arms[$(( (i + rep - 1) % ${#arms[@]} ))]}" "$rep"; done
    done
  done
done
rm -rf "$WORK/dst" "$SUMS"; remote "rm -rf $WORK/dst"
