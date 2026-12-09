#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
sibling="$root/../xxplorer"
if [[ -d "$sibling/.git" || -f "$sibling/.git" ]]; then
  default_repo="$sibling"
else
  default_repo="https://github.com/s4njee/xxplorer"
fi
XXPLORER_REV=c53afb29f2a7d11389812b5275e2858875dc9576
exec "$root/scripts/fetch-pinned.sh" xxplorer "${XXPLORER_REPO:-$default_repo}" "$XXPLORER_REV"
