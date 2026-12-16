#!/usr/bin/env python3
"""Compare Ed25519 and hybrid host and user keys on a private OpenSSH fixture."""

import argparse
import json
from pathlib import Path, PurePosixPath
import random
import re
import shlex
import subprocess
import sys
import tempfile

from ssh_setup import KEX, SSH, connection, measure_ssh

ALIAS = 'xs-identity-bench'
KEYS = ('ed25519', 'mldsa44-ed25519')
HOST_KEY = re.compile(r'^debug1: kex: host key algorithm: (\S+)', re.M)
USER_SIGNATURE = re.compile(r'^debug3: sign_and_send_pubkey: signing using (\S+)', re.M)


def execute(argv, data=None):
    return subprocess.run(argv, input=data, capture_output=True, check=True, timeout=20).stdout


def check_identity(trace, algorithm):
    if HOST_KEY.findall(trace) != [algorithm] or USER_SIGNATURE.findall(trace) != [algorithm]:
        raise RuntimeError(f'SSH did not authenticate both identities using {algorithm}\n{trace}')


def fixture(options, host, user, remote, local, key_type):
    algorithm = f'ssh-{key_type}'
    identity = local / key_type
    execute(['ssh-keygen', '-q', '-N', '', '-t', key_type, '-f', identity])
    public = ' '.join(identity.with_suffix('.pub').read_text().split()[:2]) + '\n'
    files = remote / key_type
    execute([*options, '--', host, shlex.join(['mkdir', '-m', '700', '--', str(files)])])

    def remote_write(name, data):
        execute([*options, '--', host, f'umask 077; cat > {shlex.quote(str(files / name))}'], data.encode())

    host_key = str(files / 'host')
    execute([*options, '--', host, shlex.join(['ssh-keygen', '-q', '-N', '', '-t', key_type, '-f', host_key])])
    host_public = execute([*options, '--', host, shlex.join(['cat', host_key + '.pub'])]).decode()
    known = local / f'{key_type}.known_hosts'
    known.write_text(f'{ALIAS} ' + ' '.join(host_public.split()[:2]) + '\n')
    remote_write('authorized_keys', public)
    remote_write('sshd_config', f'''HostKey {host_key}
HostKeyAlgorithms {algorithm}
PubkeyAcceptedAlgorithms {algorithm}
AuthorizedKeysFile {files / 'authorized_keys'}
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
AllowUsers {user}
''')
    bridge = shlex.join(['python3', str(remote / 'ssh_setup_peer.py'), '--sshd', '/usr/bin/sshd',
                         '--config', str(files / 'sshd_config'), '--results', str(files)])
    # The timing is for a fresh inner SSH connection over the same already-open outer master.
    proxy = shlex.join(['ssh', '-S', options[options.index('-S') + 1], '-T', '-oControlMaster=no',
                        '-oBatchMode=yes', '-oStrictHostKeyChecking=yes', '--', host, bridge])
    command = [*SSH, '-vvv', '-F', '/dev/null', '-S', 'none', '-oIdentitiesOnly=yes', '-oIdentityAgent=none',
               '-oGlobalKnownHostsFile=/dev/null', '-i', str(identity), '-o', f'UserKnownHostsFile={known}',
               '-o', f'HostKeyAlgorithms={algorithm}', '-o', f'PubkeyAcceptedAlgorithms={algorithm}',
               '-o', f'KexAlgorithms={KEX[0]}', '-o', f'ProxyCommand={proxy}', '--', f'{user}@{ALIAS}', "printf 'x'"]
    return command, {'known_hosts_bytes': known.stat().st_size, 'authorized_keys_bytes': len(public.encode())}


def collect(args):
    rng = random.Random(args.seed)
    args.delay_ms = 0
    args.ssh_option = []
    with tempfile.TemporaryDirectory(prefix='xs-k44-') as temporary:
        local = Path(temporary)
        with connection(args, KEX[0], True, local) as (options, _, _):
            remote = PurePosixPath(execute([*options, '--', args.host, 'mktemp -d "$HOME/.xs-identity.XXXXXXXX"']).decode().strip())
            if not remote.is_absolute() or not re.fullmatch(r'\.xs-identity\.[a-zA-Z0-9]{8}', remote.name):
                raise RuntimeError('peer did not create the expected scratch directory')
            try:
                user = execute([*options, '--', args.host, 'id -un']).decode().strip()
                if not re.fullmatch(r'[a-zA-Z_][a-zA-Z_0-9-]*', user):
                    raise RuntimeError('peer returned an unexpected username')
                version = subprocess.run(['ssh', '-V'], capture_output=True, text=True, check=True).stderr.strip()
                server_version = execute([*options, '--', args.host, '/usr/bin/sshd -V 2>&1']).decode().strip()
                source = Path(__file__).with_name('ssh_setup_peer.py').read_bytes()
                target = shlex.quote(str(remote / 'ssh_setup_peer.py'))
                execute([*options, '--', args.host, f'umask 077; cat > {target}'], source)
                commands, sizes = {}, {}
                for key_type in KEYS:
                    commands[key_type], sizes[key_type] = fixture(options, args.host, user, remote, local, key_type)
                report = {'host': args.host, 'client_version': version, 'server_version': server_version,
                          'key_record_bytes': sizes, 'seed': args.seed, 'samples': []}
                for block in range(args.blocks + 1):
                    order = list(KEYS if block else (KEYS[0], KEYS[0]))
                    rng.shuffle(order)
                    for key_type in order:
                        marker = bytearray()
                        metrics = measure_ssh(commands[key_type], marker.extend, subprocess.DEVNULL,
                                              lambda trace: check_identity(trace, f'ssh-{key_type}'))
                        if marker != b'x' or metrics['observed_kex'] != KEX[0]:
                            raise RuntimeError('unexpected login marker or key exchange')
                        report['samples'].append({'block': block, 'key_type': key_type, **metrics})
                return report
            finally:
                execute([*options, '--', args.host, shlex.join(['rm', '-rf', '--', str(remote)])])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', help='lab peer with an already trusted host key')
    parser.add_argument('--blocks', type=int, default=12, help='paired blocks after the A/A control')
    parser.add_argument('--seed', type=int, default=44)
    args = parser.parse_args()
    if args.blocks < 1:
        parser.error('--blocks must be positive')
    print(json.dumps(collect(args), indent=2))


if __name__ == '__main__':
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.stderr.decode(errors='replace').strip() or str(error))
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
