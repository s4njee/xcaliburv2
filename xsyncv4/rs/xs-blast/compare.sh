#!/bin/bash
# xs-blast against xs and rsync on one tree, pushed from this host to a peer over ssh-reachable
# addresses, each run into an empty folder and timed until the peer has synced it.
#
#   compare.sh SRC PEER_SSH PEER_ADDR PEER_DIR [REPS]
#
# Environment: XS (xs here), PEER_XS (xs there), RSYNC / PEER_RSYNC, BLAST / PEER_BLAST (xs-blast),
# TAR / PEER_TAR (GNU tar), PEER_ZSTD, XS_BLAST_KEY, ARMS (default: xs xs-z rsync-z blast blast-zstd).
set -u
SRC=$1 PEER=$2 ADDR=$3 DIR=$4 REPS=${5:-2}
ARMS=${ARMS:-xs xs-z rsync-z blast blast-zstd}
BYTES=$(find "$SRC" -type f -exec stat -f %z {} + | awk '{s+=$1} END {print s}')
now() { python3 -c 'import time; print(time.time())'; }
remote() { ssh -o BatchMode=yes "$PEER" "$@"; }
run() {
  local arm=$1 start end rc=0
  remote "rm -rf $DIR/dst $DIR/done && mkdir -p $DIR/dst"
  case $arm in
    blast|blast-zstd)
      local unpack="$PEER_TAR -C $DIR/dst -xf -"
      [ "$arm" = blast-zstd ] && unpack="$PEER_ZSTD -d -q -c | $unpack"
      remote "cd $DIR && (XS_BLAST_KEY=$XS_BLAST_KEY $PEER_BLAST recv --bind 0.0.0.0:${ADDR##*:} --quiet | $unpack && sync && touch done) > /dev/null 2> blast.log < /dev/null &"
      sleep 0.5
      start=$(now)
      if [ "$arm" = blast ]; then
        "$TAR" -C "$SRC" -cf - . | "$BLAST" send --to "$ADDR" --rate 2000 2> /dev/null || rc=$?
      else
        "$TAR" -C "$SRC" -cf - . | zstd -1 -T0 -q -c | "$BLAST" send --to "$ADDR" --rate 2000 2> /dev/null || rc=$?
      fi
      until remote "test -e $DIR/done"; do sleep 0.1; done
      ;;
    xs|xs-z)
      local z=""; [ "$arm" = xs-z ] && z="-z"
      start=$(now)
      "$XS" -a $z --rsync-path="$PEER_XS" "$SRC/" "$PEER:$DIR/dst/" && remote sync || rc=$?
      ;;
    rsync-z)
      start=$(now)
      "$RSYNC" -az --rsync-path="$PEER_RSYNC" "$SRC/" "$PEER:$DIR/dst/" && remote sync || rc=$?
      ;;
  esac
  end=$(now)
  python3 -c "s=$end-$start; print(f'{\"$arm\":11} {s:7.2f} s {$BYTES/s/1e6:7.1f} MB/s rc=$rc', flush=True)"
}
read -r -a arms <<< "$ARMS"
for rep in $(seq 1 "$REPS"); do
  for i in $(seq 0 $((${#arms[@]} - 1))); do run "${arms[$(( (i + rep) % ${#arms[@]} ))]}"; done
done
