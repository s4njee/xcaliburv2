#!/bin/sh
# The tray icon (GUI-10) on a session bus of its own, with a stand-in for the
# tray of a desktop, which reads the icon and clicks in its menu. Needs Docker,
# and XXBACKUP_LINUX, a folder with xxbackupd and xxbackup-tray for Linux.
set -eu
cd "$(dirname "$0")/.."
: "${XXBACKUP_LINUX:?a folder with xxbackupd and xxbackup-tray for Linux}"

docker build -q -t xxbackup-tray - <<'EOF' >/dev/null
FROM debian:trixie-slim
RUN apt-get update -q && apt-get install -qy --no-install-recommends dbus python3-dbus python3-gi && rm -rf /var/lib/apt/lists/*
EOF
docker run --rm -v "$XXBACKUP_LINUX:/x:ro" -v "$PWD/scripts/tray.py:/tray.py:ro" \
    xxbackup-tray dbus-run-session -- python3 /tray.py
