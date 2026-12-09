#!/bin/sh
# Run on the Mac after reformatting it and restoring ~/projects. It brings back what
# scripts/lab-before-reformat.sh saved, checks what a fresh macOS lacks, and resumes the decision
# trees where they stopped: a run that was cut short continues with the blocks it had not finished.
# Safe to run again: each step checks before it acts. Steps that need your password say so.
set -eu

# A fresh macOS shell can find Apple's Python/rsync before Homebrew's tools.
for brew_bin in /opt/homebrew/bin/brew /usr/local/bin/brew; do
  if [ -x "$brew_bin" ]; then
    eval "$("$brew_bin" shellenv)"
    break
  fi
done
hash -r

REPO=$(cd "$(dirname "$0")/.." && pwd)
LAB="$REPO/benchmarks/lab"
DASH="$REPO/benchmarks/dashboard"
RESULTS="$REPO/benchmarks/results"
ROOT="$HOME/benchmarks/xsbench.noindex"
CARRY="$(dirname "$REPO")/.xsyncv4-carryover"
REV="453704a64528-tune"          # the build the trees' experiments run
FREYA="sanjee@10.25.0.3"         # freya on the direct 10GbE cable

say() { printf '\n== %s\n' "$*"; }
fail() { printf '\n!! %s\n' "$*"; exit 1; }
ask() { printf '%s [y/N] ' "$1"; read -r answer; [ "$answer" = y ] || [ "$answer" = Y ]; }

[ -d "$CARRY/mac-root" ] || fail "no saved lab state at $CARRY: was ~/projects restored, and lab-before-reformat.sh run first?"

say "1. Tools"
missing=""
for tool in python3 node pnpm rsync gtar zstd ssh; do command -v "$tool" >/dev/null 2>&1 || missing="$missing $tool"; done
if [ -n "$missing" ]; then
  echo "missing:$missing"
  command -v brew >/dev/null 2>&1 || fail "install Homebrew first (https://brew.sh), then run this again"
  brew install python node pnpm rsync gnu-tar zstd
fi
case "$(rsync --version | head -1)" in *"version 3."*) ;; *) brew install rsync; hash -r ;; esac
python3 -c 'import tomllib' 2>/dev/null || fail "python3 is older than 3.11 (no tomllib): brew install python"
echo "tools ok"

# Directory entries arrive before file contents during a large xs restore.
# Do not build incomplete packages or benchmark alongside that disk/network load.
if pgrep -f '^([^ ]*/)?xs .*:/mnt/raid6/backups/[^ ]*/projects([/ ]|$)' >/dev/null; then
  fail "the projects restore is still running; let it finish, then run this script again"
fi

