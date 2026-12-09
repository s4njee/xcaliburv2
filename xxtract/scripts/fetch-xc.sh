#!/usr/bin/env bash
set -euo pipefail
# Temporary development snapshot, not an upstream Cargo git pin.
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
sibling="$root/../xc"
if [[ -d "$sibling/.git" || -f "$sibling/.git" ]]; then
  default_repo="$sibling"
else
  default_repo="https://github.com/s4njee/xc"
fi
XC_DEV_REV=2f71a40b7d6ba09987e6ac4ae0adcf195a830e7f
if ! "$root/scripts/fetch-pinned.sh" xc "${XC_REPO:-$default_repo}" "${XC_REV:-$XC_DEV_REV}"; then
  printf '%s\n' 'The engine API is not published yet. Set XC_REPO to an xc checkout containing the development commit.' >&2
  exit 1
fi
