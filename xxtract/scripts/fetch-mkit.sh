#!/usr/bin/env bash
set -euo pipefail
MKIT_REV=7843ec5964d357328c94771c454a4423a7ebf85f
exec "$(dirname "${BASH_SOURCE[0]}")/fetch-pinned.sh" mkit "${MKIT_REPO:-https://github.com/s4njee/mkit}" "$MKIT_REV"
