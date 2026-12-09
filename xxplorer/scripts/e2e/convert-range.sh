#!/usr/bin/env bash
set -euo pipefail
engine="$(dirname "$0")/convert-media.sh"
"$engine" range "$1"
"$engine" chapter-range "$1/chapters"
