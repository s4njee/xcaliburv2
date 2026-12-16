#!/usr/bin/env python3
"""Measure real SSH setup and the first xs-wire byte on a tiny-one push (K41)."""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import re
import selectors
import shlex
import socket
import subprocess
import sys
import tempfile
import threading
import time


KEX = ('mlkem768x25519-sha256', 'sntrup761x25519-sha512', 'curve25519-sha256')
CIPHER = 'chacha20-poly1305@openssh.com'
SCRIPT = Path(__file__).resolve()
SSH = ['ssh', '-T', '-v', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes', '-oUpdateHostKeys=no',
       '-oConnectTimeout=8', '-oServerAliveInterval=5', '-oServerAliveCountMax=2',
       '-oCompression=no', '-oClearAllForwardings=yes', '-c', CIPHER]
TRANSFERRED = re.compile(r'^Transferred: sent (\d+), received (\d+) bytes', re.M)
NEGOTIATED = re.compile(r'^debug1: kex: algorithm: (\S+)', re.M)
TIMEOUT = 30


def parse_trace(trace):
    exchanges = NEGOTIATED.findall(trace)
    byte_counts = TRANSFERRED.findall(trace)
    result = {'observed_kex': exchanges[-1] if exchanges else None, 'wire_sent': None, 'wire_received': None}
    for field, direction in (('cipher_to_server', 'client->server'), ('cipher_to_client', 'server->client')):
        ciphers = re.findall(rf'^debug1: kex: {direction} cipher: (\S+)', trace, re.M)
        result[field] = ciphers[-1] if ciphers else None
    if byte_counts:
        result['wire_sent'], result['wire_received'] = map(int, byte_counts[-1])
    return result


def measure_ssh(command, output, stdin=None, check_trace=None):
    """Time SSH's first application byte and read CPU from the SSH child itself."""
    with tempfile.TemporaryFile() as trace, selectors.DefaultSelector() as ready:
        start = time.monotonic_ns()
        child = subprocess.Popen(command, stdin=stdin, stdout=subprocess.PIPE, stderr=trace)
        first = None
        try:
            with child.stdout:
                ready.register(child.stdout, selectors.EVENT_READ)
                while time.monotonic_ns() < start + TIMEOUT * 1_000_000_000:
                    if not ready.select(timeout=max(0, TIMEOUT - (time.monotonic_ns() - start) / 1e9)):
                        raise TimeoutError('SSH produced no more output')
                    data = os.read(child.stdout.fileno(), 65536)
                    if not data:
                        break
                    if first is None:
                        first = time.monotonic_ns()
                    output(data)
                else:
                    raise TimeoutError('SSH did not finish')
            _, status, cpu = os.wait4(child.pid, 0)
            end = time.monotonic_ns()
        except BaseException:
            child.kill()
            child.wait()
            raise
        child.returncode = os.waitstatus_to_exitcode(status)
        trace.seek(0)
        diagnostics = trace.read().decode(errors='replace')
    if child.returncode:
        raise RuntimeError(f'SSH exited {child.returncode}\n{diagnostics}')
    if check_trace is not None:
        check_trace(diagnostics)
    return {'wall_ms': (end - start) / 1e6, 'first_byte_ms': (first - start) / 1e6 if first else None,
            'client_cpu_ms': 1000 * (cpu.ru_utime + cpu.ru_stime), **parse_trace(diagnostics)}


def transport_options(args):
    return [*SSH, *[word for setting in args.ssh_option for word in ('-o', setting)]]


def ssh_options(args, kex):
    options = [*transport_options(args), '-o', f'KexAlgorithms={kex}']
    if args.delay_ms:
        proxy = shlex.join([sys.executable, str(SCRIPT), 'proxy', '%h', '%p', str(args.delay_ms)])
        options.extend(['-o', f'ProxyCommand={proxy}'])
    return options


def proxy(host, port, delay_ms):
    """Delay a real SSH connection in both directions, using the lab's byte relay."""
    if not SCRIPT.with_name('delayssh.py').is_file():
        sys.path.insert(0, str(SCRIPT.parents[2] / 'rs'))
    from delayssh import relay

    with socket.create_connection((host, port), timeout=8) as peer:
        peer.settimeout(None)
        delay = delay_ms / 2000

        def upload():
            relay(sys.stdin.fileno(), os.dup(peer.fileno()), delay)
            try:
                peer.shutdown(socket.SHUT_WR)
            except OSError:
                pass

        threading.Thread(target=upload, daemon=True).start()
        relay(peer.fileno(), os.dup(sys.stdout.fileno()), delay)


