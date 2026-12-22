#!/bin/sh
# Check the rebuild without running the rest of the suite or needing real encode inputs.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../../.." && pwd)
cd -- "$root"
: "${CARGO_BUILD_JOBS:=8}"
export CARGO_BUILD_JOBS
set -- -p x-process -p xdis-agent -p xdis-cli -p xdis-core -p xdis-fleet -p xdis-monitor -p xdis-pipeline -p xdis-sched -p xdis-store -p xdis-wire
cargo fmt "$@" --check
cargo clippy --locked "$@" --all-targets --no-deps -- -D warnings
cargo test --locked "$@"
