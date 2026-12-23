#!/usr/bin/env python3
"""An SSH transport stand-in that still runs a real agent or xs server over stdio."""
import os
import shlex
import sys
from pathlib import Path

args = sys.argv[1:]
i = 0
while i < len(args) and args[i].startswith('-'):
    if args[i] == '--':
        i += 1
        break
    i += 2 if args[i] in ('-F', '-l', '-p', '-o') else 1
host, *command = args[i:]
os.environ['XDIS2_FAKE_HOST'] = host
if (Path(os.environ.get('XDIS2_FAKE_DOWN', '/nowhere')) / host).exists():
    sys.exit(f'ssh: connect to host {host} port 22: No route to host')
command = ['/bin/sh', '-c', ' '.join(command)]
if len(args[i + 1:]) == 1:
    words = shlex.split(args[i + 1])
    if words[:2] == ['/bin/sh', '-c']:
        command = words
pid_dir = os.environ.get('XDIS2_FAKE_AGENT_PIDS')
if pid_dir:
    words = shlex.split(command[2])
    if 'agent' in words and '--stdio' in words:
        pid = Path(pid_dir) / f'{host}.pid'
        staging = pid.with_suffix(f'.{os.getpid()}.tmp')
        staging.write_text(str(os.getpid()))
        staging.replace(pid)
os.execv(command[0], command)
