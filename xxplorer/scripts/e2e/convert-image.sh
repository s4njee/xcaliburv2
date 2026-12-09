#!/usr/bin/env bash
# Requires exiv2 to tag the JPEG fixture and check TIFF metadata round-trips.
set -euo pipefail
exec "$(dirname "$0")/convert-media.sh" image "$@"