say "2. Secrets and keys"
if [ ! -f "$HOME/.config/xsdash/relay.json" ]; then
  if [ -d "$CARRY/xsdash" ]; then
    mkdir -p "$HOME/.config" && rsync -a "$CARRY/xsdash/" "$HOME/.config/xsdash/" && chmod 700 "$HOME/.config/xsdash" && chmod 600 "$HOME/.config/xsdash"/*
    echo "restored ~/.config/xsdash"
  else
    echo "~/.config/xsdash/relay.json is missing: the dashboard will run locally but not reach the public site."
    echo "Put relay.json (and anthropic.json for the AI summaries) there, mode 600, and run this again."
  fi
fi
if [ ! -f "$HOME/.ssh/id_ed25519" ]; then
  if [ -d "$CARRY/ssh" ] && ask "Restore ~/.ssh from the carryover folder?"; then
    mkdir -p "$HOME/.ssh" && rsync -a "$CARRY/ssh/" "$HOME/.ssh/" && chmod 700 "$HOME/.ssh" && chmod 600 "$HOME/.ssh"/id_* 2>/dev/null || true
    echo "restored ~/.ssh"
  else
    echo "no SSH key: make one (ssh-keygen -t ed25519) and add ~/.ssh/id_ed25519.pub to ~/.ssh/authorized_keys"
    echo "on freya, mars and neo, then run this again."
    fail "the lab hosts must accept this Mac's key"
  fi
fi

say "3. The Thunderbolt 10GbE adapter (needs your password to change)"
SERVICE="Thunderbolt Ethernet Slot 0"
DEVICE=$(networksetup -listallhardwareports | awk -v service="$SERVICE" '
  /^Hardware Port: / { found = (substr($0, 16) == service) }
  found && /^Device: / { print $2; exit }
')
[ -n "$DEVICE" ] && ifconfig "$DEVICE" >/dev/null 2>&1 ||
  fail "$SERVICE is not here: plug in the Thunderbolt 10GbE adapter"
echo "$SERVICE is $DEVICE"
if ! networksetup -getinfo "$SERVICE" 2>/dev/null | grep -q "IP address: 10.25.0.1"; then
  echo "setting $SERVICE to 10.25.0.1/24"
  sudo networksetup -setmanual "$SERVICE" 10.25.0.1 255.255.255.0
fi
if ! networksetup -getMTU "$DEVICE" | grep -q 9000; then
  echo "setting $DEVICE to MTU 9000 (jumbo frames, as freya)"
  sudo networksetup -setMTU "$DEVICE" 9000
fi
# Preflight must prove the current interface, rather than the pre-reformat name.
python3 - "$LAB/hosts.toml" "$DEVICE" <<'PY'
import pathlib, re, sys
path, device = pathlib.Path(sys.argv[1]), sys.argv[2]
text = path.read_text()
for name in ('mac-freya-10g', 'mac-freya-zfs-10g'):
    pattern = r'(\[links\.' + re.escape(name) + r'\][\s\S]*?interface = \{ mac = ")[^"]+("[^\n]*)'
    text, count = re.subn(pattern, lambda m: m[1] + device + m[2], text, count=1)
    if count != 1:
        raise SystemExit(f'cannot update interface for {name}')
if text != path.read_text():
    path.write_text(text)
PY
ping -c 2 -t 5 10.25.0.3 >/dev/null || fail "freya does not answer at 10.25.0.3 on the cable"
echo "cable to freya ok"

say "4. The lab hosts"
for host in "$FREYA" sanjee@mars.local sanjee@neo.local; do
  if ssh -o BatchMode=yes -o ConnectTimeout=8 -o StrictHostKeyChecking=accept-new "$host" true 2>/dev/null; then
    echo "$host ok"
  else
    fail "$host refuses this Mac: add ~/.ssh/id_ed25519.pub to its ~/.ssh/authorized_keys"
  fi
done

say "5. The Mac's benchmark root"
mkdir -p "$ROOT/corpora" "$ROOT/work"
rsync -a "$CARRY/mac-root/" "$ROOT/"
rsync -a "$CARRY/corpora/" "$ROOT/corpora/"
rm -f "$ROOT/corpora/list.txt"
cd "$LAB"
python3 stage.py push --rev "$REV" --host mac
python3 stage.py push --rev "$REV" --host freya
python3 stage.py push --rev "$REV" --host mars
python3 stage.py push --rev "$REV" --host neo
echo "runs, queues and the $REV build are back"

say "6. Corpora the trees need on the Mac (made again, or copied from freya; can take a while)"
python3 - "$REPO" "$ROOT" "$FREYA" <<'PY'
import json, pathlib, subprocess, sys, tomllib
repo, root, freya = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), sys.argv[3]
lab, experiments = repo / 'benchmarks' / 'lab', repo / 'benchmarks' / 'experiments'
pins = json.loads((lab / 'corpora.json').read_text())
config = tomllib.loads((lab / 'hosts.toml').read_text())
needed = set()
for tree_file in (experiments / 'trees').glob('*.toml'):
    tree = tomllib.loads(tree_file.read_text())
    for node in tree['nodes'].values():
        spec_path = experiments / node['spec'] if 'spec' in node else None
        if not spec_path or not spec_path.exists():
            continue
        matrix = tomllib.loads(spec_path.read_text())['matrix']
        if 'mac' in config['links'][matrix['link']]['hosts'] and any(d.startswith('mac>') for d in matrix['direction']):
            needed.update(matrix['corpus'])
corpora = root / 'corpora'
marker = corpora / '.xsbench-corpora'
if not marker.exists():
    # The carryover saves manifests, but older versions omitted this hidden
    # ownership marker. Adopt only the known corpus directory and its records.
    known = {key.rsplit(':', 1)[0] for key in pins} | needed
    unexpected = []
    for entry in corpora.iterdir():
        record = any(entry.name == name + suffix for name in known
                     for suffix in ('.manifest.json', '.files.jsonl'))
        if entry.is_symlink() or not (record and entry.is_file()):
            unexpected.append(entry.name)
    if unexpected:
        raise SystemExit(f'{corpora}: cannot restore ownership marker; unexpected entries: {unexpected}')
    marker.write_text('owned by benchmarks/lab/corpus.py\n')
for name in sorted(needed):
    path = root / 'corpora' / name
    check = [sys.executable, str(lab / 'corpus.py'), 'verify', str(path), '--manifest', str(root / 'corpora' / f'{name}.manifest.json')]
    if path.exists() and subprocess.run(check + ['--quick'], capture_output=True).returncode == 0:
        print(f'{name}: present')
        continue
    if f'{name}:full' in pins:
        print(f'{name}: generating', flush=True)
        subprocess.run([sys.executable, str(lab / 'corpus.py'), 'generate', name, '--root', str(corpora), '--tier', 'full', '--replace'], check=True)
    else:  # a real tree cannot be made again: freya has the same pinned copy
        print(f'{name}: copying from freya', flush=True)
        subprocess.run(['rsync', '-a', '--delete', f'{freya}:/mnt/nvme/xsbench/corpora/{name}/', f'{path}/'], check=True)
    subprocess.run(check, check=True)
    print(f'{name}: verified')
PY

say "7. The dashboard"
# HoloChart, HoloCSS and the ink background are linked from sibling checkouts in ~/projects, whose
# node_modules were left out of the backup too: install each, and build a package with no dist.
for link in $(sed -n 's/.*"link:\([^"]*\)".*/\1/p' "$DASH/package.json"); do
  package=$(cd "$DASH" && cd "$link" 2>/dev/null && pwd) || fail "missing linked package $link"
  top=$(git -C "$package" rev-parse --show-toplevel)
  echo "installing $(basename "$top") for $(basename "$package")"
  if [ -f "$top/pnpm-lock.yaml" ]; then
    (cd "$top" && pnpm install --frozen-lockfile)
  elif [ -f "$top/package-lock.json" ]; then
    (cd "$top" && npm ci)
  else
    fail "no dependency lockfile in $top; check that the restore finished"
  fi
  if (cd "$package" && node -e 'process.exit(JSON.parse(require("fs").readFileSync("package.json")).scripts?.["build:lib"] ? 0 : 1)'); then
    (cd "$package" && npm run build:lib)
  elif [ ! -d "$package/dist" ]; then
    (cd "$package" && pnpm build)
  fi
