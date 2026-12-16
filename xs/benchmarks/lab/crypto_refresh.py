#!/usr/bin/env python3
"""Record the lab's authenticated SSH negotiation and endpoint versions."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys

from preflight import HERE, SSH, jump_for, load
from probe import parse_key_values, run, utc


REMOTE_VERSION = r'''
set -e
hostname
uname -s
uname -r
if [ -x /usr/bin/sw_vers ]; then
    printf 'PRETTY_NAME=macOS %s (%s)\n' "$(/usr/bin/sw_vers -productVersion)" "$(/usr/bin/sw_vers -buildVersion)"
elif [ -r /etc/os-release ]; then
    cat /etc/os-release
fi
'''

SSH_SERVER_BANNER = r'^debug1: Remote protocol version \S+, remote software version (.+)'
SSH_FIELDS = {
    'key_exchange': r'kex: algorithm: (\S+)',
    'host_key': r'kex: host key algorithm: (\S+)',
    'cipher_to_server': r'kex: client->server cipher: (\S+)',
    'cipher_from_server': r'kex: server->client cipher: (\S+)',
}
VERSION_FIELDS = ('os', 'system', 'kernel', 'server_ssh')


def observe(host):
    target = host['ssh']
    # Keep the user's cipher policy but always measure a new authenticated handshake.
    command = [*SSH, '-v', '-oStrictHostKeyChecking=yes', '-oUpdateHostKeys=no',
               '-oControlMaster=no', '-oControlPath=none', '-oClearAllForwardings=yes',
               *jump_for(target), '--', target, REMOTE_VERSION]
    try:
        result = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                errors='replace', timeout=20, env={**os.environ, 'LC_ALL': 'C'})
    except subprocess.TimeoutExpired:
        return {'error': 'SSH probe timed out'}
    except OSError as error:
        return {'error': str(error)}
    if result.returncode:
        messages = [line for line in result.stderr.splitlines()
                    if line.startswith(('ssh:', 'Host key verification')) or ': Permission denied' in line]
        return {'error': messages[-1] if messages else f'SSH command exited {result.returncode}'}

    lines = result.stdout.splitlines()
    expected = host['hostname']
    if not lines or lines[0] != expected:
        observed = lines[0] if lines else 'no hostname'
        return {'error': f'expected {expected}, got {observed}'}
    if len(lines) < 3:
        return {'error': 'endpoint did not report its OS and kernel'}

    facts = {'hostname': lines[0], 'system': lines[1], 'kernel': lines[2]}
    facts['os'] = parse_key_values('\n'.join(lines[3:])).get('PRETTY_NAME', '').strip('"') or facts['system']
    banners = list(re.finditer(SSH_SERVER_BANNER, result.stderr, re.M))
    if not banners:
        return {'error': 'SSH did not report the server version'}
    # A ProxyJump connection can log first. Use only the negotiation for the final target.
    server = banners[-1]
    facts['server_ssh'] = server.group(1)
    trace = result.stderr[server.end():]
    for key, pattern in SSH_FIELDS.items():
        match = re.search(r'^debug1: ' + pattern, trace, re.M)
        if not match:
            return {'error': f'SSH did not report {key}'}
        facts[key] = match.group(1)
    return facts


def compare_versions(current, previous):
    for name, facts in current.items():
        old = previous.get(name)
        if 'error' not in facts and old is not None and 'error' not in old:
            facts['version_changes'] = {
                key: {'previous': old[key], 'current': facts[key]}
                for key in VERSION_FIELDS if key in old and old[key] != facts[key]
            }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', type=Path, default=HERE / 'hosts.toml')
    parser.add_argument('--previous', type=Path, help='flag OS, kernel, and SSH server changes against this earlier report')
    parser.add_argument('host', nargs='+', help='benchmark host name from hosts.toml')
    args = parser.parse_args(argv)
    try:
        hosts = load(args.config)['hosts']
        previous = json.loads(args.previous.read_text())['hosts'] if args.previous else {}
    except (OSError, KeyError, TypeError, ValueError) as error:
        parser.error(str(error))
    if not isinstance(previous, dict) or any(not isinstance(entry, dict) for entry in previous.values()):
        parser.error('previous report does not have per-host observations')
    names = list(dict.fromkeys(args.host))
    unknown = set(names) - hosts.keys()
    if unknown:
        parser.error('unknown benchmark host: ' + ', '.join(sorted(unknown)))

    status, stdout, stderr = run(['ssh', '-V'], timeout=5)
    ssh_version = (stderr or stdout).strip() if status == 0 else None
    with ThreadPoolExecutor(max_workers=min(4, len(names))) as workers:
        observations = dict(zip(names, workers.map(observe, (hosts[name] for name in names))))
    if args.previous:
        compare_versions(observations, previous)
    report = {'utc': utc(), 'controller': socket.gethostname(), 'client_ssh': ssh_version, 'hosts': observations}
    print(json.dumps(report, indent=2))
    return int(any('error' in facts for facts in observations.values()))


if __name__ == '__main__':
    sys.exit(main())
