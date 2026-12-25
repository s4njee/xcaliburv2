#!/usr/bin/env bash
# Use xtop in tmux as a person would: start it, stop it with Ctrl+Z, bring it back, ask for help,
# resize, quit. At 80 x 24 and 120 x 40, in colour, in 256 colours with ASCII, and in none.
#
#   smoke-terminals.sh XTOP                        in this machine's shell
#   smoke-terminals.sh XTOP ssh -t HOST bash       in a shell over ssh, where XTOP is a path there;
#                                                  also closes the connection while xtop runs
set -euo pipefail

xtop=${1:?xtop program required}
shift
shell=("$@")
[ $# -gt 0 ] || shell=(bash --norc)
TMUX_TMPDIR=$(mktemp -d)
export TMUX_TMPDIR LANG=C.UTF-8
unset TMUX
trap 'tmux -L xtop kill-server 2>/dev/null || true; rm -rf "$TMUX_TMPDIR"' EXIT

keys() { tmux -L xtop send-keys "$@"; }

sees() { # what is checked, the text to wait for
  for _ in $(seq 40); do
    if tmux -L xtop capture-pane -p | grep -q -- "$2"; then return; fi
    sleep 0.25
  done
  echo "FAILED: $1. The screen:" >&2
  tmux -L xtop capture-pane -p >&2
  exit 1
}

begin() { # width, height
  tmux -L xtop kill-server 2>/dev/null || true
  tmux -L xtop -f /dev/null new-session -d -x "$1" -y "$2" "$(printf '%q ' "${shell[@]}")"
  sleep 1
  keys "PS1='rea''dy> '; clear" Enter
  sees "a shell" "^ready>"
}

use() { # width, height, options
  begin "$1" "$2"
  keys "$xtop ${*:3}" Enter
  sees "starts" "processes / all"
  keys C-z
  sees "Ctrl+Z" "^ready>"
  sleep 1
  keys fg Enter
  sees "fg" "processes / all"
  keys '?'
  sees "a key after fg" "quit xtop"
  keys Escape
  # crossterm can miss a key that comes together with a resize until the next key.
  sleep 1
  tmux -L xtop resize-window -x 100 -y 30
  sleep 1
  sees "resize" "processes / all"
  keys q
  sees "quit" "^ready>"
  keys "echo status \$? end" Enter
  sees "status 0" "^status 0 end"
  echo "ok: $1 x $2 ${*:3}"
}

use 80 24
use 120 40
use 80 24 --ascii --no-mouse --color indexed
use 80 24 --color never
if [ $# -gt 0 ]; then
  begin 80 24
  keys "$xtop --interval 5" Enter
  sees "starts" "processes / all"
  tmux -L xtop kill-server
  sleep 2
  begin 80 24
  keys "pgrep -f '[-]-interval 5' > /dev/null; echo left \$? end" Enter
  sees "a closed connection ends xtop" "^left 1 end"
  echo "ok: a closed connection"
fi
