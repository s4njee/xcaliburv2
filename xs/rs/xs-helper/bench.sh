#!/bin/bash
# xs over ssh against xs over xs-helper (iroh), between this host and a peer, both ways, cold caches.
#
#   bench.sh PEER_SSH PEER_HELPER_ID TREE [REPS]
#
# Runs on one end (the "home" end); the peer runs `xs-helper listen --allow <this host's ID> --program xs`.
# TREE is a directory present at the same path on both ends. Each run copies TREE into an empty folder
# and ends when `sync -f` on the destination returns. Caches are dropped on both ends before each run
# (the lab's helper, sudo -n). Prints one line per run: direction, transport, seconds, MB/s of file data.
set -u
PEER=$1 ID=$2 TREE=$3 REPS=${4:-3}
XS=${XS:-$HOME/xsc/bin/xs}
HELPER=${HELPER:-$HOME/xsc/bin/xs-helper}
DROP='sync; sudo -n /usr/local/sbin/xsbench-helper drop-caches >/dev/null'
DST=$HOME/xsc/work/helper-dst
BYTES=$(find "$TREE" -type f -printf '%s\n' | awk '{s+=$1} END {print s}')
now() { python3 -c 'import time; print(time.time())'; }
run() {  # direction transport
  local direction=$1 transport=$2 rsh peer_host
  if [ "$transport" = ssh ]; then rsh="ssh -o BatchMode=yes"; peer_host=$PEER; else rsh="$HELPER connect"; peer_host=$ID; fi
  if [ "$direction" = push ]; then
    ssh -o BatchMode=yes "$PEER" "rm -rf $DST && mkdir -p $DST"
  else
    rm -rf "$DST" && mkdir -p "$DST"
  fi
  bash -c "$DROP"; ssh -o BatchMode=yes "$PEER" "$DROP"
  local start end
  start=$(now)
  if [ "$direction" = push ]; then
    "$XS" -a -e "$rsh" --rsync-path="$XS" "$TREE/" "$peer_host:$DST/" && ssh -o BatchMode=yes "$PEER" "sync -f $DST"
  else
    "$XS" -a -e "$rsh" --rsync-path="$XS" "$peer_host:$TREE/" "$DST/" && sync -f "$DST"
  fi
  local rc=$?
  end=$(now)
  python3 -c "s=$end-$start; print(f'$direction $transport {s:7.2f} s {$BYTES/s/1e6:7.1f} MB/s rc=$rc')"
}
for rep in $(seq 1 "$REPS"); do
  # Alternate the order each repetition, so drift falls on both transports alike.
  if [ $((rep % 2)) = 1 ]; then order="ssh iroh"; else order="iroh ssh"; fi
  for direction in push pull; do
    for transport in $order; do run "$direction" "$transport"; done
  done
done
