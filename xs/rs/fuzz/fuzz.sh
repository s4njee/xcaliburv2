#!/usr/bin/env bash
# Fuzzes what xs reads from another machine (xs/backlog.md, K27; README.md here).
#
#   ./fuzz.sh SECONDS [TARGET...]   each target (default: all) for that long
#   ./fuzz.sh repro TARGET FILE...  run saved inputs once
#   ./fuzz.sh seeds                 write the starting inputs and stop
#
# It needs only the pinned toolchain, not cargo-fuzz: it passes the flags `cargo fuzz` would.
# Set SANITIZER=none to run without AddressSanitizer, and JOBS to choose how many targets run at once
# (default: one for each processor). Each target's output is in artifacts/TARGET.log.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
here=$(pwd -P)
all=(wire stream configuration filters payload receiver sender)

usage() { sed -n '2,10p' "$0" >&2; exit 2; }
[ $# -ge 1 ] || usage

host=$(rustc -vV | sed -n 's/^host: //p')
flags="--cfg fuzzing -Ccodegen-units=1"
case "${SANITIZER:-address}" in
  address) flags="$flags -Zsanitizer=address"; export RUSTC_BOOTSTRAP=1 ;;
  none) ;;
  *) usage ;;
esac
case "$host" in
  # The coverage tables are read by name; the linker must not drop them.
  *-linux-*) flags="$flags -Clink-dead-code" ;;
esac
# --target keeps the flags away from build scripts and proc macros. rustc.sh adds the coverage.
RUSTFLAGS=$flags RUSTC_WRAPPER=$here/rustc.sh cargo build --locked --release --target "$host" --bins
bin="${CARGO_TARGET_DIR:-$here/target}/$host/release"

# The receiver and sender targets write files as a hostile peer asks. They work in a temporary
# directory, and on a Mac the system stops writes anywhere else.
work=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/xs-fuzz.XXXXXX")" && pwd -P)
trap 'chmod -R u+rwx "$work" 2>/dev/null; rm -rf "$work"' EXIT
mkdir -p corpus artifacts "$work/tmp"
export XS_FUZZ_WORK="$work" HOME="$work" TMPDIR="$work/tmp"
run=()
if [ "$(uname)" = Darwin ]; then
  profile="(version 1)(allow default)(deny network*)(deny file-write*)
    (allow file-write* (subpath \"$work\") (subpath \"$here/corpus\") (subpath \"$here/artifacts\") (subpath \"/dev\"))"
  run=(sandbox-exec -p "$profile")
  export XS_FUZZ_CONTAINED=1
elif [ -n "${CI:-}" ]; then
  # The runner is thrown away afterwards.
  export XS_FUZZ_CONTAINED=1
elif command -v bwrap >/dev/null; then
  run=(bwrap --ro-bind / / --dev /dev --bind "$work" "$work" --bind "$here/corpus" "$here/corpus"
    --bind "$here/artifacts" "$here/artifacts" --unshare-net --die-with-parent)
  export XS_FUZZ_CONTAINED=1
else
  echo "fuzz.sh: no bwrap, so the session targets make no links and delete nothing" >&2
fi

if [ "$1" = repro ]; then
  [ $# -ge 3 ] || usage
  target=$2; shift 2
  ${run[@]+"${run[@]}"} "$bin/$target" "$@"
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
