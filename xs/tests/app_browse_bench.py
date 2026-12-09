#!/usr/bin/env python3
"""Measure app directory streaming locally and, under ssh-rig, with real SSH."""
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from ssh_test import BINARY, HOST, SSH, SSHTests, remote_code

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
from app_client import AppClient, endpoint


def sample(directory, expected, *, cancel=False):
    start = time.monotonic()
    first = sent = ack = total = None
    count = 0
    client = AppClient(BINARY)
    try:
        for event in client.run({'id': 'browse-budget', 'op': 'list', 'endpoint': directory}):
            now = time.monotonic()
            if event['type'] == 'entries':
                count += len(event['entries'])
                if first is None:
                    first = (now - start) * 1000
                    if cancel:
                        sent = time.monotonic()
                        client.send({'id': 'stop-browse', 'op': 'cancel', 'job_id': 'browse-budget'})
            elif event['type'] == 'cancel_ack' and event['accepted']:
                ack = (now - sent) * 1000
            elif event['type'] == 'result':
                total = (now - start) * 1000
                if event['status'] != ('cancellation' if cancel else 'success'):
                    raise RuntimeError('unexpected listing result: ' + event['status'])
    finally:
        client.close()
    if first is None or total is None or (cancel and ack is None) or (not cancel and count != expected):
        raise RuntimeError(f'incomplete measurement for {expected} entries ({count} observed)')
    return {'first_batch_ms': first, 'complete_ms': total} if not cancel else {
        'cancel_ack_ms': ack, 'cancel_to_exit_ms': total - (sent - start) * 1000}


def create(path, count):
    path.mkdir()
    for index in range(count):
        (path / f'entry-{index:06d}').touch()


def report(mode, count, directory, runs=5):
    samples = [sample(directory, count) for _ in range(runs)]
    if count == 100_000:
        for result in samples:
            result.update(sample(directory, count, cancel=True))
    row = {'mode': mode, 'entries': count, 'runs': runs}
    for key in samples[0]:
        values = sorted(result[key] for result in samples)
        row[key] = {'median': round(statistics.median(values), 2),
                    'p95': round(values[math.ceil(len(values) * .95) - 1], 2)}
    print(json.dumps(row), flush=True)


def measure_with_copy(mode, directory, source, destination):
    transferring = threading.Event()

    def copy():
        client = AppClient(BINARY)
        ready = False
        start = time.monotonic()
        try:
            request = {'id': 'copy-budget', 'op': 'copy',
                       'sources': [{'endpoint': source, 'mode': 'entry'}], 'destination': destination,
                       'options': {'on_conflict': 'replace', 'preserve_times': True, 'preserve_permissions': True,
                                   'bandwidth_bytes_per_second': '524288'}}
            total = 0
            for event in client.run(request):
                if (event['type'] == 'item_progress' and event['side'] == 'destination'
                        and int(event['bytes_processed']) >= 256 * 1024):
                    ready = True
                    transferring.set()
                if event['type'] == 'summary':
                    total = int(event['logical_bytes_completed'])
                if event['type'] == 'result' and event['status'] != 'success':
                    raise RuntimeError('mixed-workload copy failed: ' + event['status'])
            if not ready or total <= 0:
                raise RuntimeError('mixed-workload copy sent no file bytes')
            return total, time.monotonic() - start
        finally:
            client.close()
            transferring.set()

    with ThreadPoolExecutor(max_workers=1) as pool:
        future = pool.submit(copy)
        if not transferring.wait(15):
            raise RuntimeError('mixed-workload copy did not start transferring')
        if future.done():
            future.result()
            raise RuntimeError('mixed-workload copy ended before browsing')
        report(mode, 100_000, directory, runs=3)
        if future.done():
            future.result()
            raise RuntimeError('mixed-workload copy ended before browsing completed')
        size, elapsed = future.result(timeout=25)
    print(json.dumps({'mode': mode, 'copy_bytes': size, 'copy_seconds': round(elapsed, 2),
                      'bytes_per_second': round(size / elapsed)}), flush=True)


def main():
    with tempfile.TemporaryDirectory(dir='/rig' if HOST else None, prefix='xs-browse-') as tmp:
        root = Path(tmp)
        sizes = (1_000, 100_000)
        for size in sizes:
            path = root / str(size)
            create(path, size)
            report('local', size, endpoint(path))
        if not HOST:
            return
        SSHTests.setUpClass()
        known, config, control = (root / name for name in ('known_hosts', 'ssh_config', 'control'))
        # Rig network is private. Bootstrap a known_hosts file for the fixture
        # before timing the strict profile, then leave trust unchanged.
        subprocess.run(['ssh', '-i', '/keys/id test', '-oBatchMode=yes', '-oStrictHostKeyChecking=accept-new',
                        '-oUserKnownHostsFile=' + str(known), HOST, 'true'],
                       check=True, capture_output=True, timeout=5)
        config.write_text('Host *\n  IdentitiesOnly yes\n  PreferredAuthentications publickey\n')
        profile = {'host': HOST, 'user': 'root', 'identity_file': '/keys/id test',
                   'known_hosts_file': str(known), 'config_file': str(config), 'helper_path': BINARY}
        def remote_endpoint(path):
            return {'kind':'ssh', 'path':{'bytes_hex':os.fsencode(path).hex()}, 'connection':profile}

        remote_code('import pathlib,sys; pathlib.Path(sys.argv[1]).mkdir()', root)
        try:
            for size in sizes:
                path = root / str(size)
                remote_code('import pathlib,sys; p=pathlib.Path(sys.argv[1]); p.mkdir();\nfor i in range(int(sys.argv[2])): (p/f"entry-{i:06d}").touch()', path, size)
                report('ssh-new-connection', size, remote_endpoint(path))
            subprocess.run([*SSH, '-M', '-N', '-f', '-oControlPath=' + str(control), HOST],
                           check=True, capture_output=True, timeout=5)
            try:
                config.write_text(config.read_text() + '  ControlPath ' + str(control) + '\n')
                for size in sizes:
                    report('ssh-reused-connection', size, remote_endpoint(root / str(size)))
                # Distinct transfer and browse scopes. Count listing and
                # cancellation samples only while a transfer is still running.
                upload = root / 'upload'
                upload.write_bytes(os.urandom(5 * 1024 * 1024))
                downloads = root / 'downloads'
                downloads.mkdir()
                remote_code('import pathlib,sys; (pathlib.Path(sys.argv[1])/"uploads").mkdir()', root)
                directory = remote_endpoint(root / str(sizes[-1]))
                measure_with_copy('ssh-reused-during-upload', directory, endpoint(upload),
                                  remote_endpoint(root / 'uploads'))
                measure_with_copy('ssh-reused-during-download', directory,
                                  remote_endpoint(root / 'uploads' / upload.name), endpoint(downloads))
            finally:
                subprocess.run([*SSH, '-S', str(control), '-O', 'exit', HOST], capture_output=True, timeout=5)
        finally:
            remote_code('import shutil,sys; shutil.rmtree(sys.argv[1])', root)


if __name__ == '__main__':
    main()
