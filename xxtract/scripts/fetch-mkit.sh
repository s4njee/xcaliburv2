#!/usr/bin/env bash
set -euo pipefail
MKIT_REV=11a9106e88f2b4979603526e38d9b86aa1f0f77b
exec "$(dirname "${BASH_SOURCE[0]}")/fetch-pinned.sh" mkit "${MKIT_REPO:-https://github.com/s4njee/mkit}" "$MKIT_REV"
