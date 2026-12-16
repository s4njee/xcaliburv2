#!/bin/bash
S=$1; R=/Users/sanjee/projects/xsyncv4-iroh/rs/target/release; H=/Users/sanjee/projects/xsyncv4-iroh/rs/target-mc/release/xs-helper; M=$(cat $S/mars-id); PX=/Users/sanjee/xsc-quic/rs/target/release/xs-rs
export XS_HELPER_KEY=$S/b.key XS_HELPER_PEER_ADDR=192.168.2.2:47000 XS_HELPER_TCP_ADDR=192.168.2.2:47001
now() { python3 -c 'import time; print(time.time())'; }
run() {
  if [ $1 = push ]; then ssh -o BatchMode=yes sanjee@192.168.2.2 'rm -rf ~/xsc-quic/work/dst; mkdir -p ~/xsc-quic/work/dst'; else rm -rf $S/qwork/dst; mkdir -p $S/qwork/dst; fi
  s=$(now)
  case $2 in
    ssh) if [ $1 = push ]; then $R/xs-rs -a --rsync-path=$PX $S/large8/ sanjee@192.168.2.2:/Users/sanjee/xsc-quic/work/dst/ && ssh sanjee@192.168.2.2 sync; else $R/xs-rs -a --rsync-path=$PX sanjee@192.168.2.2:/Users/sanjee/xsc-quic/large8/ $S/qwork/dst/ && sync; fi ;;
    tcp-plain|tcp-aes)
      mode=${2#tcp-}
      if [ "$mode" = plain ]; then mode=plain-insecure; fi
      if [ $1 = push ]; then XS_HELPER_TCP=$mode XS_DATA_STREAMS=8 $R/xs-rs -a -e "$H connect" $S/large8/ $M:/Users/sanjee/xsc-quic/work/dst/ && ssh sanjee@192.168.2.2 sync; else XS_HELPER_TCP=$mode XS_DATA_STREAMS=8 $R/xs-rs -a -e "$H connect" $M:/Users/sanjee/xsc-quic/large8/ $S/qwork/dst/ && sync; fi ;;
  esac
  rc=$?; e=$(now); python3 -c "s=$e-$s; print(f'$1 {\"$2\":9} {s:6.2f} s {2147.48/s:7.1f} MB/s rc=$rc', flush=True)"
}
for rep in 1 2; do for d in push pull; do
  if [ $rep = 1 ]; then o="ssh tcp-plain tcp-aes"; else o="tcp-aes tcp-plain ssh"; fi
  for a in $o; do run $d $a; done
done; done
