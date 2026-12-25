#!/usr/bin/env bash
# Check that xs, xtop and xxplorer carry the version they are released under.
#
#   check-release-versions.sh [TAG]
#
# With a tag such as v0.2.0 or v0.2.0-rc.1, each version must be 0.2.0. Without one, the versions
# must only agree with each other: the programs come from one release.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

# The crates whose version a user sees: `xs --version`, `xtop --version`, `xxplorer --version`
# (also the Mac app's version), the About window, and the name in xxdu's exports.
manifests=(
  xs/rs/xs-engine/Cargo.toml
  tools/xtop/Cargo.toml
  xxplorer/crates/xxplorer/Cargo.toml
  xxplorer/crates/xx-ui/Cargo.toml
  xxplorer/crates/xx-du/Cargo.toml
)
version_of() { sed -n 's/^version = "\(.*\)"$/\1/p' "$1" | head -n 1; }

if [[ -n ${1:-} ]]; then
  expected="${1#v}"
  expected="${expected%%-*}"
else
  expected="$(version_of "${manifests[0]}")"
fi

failed=0
for manifest in "${manifests[@]}"; do
  version="$(version_of "$manifest")"
  if [[ -z $version || $version != "$expected" ]]; then
    echo "$manifest has version ${version:-(none)}, expected $expected" >&2
    failed=1
  fi
done
((failed)) || echo "xs, xtop and xxplorer are at version $expected"
exit "$failed"
