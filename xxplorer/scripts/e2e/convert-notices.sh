#!/usr/bin/env bash
# Private Wayland and D-Bus success/reveal and encoder-failure/clipboard checks.
# Requires target/debug/examples/fake_plasma in addition to the conversion fixtures.
set -euo pipefail
exec "$(dirname "$0")/convert-media.sh" notice "$@"
