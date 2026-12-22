#!/usr/bin/env python3
"""Check ownership, consent and rollback with isolated service and firewall fixtures."""

import json
import os
from pathlib import Path
import pty
import subprocess
import sys
import tempfile


FIREWALL = """#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

args = sys.argv[1:]
if args == ['--state']:
    print('running')
    sys.exit(0)
if args == ['--get-default-zone']:
    print('public')
    sys.exit(0)
assert '--zone=public' in args
store = Path(os.environ['XSH_FIXTURE']) / 'firewall.json'
scope = 'permanent' if '--permanent' in args else 'runtime'
action, port = args[-1].split('=')
rule = f'{scope}:{port}'
rules = json.loads(store.read_text())
if action == '--query-port':
    sys.exit(0 if rule in rules else 1)
if action == '--add-port':
    if rule == 'runtime:47825/udp' and (store.parent / 'fail').exists():
        sys.exit(13)
    assert rule not in rules
    rules.append(rule)
else:
    assert action == '--remove-port'
    rules.remove(rule)
store.write_text(json.dumps(rules))
"""

LINGER = """#!/bin/sh
case "$1" in
    show-user)
        if [ -e "$XSH_FIXTURE/linger" ]; then echo yes; else echo no; fi ;;
    enable-linger) : > "$XSH_FIXTURE/linger" ;;
    disable-linger) rm "$XSH_FIXTURE/linger" ;;
    *) exit 1 ;;
esac
"""


def exercise(xsh, home):
    tools = home / 'bin'
    tools.mkdir()
    for name, contents in [('systemctl', '#!/bin/sh\nexit 0\n'),
                           ('loginctl', LINGER), ('firewall-cmd', FIREWALL)]:
        command = tools / name
        command.write_text(contents)
        command.chmod(0o700)

    config = home / '.config/xcalibur'
    config.mkdir(parents=True)
    (config / 'xsh.toml').write_text('[net]\nport = 47825\n')
    units = home / '.config/systemd/user'
    record = units / '.xsh-firewall.json'
    linger = home / 'linger'
    store = home / 'firewall.json'
    initial = ['runtime:47825/tcp', 'permanent:47825/udp']
    store.write_text(json.dumps(initial))

    env = os.environ | {
        'HOME': str(home),
        'PATH': f'{tools}:{os.environ["PATH"]}',
        'XDG_CONFIG_HOME': str(home / '.config'),
        'XDG_STATE_HOME': str(home / '.local/state'),
        'XSH_FIXTURE': str(home),
    }
    env.pop('XCAL_XSH_CONFIG', None)

    def run(*args, replies=None, ok=True):
        stdin = subprocess.DEVNULL
        if replies is not None:
            master, stdin = pty.openpty()
        try:
            if replies is not None:
                os.write(master, replies)
            result = subprocess.run([xsh, *args], env=env, capture_output=True,
                                    stdin=stdin, timeout=12)
        finally:
            if replies is not None:
                os.close(master)
                os.close(stdin)
        assert (result.returncode == 0) == ok, result
        return result.stdout

    dry_run = run('install', '--dry-run')
    assert b'ListenStream=0.0.0.0:47825' in dry_run and b'ListenDatagram=0.0.0.0:47825' in dry_run
    watchdog = {b'Type=notify', b'NotifyAccess=main', b'WatchdogSec=30s', b'Restart=on-failure'}
    assert watchdog <= set(dry_run.splitlines()), dry_run
    assert not units.exists() and not (config / 'identity').exists()
    run('install')
    run('install', replies=b'n\nn\n')
    assert not record.exists() and not linger.exists() and json.loads(store.read_text()) == initial

    run('install', replies=b'y\ny\n')
    assert linger.exists() and len(json.loads(record.read_text())) == 2
    assert record.stat().st_mode & 0o777 == 0o600
    run('install', replies=b'y\n')
    assert len(json.loads(store.read_text())) == 4
    run('uninstall')
    assert not record.exists() and not linger.exists() and json.loads(store.read_text()) == initial

    (home / 'fail').touch()
    run('install', replies=b'y\ny\n', ok=False)
    assert not record.exists() and not linger.exists() and json.loads(store.read_text()) == initial
    assert not (units / 'xsh.service').exists() and not (units / 'xsh.socket').exists()
    assert (config / 'identity/secret.key').is_file()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='xsh-install-') as directory:
        exercise(Path(sys.argv[1]).resolve(), Path(directory))
    print('Verified installer consent, rule ownership, lingering, and rollback')