done
(cd "$DASH" && pnpm install --frozen-lockfile)   # node_modules were left out of the backup; the relay uses these too
(cd "$DASH" && pnpm build)
if ! lsof -tiTCP:8787 -sTCP:LISTEN >/dev/null 2>&1; then
  (cd "$DASH" && nohup node server/index.mjs >> "$RESULTS/trees/dashboard-server.log" 2>&1 < /dev/null &)
  echo "dashboard server started (log: benchmarks/results/trees/dashboard-server.log)"
fi

say "8. Preflight on the 10GbE links"
python3 preflight.py --link mac-freya-10g --rev "$REV"
python3 preflight.py --link mac-freya-zfs-10g --rev "$REV"
python3 preflight.py --link neo-mars-1g --rev "$REV"

say "9. Resuming the trees"
python3 plan.py runner start --driver mac
python3 plan.py runner resume --driver mac
python3 plan.py runner start --driver mars
python3 plan.py runner resume --driver mars
rm -f "$RESULTS/trees/.pause"
python3 conduct.py run          # sees the run that was cut short and queues its missing blocks
python3 conduct.py status
# The dashboard invokes the conductor after each collection and every five
# minutes. Keep the controller awake without starting a duplicate loop.
dashboard_pid=$(lsof -tiTCP:8787 -sTCP:LISTEN | head -1)
if ! pgrep -f "^caffeinate -i -w $dashboard_pid$" >/dev/null; then
  (nohup caffeinate -i -w "$dashboard_pid" >> "$RESULTS/trees/conduct.log" 2>&1 < /dev/null &)
fi
echo "dashboard conductor running"

say "Done"
echo "The trees continue on dashboard.mk7s.dev. To start the runner after a reboot, add this to"
echo "crontab -e:  @reboot sh $ROOT/runner.sh"
