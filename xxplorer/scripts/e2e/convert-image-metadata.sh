#!/usr/bin/env bash
# Requires exiv2 to generate an image with capture fields and embedded XMP/GPS.
set -euo pipefail
exec "$(dirname "$0")/convert-media.sh" image-metadata "$@"
