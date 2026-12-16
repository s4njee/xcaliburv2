#!/usr/bin/env python3
"""Run one private inetd sshd connection and record its wait4 CPU (K41)."""

import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import threading
import time


def upload(peer):
    try:
        while data := os.read(sys.stdin.fileno(), 65536):
            peer.sendall(data)
        peer.shutdown(socket.SHUT_WR)
    except OSError:
        pass


def bridge(args):
    start = time.monotonic_ns()
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        listener.listen()
        # Only the loopback sockets of this proxy participate in the measured connection.
        peer = socket.create_connection(listener.getsockname())
        accepted, _ = listener.accept()

    with peer, accepted:
        child = subprocess.Popen([str(args.sshd), '-i', '-e', '-f', str(args.config)], stdin=accepted, stdout=accepted)
        accepted.close()
        threading.Thread(target=upload, args=(peer,), daemon=True).start()
        try:
            while data := peer.recv(65536):
                sys.stdout.buffer.write(data)
                sys.stdout.buffer.flush()
            _, status, usage = os.wait4(child.pid, 0)
        except BaseException:
            child.kill()
            child.wait()
            raise
        child.returncode = os.waitstatus_to_exitcode(status)
    result = {'started_monotonic_ns': start, 'server_cpu_ms': 1000 * (usage.ru_utime + usage.ru_stime),
              'server_status': child.returncode}
    path = args.results / f'{start}.json'
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(result) + '\n')
    temporary.replace(path)
    return child.returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sshd', type=Path, required=True, help='absolute path to this host\'s OpenSSH server')
    parser.add_argument('--config', type=Path, required=True, help='private benchmark sshd configuration')
    parser.add_argument('--results', type=Path, required=True, help='scratch directory for CPU records')
    args = parser.parse_args()
    if not args.sshd.is_absolute() or not args.config.is_file() or not args.results.is_dir():
        parser.error('supply an absolute server executable, its test config, and an existing results directory')
    return bridge(args)


if __name__ == '__main__':
    sys.exit(main())
