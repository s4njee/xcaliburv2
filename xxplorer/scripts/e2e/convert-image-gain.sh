#!/usr/bin/env bash
# Requires avifgainmaputil to generate and verify a real AVIF HDR gain map.
set -euo pipefail
exec "$(dirname "$0")/convert-media.sh" image-gain "$@"
