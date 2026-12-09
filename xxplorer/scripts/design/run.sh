#!/usr/bin/env bash
# Run xxplorer on the design fixture in a private user+mount namespace, on a private D-Bus:
#   scripts/design/run.sh FIXTURE_DIR VIEW THEME [xxplorer args…]
# VIEW is list|icons|columns (pre-seeded as the Projects folder's view property); THEME is an
# XXPLORER_THEME value; SELECT=name selects Projects/name at startup (the artboards select
# `hearth`, or `README.md` in the context-menu board). The fixture home is bind-mounted over $HOME only inside the namespace:
# the real home, its settings and other processes are untouched.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$here/../target}")
fix=$(cd "$1" && pwd)
view=$2
theme=$3
shift 3
home=$HOME
mkdir -p "$fix/home/.local/state/xxplorer"
printf '%s name asc folders-first z2 l0 cols=modified,size,kind\t%s/Projects\n' "$view" "$home" \
  > "$fix/home/.local/state/xxplorer/views"
# Bind the executable into the fixture before hiding the repo with the home mount.
mkdir -p "$fix/bin"
binary=$(realpath "${XXPLORER_BIN:-$cargo_target/debug/xxplorer}")
[ -x "$binary" ]
touch "$fix/bin/xxplorer"
cp "$here/scripts/e2e/session.conf" "$fix/bin/session.conf"
bin="$fix/bin/xxplorer"
export SELECT=${SELECT:-}
exec unshare --user --map-root-user --mount bash -c '
  mount --bind "$5" "$4" &&
  mount --bind "$0" "$1" &&
  exec dbus-run-session --config-file="$2" -- env XXPLORER_MULTI_INSTANCE=1 XXPLORER_LOG="${XXPLORER_LOG:-}" XXPLORER_THEME="$3" \
    XDG_DATA_HOME="$1/.local/share" XDG_STATE_HOME="$1/.local/state" XDG_CONFIG_HOME="$1/.config" \
    "$4" ${SELECT:+--select} "$1/Projects${SELECT:+/$SELECT}" "${@:6}"
' "$fix/home" "$home" "$fix/bin/session.conf" "$theme" "$bin" "$binary" "$@"
