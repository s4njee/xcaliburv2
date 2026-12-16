#!/usr/bin/env python3
"""Measure SSH key exchange (E3j) or cipher cost (K2) on verified transfers."""

import argparse
from collections import defaultdict
from contextlib import contextmanager
import fcntl
import hashlib
import json
import math
import os
from pathlib import Path, PurePosixPath
import random
import re
import shlex
from statistics import median
import subprocess
import sys
import tempfile

from analyze import compare, records
from probe import utc

BENCHMARKS = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(BENCHMARKS))
from measure import measure

CIPHER = 'chacha20-poly1305@openssh.com'
CIPHERS = {
    'chacha20': CIPHER,
    'aes128': 'aes128-gcm@openssh.com',
    'aes256': 'aes256-gcm@openssh.com',
}
HYBRID = 'mlkem768x25519-sha256'
CLASSICAL = 'curve25519-sha256'
SSH_OPTIONS = ['ssh', '-T', '-S', 'none', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes', '-oUpdateHostKeys=no',
               '-oConnectTimeout=8', '-oServerAliveInterval=10', '-oServerAliveCountMax=3', '-oCompression=no']
SSH = [*SSH_OPTIONS, '-c', CIPHER]
CORPORA = ('mixed-bimodal', 'large-text-test')
CIPHER_CORPORA = ('mixed-bimodal',)
METER = '''
import json, os, pathlib, sys
root = pathlib.Path('/sys/fs/cgroup')
user = root / 'user.slice' / ('user-%d.slice' % os.getuid()) / 'cpu.stat'
service = None
pid = os.getppid()
while pid > 1:
    proc = pathlib.Path('/proc') / str(pid)
    for line in (proc / 'cgroup').read_text().splitlines():
        if line.startswith('0::/system.slice/') and 'ssh' in line:
            service = root / line[4:] / 'cpu.stat'
    pid = int((proc / 'stat').read_text().rpartition(')')[2].split()[1])
if service is None or not service.is_file() or not user.is_file():
    sys.exit('the SSH service or user cgroup CPU counter is unavailable')
print(json.dumps({'service': str(service), 'user': str(user)}), flush=True)
for line in sys.stdin:
    usage = [int(next(row.split()[1] for row in path.read_text().splitlines() if row.startswith('usage_usec ')))
             for path in (service, user)]
    print(json.dumps({'service_usec': usage[0], 'user_usec': usage[1], 'load': os.getloadavg()}), flush=True)
'''


def execute(argv, timeout=300):
    result = subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout)
    if result.returncode:
        raise RuntimeError(f'command exited {result.returncode}: {shlex.join([str(arg) for arg in argv])}\n{result.stderr}\n{result.stdout}')
    return result.stdout


def ssh_command(args, *command):
    return [*SSH, '--', args.host, shlex.join([str(arg) for arg in command])]


