#!/bin/sh
# Compare xxbackup with restic and borg on this computer (plan.md, QA-1 and §8.1).
#
#   run.sh DIRECTORY [SCALE] [CORPUS...]
#
# Test data, repositories and results go into a new directory in DIRECTORY, which needs about 40 GB at scale 1. It stays there.
# XXBACKUP is the program to measure: a release build. Needs restic, borg, hyperfine, jq, GNU time
# and python3. All three encrypt. restic uses its default compression, the others Zstandard 3.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
[ $# -ge 1 ] || { sed -n '2,9p' "$0" >&2; exit 2; }
base=$1; shift
scale=${1:-1}; [ $# -eq 0 ] || shift
[ $# -gt 0 ] || set -- source photos image mail small
program=${XXBACKUP:-$here/../../../../target/release/xxbackup}
[ -x "$program" ] || { echo "set XXBACKUP to a release build" >&2; exit 1; }
work=$(mktemp -d "$base/xxbackup-bench.XXXXXX")
mkdir "$work/bin" "$work/results"
ln -s "$(CDPATH='' cd -- "$(dirname -- "$program")" && pwd)/$(basename "$program")" "$work/bin/xxbackup"
PATH=$work/bin:$PATH
export PATH
echo bench > "$work/password"
export XXB_PASSWORD_FILE="$work/password" XXB_CACHE_DIR="$work/cache/xxbackup"
export RESTIC_PASSWORD_FILE="$work/password" RESTIC_CACHE_DIR="$work/cache/restic"
export BORG_PASSPHRASE=bench BORG_BASE_DIR="$work/cache/borg" BORG_RELOCATED_REPO_ACCESS_IS_OK=yes
runs=${RUNS:-3}

init() { case $1 in
    xxbackup) echo "xxbackup --repo $work/repo init -q" ;;
    restic) echo "restic -q -r $work/repo init" ;;
    borg) echo "borg init --encryption repokey-blake2 $work/repo" ;;
esac }
save() { case $1 in
    xxbackup) echo "xxbackup --repo $work/repo backup $2 -q" ;;
    restic) echo "restic -q -r $work/repo backup $2" ;;
    borg) echo "borg create --compression zstd,3 $work/repo::{now:%s%f} $2" ;;
esac }
bring() { case $1 in
    xxbackup) echo "xxbackup --repo $work/repo restore latest --target $work/out -q" ;;
    restic) echo "restic -q -r $work/repo restore latest --target $work/out" ;;
    borg) echo "cd $work/out && borg extract $work/repo::\$(borg list --last 1 --short $work/repo)" ;;
esac }
verify() { case $1 in
    xxbackup) echo "xxbackup --repo $work/repo check --read-data -q" ;;
    restic) echo "restic -q -r $work/repo check --read-data" ;;
    borg) echo "borg check --verify-data $work/repo" ;;
esac }
# corpus, tool, step, prepare command, command
measure() {
    file=$work/results/$1.$2.$3
    hyperfine --style none --warmup 0 --runs "$runs" --export-json "$file.json" --prepare "$4" "$5" >/dev/null
    # Once more for the memory.
    sh -c "$4" >/dev/null 2>&1
    command time -f %M -o "$file.memory" sh -c "$5" >/dev/null
    jq -c --arg corpus "$1" --arg tool "$2" --arg step "$3" --arg memory "$(tail -n 1 "$file.memory")" \
        '.results[0] | {$corpus, $tool, $step, median, min, max, memory_kib: ($memory | tonumber)}' \
        "$file.json" >> "$work/results/all.jsonl"
}
for corpus; do
    src=$work/data/$corpus
    mkdir -p "$src"
    python3 "$here/corpus.py" "$corpus" "$src" "$scale"
    bytes=$(du -s --apparent-size -B1 "$src" | cut -f1)
    files=$(find "$src" -type f | wc -l)
    echo "$corpus: $files files, $bytes bytes" >&2
    # Files caches do not trust a ctime of just now.
    sleep 3
    for tool in xxbackup restic borg; do
        fresh="rm -rf $work/repo $work/cache/$tool && $(init $tool)"
        measure "$corpus" $tool first "$fresh" "$(save $tool "$src")"
        measure "$corpus" $tool again true "$(save $tool "$src")"
        size=$(du -s -B1 "$work/repo" | cut -f1)
        jq -nc --arg corpus "$corpus" --arg tool $tool --argjson bytes "$bytes" --argjson files "$files" --argjson stored "$size" \
            '{$corpus, $tool, step: "size", $bytes, $files, $stored}' >> "$work/results/all.jsonl"
        measure "$corpus" $tool restore "rm -rf $work/out && mkdir $work/out" "$(bring $tool)"
        measure "$corpus" $tool check true "$(verify $tool)"
        # The changes add up over the runs and tools, which does not change their number.
        measure "$corpus" $tool changed "python3 $here/corpus.py change $src; sleep 3" "$(save $tool "$src")"
        rm -rf "$work/repo" "$work/out" "$work/cache/$tool"
    done
    rm -rf "$src"
done
{
    xxbackup --version; restic version; borg --version; uname -srm
} > "$work/results/versions.txt" 2>&1
python3 "$here/table.py" "$work/results" | tee "$work/results/table.md"
echo "results in $work/results" >&2
