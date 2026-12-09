#!/usr/bin/env bash
set -euo pipefail
exec "$(dirname "$0")/convert-media.sh" image-geometry "$@"