def sha256(file):
    with open(file, 'rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


@contextmanager
def meter(args):
    with subprocess.Popen(ssh_command(args, 'python3', '-u', '-c', METER), text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        line = child.stdout.readline()
        if not line:
            yield None, None
            return

        def read():
            child.stdin.write('\n')
            child.stdin.flush()
            return json.loads(child.stdout.readline())

        try:
            yield json.loads(line), read
        finally:
            child.stdin.close()


def cpu(metrics):
    return metrics['user_seconds'] + metrics['system_seconds']


def measured_process_cpu(sample):
    return cpu(sample['client']) + cpu(sample['peer'])


def estimated_total_cpu(sample):
    server = sample.get('server_cpu_estimate_s')
    if server is None or server < 0:
        return None
    return measured_process_cpu(sample) + server


def negotiated(stderr, expected, bytes_total, cipher=CIPHER):
    events = [json.loads(line) for line in stderr.splitlines() if line.startswith('{')]
    done = next((event for event in reversed(events) if event.get('type') == 'done'), {})
    if not done.get('success') or done.get('bytes') != bytes_total:
        raise RuntimeError(f'xs-rs did not report a full transfer of {bytes_total} bytes: {done}')
    report = done.get('transport') or {}
    if report.get('kex') != expected or report.get('cipher') != cipher or report.get('shared') is not False:
        raise RuntimeError(f'xs-rs did not report a fresh {expected} exchange with {cipher}: {report}')
    return report


def corpus_check(args, name, path, remote):
    if remote:
        tool, root = args.remote_tools / 'corpus.py', args.remote_corpora
    else:
        tool, root = Path(__file__).with_name('corpus.py'), args.corpora
    command = ['python3', tool, 'verify', path, '--manifest', root / f'{name}.manifest.json', '--content', '--jobs', '2']
    return json.loads(execute(ssh_command(args, *command) if remote else command, timeout=600))


def warm_source(args, name, direction):
    root = args.corpora if direction == 'push' else args.remote_corpora
    cmd = f'find -H {shlex.quote(str(root / name))} -type f -exec cat {{}} + >/dev/null'
    argv = ['sh', '-c', cmd]
    execute(argv if direction == 'push' else ssh_command(args, *argv), timeout=600)


def clean_sample(args, local, remote):
    if local.exists():
        execute(['rm', '-rf', '--', local])
    execute(ssh_command(args, 'rm', '-rf', '--', remote, args.remote_work / 'peer.json'))


def take_sample(args, name, direction, arm, number, bytes_total, meter_read, directory):
    local, remote = directory / f'sample-{number}', args.remote_work / f'sample-{number}'
    peer_metrics = args.remote_work / 'peer.json'
    peer_shell = shlex.join(['python3', str(args.remote_tools / 'measure.py'), '--metrics', str(peer_metrics),
                             '--', str(args.remote_xs)])
    cipher = CIPHERS.get(arm, CIPHER)
    exchange = CLASSICAL if arm == 'classical' else HYBRID
    shell = [*SSH_OPTIONS, '-c', cipher]
    if args.cipher_study or arm == 'classical':
        shell.extend(['-o', f'KexAlgorithms={exchange}'])
    if direction == 'push':
        paths = [str(args.corpora / name) + '/', f'{args.host}:{remote}/']
    else:
        paths = [f'{args.host}:{args.remote_corpora / name}/', str(local) + '/']
    command = [args.xs, '-a', '--no-fallback', '--no-require-pq', '--progress=json',
               '--stats', '-e', shlex.join(shell), '--rsync-path', peer_shell, *paths]

    try:
        with tempfile.TemporaryFile(mode='w+t', dir=directory) as out, tempfile.TemporaryFile(mode='w+t', dir=directory) as err:
            before = meter_read() if meter_read else None
            client = measure(command, stdin=subprocess.DEVNULL, stdout=out, stderr=err,
                             env={**os.environ, 'XSYNC_CONFIG': '', 'XDG_CACHE_HOME': str(directory / 'cache')})
            after = meter_read() if meter_read else None
            out.seek(0)
            err.seek(0)
            if client['returncode']:
                raise RuntimeError(f'xs-rs exited {client["returncode"]}: {err.read()}\n{out.read()}')
            transport = negotiated(err.read(), exchange, bytes_total, cipher)

        peer = json.loads(execute(ssh_command(args, 'cat', peer_metrics)))
        if peer['returncode']:
            raise RuntimeError(f'xs-rs peer exited {peer["returncode"]}')
        digest = corpus_check(args, name, remote if direction == 'push' else local, direction == 'push')['digest']
        sample = {'wall_s': client['wall_seconds'], 'client': client, 'peer': peer, 'transport': transport,
                  'bytes': bytes_total, 'content_digest': digest, 'utc': utc()}
        if before is not None and after is not None:
            estimate = sum(after[k] - before[k] for k in ('service_usec', 'user_usec')) / 1e6 - cpu(peer)
            sample.update(server_cpu_estimate_s=estimate, server_cpu_estimate_s_per_gb=estimate * 1e9 / bytes_total,
                          peer_meter_before=before, peer_meter_after=after)
        return sample
    finally:
        clean_sample(args, local, remote)


def expected_arms(block, cipher_study):
    if block == 0:
        return ('baseline-a', 'baseline-b')
    return tuple(CIPHERS) if cipher_study else ('hybrid', 'classical')


def group_attempts(samples):
    attempts = defaultdict(lambda: defaultdict(dict))
    for sample in samples:
        key = sample['corpus'], sample['direction'], sample['block']
        attempts[key][sample.get('attempt', 0)][sample['arm']] = sample
    return attempts


def complete_block(attempts, block, cipher_study):
    for attempt in sorted(attempts, reverse=True):
        samples = attempts[attempt]
        if set(expected_arms(block, cipher_study)) <= samples.keys():
            return samples
    return {}


def run_locked(args):
    rng = random.Random(args.seed)
    journal = args.output / 'samples.jsonl'
    header = args.output / 'run.json'
    previous = json.loads(header.read_text()) if args.resume else None
    if previous is not None and previous.get('cipher_study', False) != args.cipher_study:
        raise RuntimeError('resume needs the same cipher study selection as the saved run')
    if args.resume and journal.read_bytes()[-1:] not in (b'', b'\n'):
        raise RuntimeError('the last journal record is incomplete')
    collected = records(journal) if args.resume else []
    attempts = group_attempts(collected)
    execute(ssh_command(args, 'sh', '-c', f'test -d {shlex.quote(str(args.remote_work))} && '
                        f'test -z "$(ls -A -- {shlex.quote(str(args.remote_work))})"'))
    corpora = CIPHER_CORPORA if args.cipher_study else CORPORA
    inventories = {}
    for name in corpora:
        local = corpus_check(args, name, args.corpora / name, False)
        peer = corpus_check(args, name, args.remote_corpora / name, True)
        if any(local[key] != peer[key] for key in ('digest', 'bytes')):
            raise RuntimeError(f'{name} differs between the two sources')
        inventories[name] = local

    with meter(args) as (cgroups, meter_read), journal.open('a' if args.resume else 'x', buffering=1) as ledger:
        provenance = {'peer': args.host, 'seed': args.seed, 'blocks': args.blocks, 'utc': utc(), 'cipher': CIPHER,
                      'client_sha256': sha256(args.xs), 'peer_sha256': execute(ssh_command(args, 'sha256sum', '--', args.remote_xs)).split()[0],
                      'client_version': execute([args.xs, '--version']).strip(), 'peer_version': execute(ssh_command(args, args.remote_xs, '--version')).strip(),
                      'peer_cgroups': cgroups, 'corpora': inventories}
        if args.cipher_study:
            provenance.update(cipher_study=True, ciphers=CIPHERS, key_exchange=HYBRID)
        if previous is not None:
            if any(provenance[key] != previous.get(key) for key in provenance if key != 'utc'):
                raise RuntimeError('the staged binaries, corpora, or experiment settings differ from the saved run')
        else:
            header.write_text(json.dumps(provenance, indent=2) + '\n')
        number = len(collected)
        for block in range(args.blocks + 1):
            cells = [(name, direction) for name in corpora for direction in ('push', 'pull')]
            rng.shuffle(cells)
            for name, direction in cells:
                arms = list(expected_arms(block, args.cipher_study))
                rng.shuffle(arms)
                earlier = attempts[name, direction, block]
                if complete_block(earlier, block, args.cipher_study):
                    continue
                attempt = max(earlier, default=-1) + 1
                warm_source(args, name, direction)
                for arm in arms:
                    size = inventories[name]['bytes']
                    experiment = 'K2' if args.cipher_study else 'E3j'
                    print(f'{experiment} block {block}/{args.blocks}, {name}, {direction}, {arm}', flush=True)
                    sample = take_sample(args, name, direction, arm, number, size, meter_read, args.output)
                    ledger.write(json.dumps({**sample, 'corpus': name, 'direction': direction, 'arm': arm,
                                             'block': block, 'attempt': attempt}) + '\n')
                    os.fsync(ledger.fileno())
                    number += 1


def run(args):
    if not args.resume:
        args.output.mkdir()
    with (args.output / '.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        run_locked(args)


def contrast(blocks, arm, control, value):
    observations = []
    for block in blocks.values():
        if {arm, control} <= block.keys():
            test, baseline = value(block[arm]), value(block[control])
            if test is not None and baseline is not None and min(test, baseline) > 0:
                observations.append((test, baseline))
    if not observations:
        return None
    log_ratios = [math.log(test / baseline) for test, baseline in observations]
    test_values, baseline_values = zip(*observations)
    result = compare(log_ratios, delta=0.03)
    result.update({f'{arm}_median': median(test_values), f'{control}_median': median(baseline_values)})
    return result


def summarize(directory):
    header = json.loads((directory / 'run.json').read_text())
    cipher_study = header.get('cipher_study', False)
    attempts = group_attempts(records(directory / 'samples.jsonl'))
    summary = []
    corpora = CIPHER_CORPORA if cipher_study else CORPORA
    for name in corpora:
        for direction in ('push', 'pull'):
            blocks = {block: complete_block(tries, block, cipher_study) for (corpus, leg, block), tries in attempts.items()
                      if (name, direction) == (corpus, leg)}
            baseline = blocks.get(0, {})
            row = {'corpus': name, 'direction': direction, 'aa_wall_ratio': None}
            if {'baseline-a', 'baseline-b'} <= baseline.keys():
                row['aa_wall_ratio'] = baseline['baseline-a']['wall_s'] / baseline['baseline-b']['wall_s']
            for metric, value in (('wall_s', lambda s: s['wall_s']), ('cpu_s', measured_process_cpu),
                                  ('total_cpu_estimate_s', estimated_total_cpu),
                                  ('server_cpu_estimate_s_per_gb', lambda s: s.get('server_cpu_estimate_s_per_gb'))):
                if cipher_study:
                    row[metric] = {arm: contrast(blocks, arm, 'chacha20', value) for arm in ('aes128', 'aes256')}
                else:
                    row[metric] = contrast(blocks, 'hybrid', 'classical', value)
            summary.append(row)
    return summary


def main():
    if sys.argv[1:2] == ['summary']:
        parser = argparse.ArgumentParser(description='Analyze complete SSH throughput blocks in a run directory.')
        parser.add_argument('directory', type=Path)
        args = parser.parse_args(sys.argv[2:])
        print(json.dumps(summarize(args.directory), indent=2))
        return

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', help='SSH peer with an already trusted host key')
    parser.add_argument('--xs', type=Path, required=True)
    parser.add_argument('--remote-xs', type=PurePosixPath, required=True)
    parser.add_argument('--output', type=Path, required=True, help='new local run directory')
    parser.add_argument('--corpora', type=Path, required=True, help='local corpora and their manifests')
    parser.add_argument('--remote-corpora', type=PurePosixPath, required=True)
    parser.add_argument('--remote-work', type=PurePosixPath, required=True, help='empty peer scratch directory')
    parser.add_argument('--remote-tools', type=PurePosixPath, required=True, help='directory with measure.py and corpus.py')
    parser.add_argument('--blocks', type=int, default=8, help='paired blocks after the A/A control')
    parser.add_argument('--seed', type=int, default=42)
    parser.add_argument('--cipher-study', action='store_true', help='compare three ciphers with ML-KEM and mixed-bimodal fixed')
    parser.add_argument('--resume', action='store_true', help='continue an interrupted run in the existing output directory')
    args = parser.parse_args()
    args.output = args.output.resolve()
    args.xs = args.xs.resolve()
    args.corpora = args.corpora.resolve()
    if not re.fullmatch(r'[\w.@-]+', args.host) or args.host.startswith('-'):
        parser.error('host must be a lab SSH name or IPv4 address')
    if args.blocks < 1:
        parser.error('--blocks must be positive')
    for path in (args.remote_xs, args.remote_corpora, args.remote_work, args.remote_tools):
        if not path.is_absolute() or path == PurePosixPath('/'):
            parser.error('use absolute peer program and scratch paths')
    run(args)


if __name__ == '__main__':
    try:
        main()
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
