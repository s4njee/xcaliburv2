set -e
D=$(mktemp -d); sw_vers
hdiutil create -size 64m -fs ExFAT -volname XXPROBE -quiet $D/t.dmg
swiftc -O "$(dirname "$0")/probe.swift" -o $D/probe
for round in 1 2; do
  mkdir -p $D/mnt; hdiutil attach -nobrowse -mountpoint $D/mnt -quiet $D/t.dmg
  if [ $round = 2 ]; then (for i in $(seq 12); do dd if=/dev/zero of=$D/load bs=1m count=300 2>/dev/null; sync; done) & fi
  echo "== round $round"; $D/probe $D/mnt || true; wait
  hdiutil detach -force -quiet $D/mnt
done
