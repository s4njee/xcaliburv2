#!/usr/bin/env bash
# Build xxplorer and pack it for other Linux machines: the programs, their desktop files and
# icons, and install-local.sh, which installs them for one user. Prints the package's path.
#
#   scripts/package-linux.sh [OUTPUT_DIRECTORY]
#
# The programs use the system's libraries, so the machine that builds decides the oldest
# distribution they start on.
set -euo pipefail
if [[ $(uname -s) != Linux ]]; then
  echo "package-linux.sh packs the Linux app; on a Mac use bundle-macos.sh." >&2
  exit 1
fi
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
target="${CARGO_TARGET_DIR:-$root/target}"
output="${1:-$target/package}"
mkdir -p "$output"
output="$(cd "$output" && pwd)"
name="xxplorer-linux-$(uname -m)"

(cd "$root" && cargo build --locked --release -p xxplorer --bins --target-dir "$target" >&2)

staging="$(mktemp -d)"
trap 'rm -rf -- "$staging"' EXIT
package="$staging/$name"
mkdir -p "$package/bin" "$package/scripts" "$package/assets/icons" "$package/docs/man"
for program in xxplorer xxplorer-thumbnailer xxdu xximg; do
  install -m755 "$target/release/$program" "$package/bin/$program"
done
install -m755 "$root/xxplorer/scripts/install-local.sh" "$package/scripts/"
install -m644 "$root"/xxplorer/assets/*.desktop "$root"/xxplorer/assets/*.service \
  "$root"/xxplorer/assets/*.metainfo.xml "$package/assets/"
install -m644 "$root"/xxplorer/docs/man/*.1 "$package/docs/man/"
cp -R "$root/xxplorer/assets/icons/hicolor" "$package/assets/icons/"
install -m644 "$root/LICENSE-APACHE" "$root/LICENSE-MIT" "$package/"
tar -C "$staging" --owner=0 --group=0 --sort=name -czf "$output/$name.tar.gz" "$name"
printf '%s\n' "$output/$name.tar.gz"
