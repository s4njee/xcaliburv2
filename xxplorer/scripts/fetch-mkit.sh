#!/usr/bin/env bash
# Fetch the full mkit source tree (GPUI component kit + design tokens + book) into third_party/mkit,
# checked out at the exact revision xxplorer pins. Safe to re-run. See plan.md §2.3.
set -euo pipefail
MKIT_REPO="${MKIT_REPO:-https://github.com/s4njee/mkit}"
MKIT_REV="${MKIT_REV:-7843ec5964d357328c94771c454a4423a7ebf85f}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="$ROOT/third_party/mkit"
if [ ! -d "$DEST/.git" ]; then
  mkdir -p "$ROOT/third_party"
  git clone "$MKIT_REPO" "$DEST"
fi
git -C "$DEST" fetch --quiet origin
git -C "$DEST" checkout --quiet "$MKIT_REV"
echo "mkit at $(git -C "$DEST" rev-parse --short HEAD) in $DEST"
