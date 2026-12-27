#!/usr/bin/env bash
# Fuzzes what xxplorer reads from files, programs and people (backlog.md, WIN-CI06; README.md here).
#
#   ./fuzz.sh SECONDS [TARGET...]   each target (default: all) for that long
#   ./fuzz.sh repro TARGET FILE...  run saved inputs once
#   ./fuzz.sh seeds                 write the starting inputs and stop
#
# It needs only the pinned toolchain, not cargo-fuzz: it passes the flags `cargo fuzz` would.
# Set SANITIZER=none to run without AddressSanitizer, as it always does on Windows, and JOBS to choose
# how many targets run at once (default: one for each processor). Each target's output is in
# artifacts/TARGET.log.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
here=$(pwd -P)
all=(paths config desktop system models text archive)

usage() { sed -n '2,11p' "$0" >&2; exit 2; }
[ $# -ge 1 ] || usage

# The archive reader is built in, as in the app on a Mac and on Windows. Linux links the system's.
export XX_BUNDLED_LIBARCHIVE=1
host=$(rustc -vV | sed -n 's/^host: //p')
flags="--cfg fuzzing -Ccodegen-units=1"
sanitizer=address
case "$host" in
  # The two Windows-only readers. AddressSanitizer would need Visual Studio's own runtime there.
  *-windows-*) all+=(drops); sanitizer=none ;;
esac
case "${SANITIZER:-$sanitizer}" in
  address) flags="$flags -Zsanitizer=address"; export RUSTC_BOOTSTRAP=1 ;;
  none) ;;
  *) usage ;;
esac
case "$host" in
  # The coverage tables are read by name; the linker must not drop them.
  *-linux-*) flags="$flags -Clink-dead-code" ;;
  # The entry point is libFuzzer's.
  *-windows-msvc) flags="$flags -Clink-arg=/include:main" ;;
esac
target=${CARGO_TARGET_DIR:-$here/target}
mkdir -p "$target"
rustc --edition 2024 -o "$target/wrapper.exe" wrapper.rs
# --target keeps the flags away from build scripts and proc macros. The wrapper adds the coverage.
RUSTFLAGS=$flags RUSTC_WRAPPER=$target/wrapper.exe cargo build --locked --release --target "$host" --bins
bin="$target/$host/release"

# The archive target writes files as a hostile archive asks. It works in a temporary directory, and
# the system stops writes anywhere else.
work=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/xxplorer-fuzz.XXXXXX")" && pwd -P)
trap 'chmod -R u+rwx "$work" 2>/dev/null; rm -rf "$work"' EXIT
mkdir -p corpus artifacts "$work/tmp"
export HOME="$work" TMPDIR="$work/tmp"
case "$host" in
  *-windows-*) TEMP=$(cygpath -w "$TMPDIR"); export TEMP TMP="$TEMP" ;;
esac
run=()
if [ "$(uname)" = Darwin ]; then
  profile="(version 1)(allow default)(deny network*)(deny file-write*)
    (allow file-write* (subpath \"$work\") (subpath \"$here/corpus\") (subpath \"$here/artifacts\") (subpath \"/dev\"))"
  run=(sandbox-exec -p "$profile")
elif [ -n "${CI:-}" ]; then
  : # The runner is thrown away afterwards.
elif [[ $host = *-windows-* ]]; then
  echo "fuzz.sh: on Windows it runs only in CI: nothing here keeps the archive target's writes in" \
    "a temporary directory" >&2
  exit 1
elif command -v bwrap >/dev/null; then
  run=(bwrap --ro-bind / / --dev /dev --bind "$work" "$work" --bind "$here/corpus" "$here/corpus"
    --bind "$here/artifacts" "$here/artifacts" --unshare-net --die-with-parent)
else
  echo "fuzz.sh: install bwrap; it keeps the archive target's writes in a temporary directory" >&2
  exit 1
fi

if [ "$1" = repro ]; then
  [ $# -ge 3 ] || usage
  name=$2; shift 2
  ${run[@]+"${run[@]}"} "$bin/$name" "$@"
  exit
fi
${run[@]+"${run[@]}"} "$bin/seeds" "$here/corpus"
[ "$1" != seeds ] || exit 0
[[ "$1" =~ ^[0-9]+$ ]] || usage
seconds=$1; shift
[ $# -gt 0 ] || set -- "${all[@]}"

jobs=${JOBS:-$(getconf _NPROCESSORS_ONLN)}
[[ "$jobs" =~ ^[1-9][0-9]*$ ]] || usage

fuzz() {
  mkdir -p "corpus/$1" "artifacts/$1"
  ${run[@]+"${run[@]}"} "$bin/$1" "corpus/$1" -artifact_prefix="artifacts/$1/" \
    -max_total_time="$seconds" -timeout=10 -rss_limit_mb=4096 -max_len=65536 -print_final_stats=1 \
    >"artifacts/$1.log" 2>&1
}

failed=()
while [ $# -gt 0 ]; do
  batch=("${@:1:$jobs}"); shift ${#batch[@]}
  echo "== ${batch[*]}: $seconds s"
  pids=()
  for target in "${batch[@]}"; do fuzz "$target" & pids+=($!); done
  for i in "${!batch[@]}"; do
    target=${batch[$i]}
    if wait "${pids[$i]}"; then
      echo "$target: $(grep DONE "artifacts/$target.log" || true)"
    else
      failed+=("$target")
      echo "$target failed:"; tail -60 "artifacts/$target.log"
    fi
  done
done
if [ ${#failed[@]} -gt 0 ]; then
  echo "failed: ${failed[*]} (inputs in $here/artifacts)" >&2
  exit 1
fi
