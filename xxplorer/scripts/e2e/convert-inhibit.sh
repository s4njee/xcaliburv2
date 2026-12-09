#!/usr/bin/env bash
# Observe the real one-minute threshold using labwc and a private fake logind.
# Requires systemd-inhibit and target/debug/examples/fake_logind.
set -euo pipefail
exec "$(dirname "$0")/convert-media.sh" inhibit "$@"