def control(command):
    return subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, timeout=10, check=False)


@contextmanager
def connection(args, kex, master, directory):
    options = ssh_options(args, kex)
    host = args.host
    if not master:
        yield [*options, '-S', 'none'], None, None
        return

    path = directory / 'mux'
    log = directory / 'master.log'
    log.unlink(missing_ok=True)
    master_command = [*options, '-M', '-N', '-oControlPersist=no', '-S', str(path), '-E', str(log), '--', host]
    master_process = subprocess.Popen(master_command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                      stderr=subprocess.DEVNULL)
    record = {}
    command = ['ssh', '-S', str(path)]
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and master_process.poll() is None:
            if path.exists() and control([*command, '-O', 'check', '--', host]).returncode == 0:
                break
            time.sleep(0.01)
        else:
            raise RuntimeError(f'could not start the {kex} master\n{log.read_text()}')
        yield [*options, '-S', str(path), '-oControlMaster=no'], master_process.pid, record
    finally:
        if master_process.poll() is None and path.exists():
            control([*command, '-O', 'exit', '--', host])
        try:
            master_process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            master_process.kill()
            master_process.wait()
        if log.exists():
            record.update(parse_trace(log.read_text(errors='replace')))
            path.unlink(missing_ok=True)


def master_cpu(pid):
    if pid is None:
        return None
    try:
        return int(Path(f'/proc/{pid}/schedstat').read_text().split()[0])
    except (OSError, ValueError, IndexError):
        return None


def tiny_copy(args, options, directory, number):
    destination = f'{args.remote_root}/sample-{number}'
    settings = directory / 'ssh.json'
    metrics = directory / 'metrics.json'
    metrics.unlink(missing_ok=True)
    settings.write_text(json.dumps({'options': options, 'metrics': str(metrics)}))
    wrapper = shlex.join([sys.executable, str(SCRIPT), 'child', str(settings)])
    command = [str(args.xs.resolve()), '-a', '--no-fallback', '--no-require-pq', '-e', wrapper,
               '--rsync-path', shlex.quote(args.remote_xs), str(args.source.resolve()) + '/',
               f'{args.host}:{destination}/']
    result = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, timeout=TIMEOUT + 2,
                            env={**os.environ, 'XSYNC_CONFIG': '', 'XSYNC_OPTS': ''})
    if result.returncode:
        raise RuntimeError(result.stderr.decode(errors='replace'))
    return {**json.loads(metrics.read_text()), 'destination': destination}


def verify_copies(args, rows):
    files = list(args.source.iterdir())
    source, = files
    checksum = hashlib.sha256(source.read_bytes()).hexdigest()
    outputs = [f"{row['destination']}/{source.name}" for row in rows if row['workload'] == 'tiny-one']
    command = 'sha256sum -- ' + shlex.join(outputs)
    check = control([*transport_options(args), '-S', 'none', '--', args.host, command])
    if check.returncode or check.stdout.decode().splitlines() != [f'{checksum}  {name}' for name in outputs]:
        raise RuntimeError('tiny-one destination data did not match the source')
    return checksum


def measure_workload(args, options, pid, directory, workload, sequence):
    before = master_cpu(pid)
    if workload == 'tiny-one':
        sample = tiny_copy(args, options, directory, sequence)
    else:
        data = bytearray()
        remote = 'true' if workload == 'true' else "printf 'x'"
        sample = measure_ssh([*options, '--', args.host, remote], data.extend, subprocess.DEVNULL)
        if data != (b'x' if workload == 'first-byte' else b''):
            raise RuntimeError(f'unexpected stdout from {workload}')
    after = master_cpu(pid)
    return {**sample, 'workload': workload,
            'master_cpu_ms': (after - before) / 1e6 if before is not None and after is not None else None}


def measure_cell(args, kex, reuse, workload):
    """One standing sample, including evidence from the connection's actual handshake."""
    with tempfile.TemporaryDirectory(prefix='xs-k41-') as temporary:
        directory = Path(temporary)
        with connection(args, kex, reuse, directory) as (options, pid, master):
            sample = measure_workload(args, options, pid, directory, workload, 0)
            if workload != 'true' and sample['first_byte_ms'] is None:
                raise RuntimeError(f'{workload} produced no SSH application bytes')
    evidence = master if reuse else sample
    if workload == 'tiny-one':
        sample['source_sha256'] = verify_copies(args, [sample])
    return sample, evidence


