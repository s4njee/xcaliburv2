#!/bin/bash
# xs-rs over ssh, and over QUIC (xs-helper) with 0 (one stream), 2, 4 and 8 data streams, from this
# host to a peer and back, warm caches. Every run is driven from this host as the client: push sends
# TREE here to the peer, pull fetches the peer's PEER_TREE here.
#
#   quic-bench.sh PEER_SSH PEER_ID TREE PEER_TREE [REPS]
#
# Needs on the peer: xs-rs at $PEER_XS and `xs-helper listen --allow <this host's ID> --program $PEER_XS`.
# Prints one line per run: direction, arm, seconds, MB/s of file data, exit code.
set -u
PEER=$1 ID=$2 TREE=$3 PEER_TREE=$4 REPS=${5:-3}
XS=${XS:?path to xs-rs here}
HELPER=${HELPER:?path to xs-helper here}
PEER_XS=${PEER_XS:?path to xs-rs on the peer}
WORK=${WORK:?a scratch folder here}
PEER_WORK=${PEER_WORK:?a scratch folder on the peer}
ARMS=${ARMS:-ssh quic-0 quic-2 quic-4 quic-8}
BYTES=$(find "$TREE" -type f -exec stat -f %z {} + 2>/dev/null | awk '{s+=$1} END {print s}')
now() { python3 -c 'import time; print(time.time())'; }
run() {  # direction arm
  local direction=$1 arm=$2 rsh host streams=0 start end rc
  if [ "$arm" = ssh ]; then rsh="ssh -o BatchMode=yes"; host=$PEER; else rsh="$HELPER connect"; host=$ID; streams=${arm#quic-}; fi
  if [ "$direction" = push ]; then ssh -o BatchMode=yes "$PEER" "rm -rf $PEER_WORK/dst && mkdir -p $PEER_WORK/dst"; else rm -rf "$WORK/dst" && mkdir -p "$WORK/dst"; fi
  start=$(now)
  if [ "$direction" = push ]; then
    env XS_DATA_STREAMS="$streams" "$XS" -a -e "$rsh" --rsync-path="$PEER_XS" "$TREE/" "$host:$PEER_WORK/dst/" && ssh -o BatchMode=yes "$PEER" sync
  else
    env XS_DATA_STREAMS="$streams" "$XS" -a -e "$rsh" --rsync-path="$PEER_XS" "$host:$PEER_TREE/" "$WORK/dst/" && sync
  fi
  rc=$?
  end=$(now)
  python3 -c "s=$end-$start; print(f'$direction {\"$arm\":7} {s:7.2f} s {$BYTES/s/1e6:8.1f} MB/s rc=$rc', flush=True)"
}
read -r -a arms <<< "$ARMS"
for rep in $(seq 1 "$REPS"); do
  # Rotate the arms' order each repetition, so drift falls on all of them alike.
  for direction in push pull; do
    for i in $(seq 0 $((${#arms[@]} - 1))); do run "$direction" "${arms[$(( (i + rep) % ${#arms[@]} ))]}"; done
  done
done
