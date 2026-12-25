D=$(mktemp -d); swiftc -O "$(dirname "$0")/fresh.swift" -o $D/fresh || exit 1
hdiutil create -size 8m -fs ExFAT -volname XXPROBE -quiet $D/base.dmg
one() { for i in $(seq $2); do cp $D/base.dmg $D/$1.dmg; mkdir -p $D/m$1
 hdiutil attach -nobrowse -mountpoint $D/m$1 -quiet $D/$1.dmg && $D/fresh $D/m$1; hdiutil detach -force -quiet $D/m$1; done; }
for j in $(seq ${LOAD:-0}); do (while [ ! -e $D/stop ]; do dd if=/dev/zero of=$D/load$j bs=1m count=100 2>/dev/null; sync; done) & done
P=""; for j in $(seq ${LANES:-3}); do one $j ${EACH:-12} & P="$P $!"; done; wait $P; touch $D/stop; wait
