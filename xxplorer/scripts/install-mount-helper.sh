#!/usr/bin/env bash
# Install xxplorer's mount helper for kernel SMB and NFS mounts (share backlog N16). Run as
# root, after building:
#
#   cargo build --release -p xxplorer --bin xxplorer-mount-helper
#   sudo scripts/install-mount-helper.sh              install the helper and its polkit action
#   sudo scripts/install-mount-helper.sh --uninstall
#
# It installs two files, and changes nothing else:
#   /usr/lib/xxplorer/xxplorer-mount-helper               (root, 0755)
#   /usr/share/polkit-1/actions/dev.xxplorer.mount-helper.policy
# Shares mount under /run/media/$USER/net. mount.cifs (cifs-utils) and mount.nfs (nfs-utils)
# do the mounting.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$ROOT/../target}")
HELPER=/usr/lib/xxplorer/xxplorer-mount-helper
POLICY=/usr/share/polkit-1/actions/dev.xxplorer.mount-helper.policy

if [ "$(id -u)" -ne 0 ]; then
  echo "Run this as root: sudo $0 $*" >&2
  exit 1
fi
if [ "${1:-}" = "--uninstall" ]; then
  rm -vf "$HELPER" "$POLICY"
  rmdir -v --ignore-fail-on-non-empty /usr/lib/xxplorer 2>/dev/null || true
  exit 0
fi
built="$cargo_target/release/xxplorer-mount-helper"
if [ ! -x "$built" ]; then
  echo "Build it first: cargo build --release -p xxplorer --bin xxplorer-mount-helper" >&2
  exit 1
fi
install -v -Dm755 -o root -g root "$built" "$HELPER"
install -v -Dm644 -o root -g root "$ROOT/assets/dev.xxplorer.mount-helper.policy" "$POLICY"
for tool in mount.cifs mount.nfs; do
  command -v "$tool" >/dev/null || echo "note: $tool isn't installed; those shares won't mount" >&2
done