def run_blocks(args):
    rng = random.Random(args.seed)
    samples = []
    masters = []
    root = shlex.quote(args.remote_root)
    empty = control([*transport_options(args), '-S', 'none', '--', args.host, f'test -d {root} && test -z "$(ls -A -- {root})"'])
    if empty.returncode:
        raise RuntimeError('benchmark destination must already exist as an empty scratch directory')
    with tempfile.TemporaryDirectory(prefix='xs-k41-') as temporary:
        directory = Path(temporary)
        for block in range(args.blocks + 1):
            # One classical A/A block, then one fresh and one reused arm per exchange.
            arms = [(KEX[-1], False)] * 2 if block == 0 else [(kex, master) for kex in KEX for master in (False, True)]
            rng.shuffle(arms)
            for arm, (kex, reuse) in enumerate(arms):
                with connection(args, kex, reuse, directory) as (options, pid, record):
                    workloads = ['true', 'first-byte', 'tiny-one']
                    rng.shuffle(workloads)
                    for workload in workloads:
                        sample = measure_workload(args, options, pid, directory, workload, len(samples))
                        if sample['observed_kex'] != (None if reuse else kex):
                            raise RuntimeError(f'wrong key exchange for {kex}, reuse={reuse}')
                        samples.append({**sample, 'block': block, 'arm': arm, 'kex': kex, 'reuse': reuse})
                if record is not None:
                    if record.get('observed_kex') != kex or record['wire_sent'] is None:
                        raise RuntimeError(f'master did not record {kex} and its aggregate wire counts')
                    masters.append({**record, 'block': block, 'arm': arm, 'kex': kex})
            print(f'{args.host}: block {block}/{args.blocks}', file=sys.stderr, flush=True)
    return {'controller': platform.node(), 'host': args.host, 'cipher': CIPHER, 'delay_ms': args.delay_ms, 'seed': args.seed,
            'source_sha256': verify_copies(args, samples), 'samples': samples, 'masters': masters}


def main():
    if sys.argv[1:2] == ['proxy']:
        proxy(sys.argv[2], int(sys.argv[3]), float(sys.argv[4]))
        return
    if sys.argv[1:2] == ['child']:
        settings = json.loads(Path(sys.argv[2]).read_text())

        def forward(data):
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()

        result = measure_ssh([*settings['options'], *sys.argv[3:]], forward)
        Path(settings['metrics']).write_text(json.dumps(result))
        return

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', help='SSH destination with its host key already trusted')
    parser.add_argument('--xs', type=Path, required=True, help='local xs-rs executable')
    parser.add_argument('--remote-xs', required=True, help='staged executable on the peer')
    parser.add_argument('--remote-root', required=True, help='empty scratch destination on the peer')
    parser.add_argument('--source', type=Path, required=True, help='verified tiny-one directory')
    parser.add_argument('--blocks', type=int, default=5, help='paired blocks after the A/A control')
    parser.add_argument('--seed', type=int, default=41)
    parser.add_argument('--delay-ms', type=float, default=0, help='add this RTT through the SSH byte relay')
    parser.add_argument('--ssh-option', action='append', default=[], help='extra OpenSSH -o setting, repeatable')
    args = parser.parse_args()
    if not re.fullmatch(r'[\w.@-]+', args.host) or args.host.startswith('-'):
        parser.error('host must be a lab SSH name or IPv4 address')
    if not args.remote_root.startswith('/') or args.remote_root == '/':
        parser.error('--remote-root needs an absolute scratch path')
    if args.blocks < 1 or not 0 <= args.delay_ms < 1000:
        parser.error('use positive blocks and delay between 0 and 1000 ms')
    if args.delay_ms and any(setting.lower().startswith('proxycommand') for setting in args.ssh_option):
        parser.error('a custom ProxyCommand and the RTT relay cannot share one connection')
    entries = list(args.source.iterdir())
    if len(entries) != 1 or not entries[0].is_file() or entries[0].stat().st_size != 19:
        parser.error('--source must be the one-file, 19-byte tiny-one corpus')
    print(json.dumps(run_blocks(args), indent=2))


if __name__ == '__main__':
    try:
        main()
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
