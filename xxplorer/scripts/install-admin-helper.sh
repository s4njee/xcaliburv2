#!/usr/bin/env bash
# Install xxplorer's administrator helper (PLAN-ADMIN), which tries a refused file operation again
# as root, after the system has asked for the administrator password. Run as root, after building:
#
#   cargo build --release -p xxplorer --bin xxplorer-admin-helper
#   sudo scripts/install-admin-helper.sh              install the helper and its polkit action
#   sudo scripts/install-admin-helper.sh --uninstall
#
# It installs two files, and changes nothing else:
#   /usr/lib/xxplorer/xxplorer-admin-helper               (root, 0755)
#   /usr/share/polkit-1/actions/dev.xxplorer.admin-helper.policy
# The helper keeps its journals in /var/lib/xxplorer-admin and logs each change:
#   journalctl -t xxplorer-admin-helper
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$ROOT/../target}")
HELPER=/usr/lib/xxplorer/xxplorer-admin-helper
POLICY=/usr/share/polkit-1/actions/dev.xxplorer.admin-helper.policy
JOBS=/var/lib/xxplorer-admin

if [ "$(id -u)" -ne 0 ]; then
  echo "Run this as root: sudo $0 $*" >&2
  exit 1
fi
if [ "${1:-}" = "--uninstall" ]; then
  rm -vf "$HELPER" "$POLICY"
  rmdir -v --ignore-fail-on-non-empty /usr/lib/xxplorer 2>/dev/null || true
  # A journal left there belongs to a change that was cut short, so it is kept.
  rmdir -v --ignore-fail-on-non-empty "$JOBS" 2>/dev/null || true
  exit 0
fi
built="$cargo_target/release/xxplorer-admin-helper"
if [ ! -x "$built" ]; then
  echo "Build it first: cargo build --release -p xxplorer --bin xxplorer-admin-helper" >&2
  exit 1
fi
install -v -Dm755 -o root -g root "$built" "$HELPER"
install -v -Dm644 -o root -g root "$ROOT/assets/dev.xxplorer.admin-helper.policy" "$POLICY"
command -v pkexec >/dev/null || echo "note: pkexec isn't installed; nothing can ask for the password" >&2
