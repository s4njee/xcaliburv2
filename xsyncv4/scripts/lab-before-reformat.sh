#!/bin/sh
# Run on the Mac before reformatting it. It brings the lab to a clean stop on this Mac and saves,
# inside ~/projects (so the backup of ~/projects carries it) but outside the repository (so git
# never sees it), everything the lab needs here that is not in the repository:
#
#   ~/projects/.xsyncv4-carryover/
#     mac-root/      the Mac's benchmark root without its corpora: run records, queues, scripts
#     corpora/       the corpora's manifests (the corpora themselves are made again, or fetched)
#     network.txt    the Thunderbolt 10GbE adapter's address and MTU
#     xsdash/        ~/.config/xsdash (relay secret, Anthropic key)   only if you say yes
#     ssh/           ~/.ssh (this Mac's key, which the lab hosts trust)  only if you say yes
#
# The decision trees' own state is in the repository (benchmarks/results/trees). A run that this
# stops part-way is continued, not restarted, once scripts/lab-after-restore.sh brings the lab back.
#
# Afterwards, run your backup of ~/projects again (it only sends what changed) so the carryover
# folder is in it, then reformat.
set -eu

REPO=$(cd "$(dirname "$0")/.." && pwd)
LAB="$REPO/benchmarks/lab"
RESULTS="$REPO/benchmarks/results"
ROOT="$HOME/benchmarks/xsbench.noindex"
CARRY="$(dirname "$REPO")/.xsyncv4-carryover"

say() { printf '\n== %s\n' "$*"; }
ask() { printf '%s [y/N] ' "$1"; read -r answer; [ "$answer" = y ] || [ "$answer" = Y ]; }

say "Freezing the decision trees"
mkdir -p "$RESULTS/trees"
echo "paused for the Mac's reformat on $(date -u +%Y-%m-%dT%H:%MZ); scripts/lab-after-restore.sh resumes" > "$RESULTS/trees/.pause"
if [ -f "$RESULTS/trees/conduct-loop.pid" ]; then
  kill "$(cat "$RESULTS/trees/conduct-loop.pid")" 2>/dev/null || true
fi
echo "conductor stopped; trees paused"

say "Stopping the Mac's runner after its current sample"
cd "$LAB"
python3 plan.py runner pause --driver mac || true
STATUS="$ROOT/runs/runner-status.json"
RUN=$(python3 -c "import json,sys; s=json.load(open(sys.argv[1])); print((s.get('current') or {}).get('run') or '')" "$STATUS" 2>/dev/null || true)
if [ -n "$RUN" ] && [ -f "$ROOT/runs/$RUN/status.json" ]; then
  PID=$(python3 -c "import json,sys; print(json.load(open(sys.argv[1])).get('pid') or '')" "$ROOT/runs/$RUN/status.json")
  if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
    kill -CONT -"$PID" 2>/dev/null || kill -CONT "$PID" 2>/dev/null || true   # in case it was frozen
    python3 plan.py stop "$RUN" || true
    printf 'waiting for %s to finish its sample' "$RUN"
    while kill -0 "$PID" 2>/dev/null; do printf .; sleep 5; done
    echo " stopped"
  fi
fi
python3 plan.py runner stop --driver mac || true

say "Stopping the dashboard server on this Mac"
PIDS=$(lsof -tiTCP:8787 -sTCP:LISTEN 2>/dev/null || true)
[ -n "$PIDS" ] && kill $PIDS 2>/dev/null || true
pkill -f "dashboard/collector.py" 2>/dev/null || true
echo "dashboard server stopped (the public site keeps its last data until the server runs again)"

say "Saving the Mac's lab state to $CARRY"
mkdir -p "$CARRY/mac-root" "$CARRY/corpora"
chmod 700 "$CARRY"
rsync -a --delete --exclude /corpora/ --exclude /work/ "$ROOT/" "$CARRY/mac-root/"
rsync -a --include '*.json' --include '*.jsonl' --exclude '*/' --exclude '*' "$ROOT/corpora/" "$CARRY/corpora/"
ls "$ROOT/corpora" | grep -v '\.json' > "$CARRY/corpora/list.txt" || true
{
  echo "Thunderbolt 10GbE adapter (en13), set again by scripts/lab-after-restore.sh:"
  networksetup -getinfo "Thunderbolt Ethernet Slot 0" 2>/dev/null || true
  networksetup -getMTU en13 2>/dev/null || true
} > "$CARRY/network.txt"
echo "saved $(du -sh "$CARRY" | cut -f1): run records, queues, corpus manifests, network settings"

say "Secrets and keys"
echo "These are not in ~/projects. Copying them into the carryover folder puts them in your backup"
echo "(on your own machines); otherwise back them up yourself before reformatting."
if [ -d "$HOME/.config/xsdash" ] && ask "Copy ~/.config/xsdash (relay secret, Anthropic API key)?"; then
  rsync -a "$HOME/.config/xsdash/" "$CARRY/xsdash/" && chmod -R go-rwx "$CARRY/xsdash" && echo "copied"
fi
if [ -d "$HOME/.ssh" ] && ask "Copy ~/.ssh (this Mac's SSH key, which neo, mars and freya trust)?"; then
  rsync -a "$HOME/.ssh/" "$CARRY/ssh/" && chmod -R go-rwx "$CARRY/ssh" && echo "copied"
fi

say "Done"
echo "Now back up ~/projects again so $CARRY is included, then reformat."
echo "After restoring ~/projects, run: sh $REPO/scripts/lab-after-restore.sh"
