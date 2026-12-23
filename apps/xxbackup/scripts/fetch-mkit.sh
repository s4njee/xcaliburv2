#!/usr/bin/env bash
# Optional source checkout for UI work. Cargo uses the workspace pin directly.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
dest=third_party/mkit
read -r repo rev < <(python3 - <<'PY'
import tomllib
with open("../../Cargo.toml", "rb") as manifest:
    mkit = tomllib.load(manifest)["workspace"]["dependencies"]["mkit"]
print(mkit["git"], mkit["rev"])
PY
)
if [[ ! -d "$dest/.git" ]]; then
    mkdir -p third_party
    git clone --depth 1 "${MKIT_REPO:-$repo}" "$dest"
fi
if ! git -C "$dest" cat-file -e "$rev^{commit}" 2>/dev/null; then
    git -C "$dest" fetch --depth 1 origin "$rev"
fi
if [[ "$(git -C "$dest" rev-parse HEAD)" != "$rev" ]]; then
    git -C "$dest" checkout --detach "$rev"
fi
echo "mkit at $rev in $PWD/$dest"
