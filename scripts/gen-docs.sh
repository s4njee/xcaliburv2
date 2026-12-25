#!/bin/sh
# Regenerate the man pages (man/) and shell completions (completions/) from each tool's command
# line (plan.md CONTRACT-2). Each tool's tests check them; XCAL_BLESS=1 makes those tests write
# them instead. Pass --check to only check, as CI does. A final xxv argument selects xxv.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd -- "$root"
if [ "${1:-}" = "--check" ]; then
    unset XCAL_BLESS
    shift
else
    export XCAL_BLESS=1
fi
# xc reads CI and GITHUB_ACTIONS; its tests expect a plain environment.
run() { env -u CI -u GITHUB_ACTIONS cargo test --locked -q "$@"; }
if [ "${1:-}" = xxv ]; then
    run -p xxv --bin xxv docs_tests
    git status --short -- man completions
    exit
fi
run -p xc-cli --lib docs::
run -p xct man_page_and_completions
run -p xdis --lib -- docs:: xd::tests::man_page_and_completions
run -p xdis-cli --bin xdis2 docs_tests
run -p xs-engine --lib docs_tests
run -p xtop --lib man_page_and_completions
run -p xq --lib docs_tests
run -p xdu --lib docs_tests
run -p xnet --bin xnet docs_tests
run -p xon --lib docs_tests
run -p xsend --lib docs_tests
run -p xt --lib docs_tests
run -p xsum --lib docs_tests
run -p xxbackup --bin xxbackup docs_tests
run -p xxv --bin xxv docs_tests
run -p xxbackupd --bin xxbackupd docs_tests
git status --short -- man completions
