#!/bin/sh
# Runs the decision-tree conductor every five minutes until killed (pid in conduct-loop.pid).
# The dashboard server does the same after each collect once restarted; a lock keeps them apart.
cd "$(dirname "$0")/../../lab" || exit 1
echo $$ > ../results/trees/conduct-loop.pid
while :; do
  date -u +"--- %Y-%m-%dT%H:%M:%SZ"
  python3 conduct.py run
  sleep 300
done
