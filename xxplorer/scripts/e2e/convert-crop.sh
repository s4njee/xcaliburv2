#!/usr/bin/env bash
set -euo pipefail
engine="$(dirname "$0")/convert-media.sh"
"$engine" crop "$1/automatic"
"$engine" crop-custom "$1/custom"
