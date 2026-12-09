#!/usr/bin/env bash
# Shared implementation for the three exact-checkout helpers.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
name=$1
repo=$2
rev=$3
dest="$root/third_party/$name"
if [[ ! -d "$dest/.git" && ! -f "$dest/.git" ]]; then
  # Prefer an exact shallow fetch over downloading unrelated history and branches.
  if [[ -d "$repo" ]]; then
    repo="$(cd "$repo" && pwd)"
  fi
  git init --quiet "$dest"
  git -C "$dest" remote add origin "$repo"
fi
if ! git -C "$dest" cat-file -e "$rev^{commit}" 2>/dev/null; then
  git -C "$dest" fetch --depth=1 --no-tags origin "$rev"
fi
git -C "$dest" checkout --quiet --detach "$rev"
printf '%s at %s in %s\n' "$name" "$(git -C "$dest" rev-parse --short HEAD)" "$dest"
