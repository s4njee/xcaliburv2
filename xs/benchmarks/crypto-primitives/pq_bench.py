#!/usr/bin/env python3
"""Run a single-host K40 OpenSSL A/A check and paired provider timings."""

import argparse
import csv
import datetime
import io
import json
import os
from pathlib import Path
import platform
import random
import re
import subprocess
import sys


KEMS = {'X25519': 'X25519', 'ML-KEM-768': 'ML-KEM-768', 'X25519MLKEM768': 'X25519MLKEM768'}
SIGNATURES = {'ed25519': 'Ed25519', 'ML-DSA-44': 'ML-DSA-44', 'ML-DSA-65': 'ML-DSA-65',
              'SLH-DSA-SHA2-128s': 'SLH-DSA-SHA2-128s'}
TASKS = (('-kem-algorithms', KEMS, {'keygen', 'encap', 'decap'}),
         ('-signature-algorithms', SIGNATURES, {'sign', 'verify'}))
OPENSSL_OPS = {7: 'sign', 8: 'verify', 10: 'sign', 11: 'verify', 15: 'keygen', 16: 'encap', 17: 'decap',
               19: 'sign', 20: 'verify'}
NAMES = {name.lower(): name for name in (*KEMS.values(), *SIGNATURES.values())}


def run(arguments, timeout):
    return subprocess.run(arguments, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                          stdin=subprocess.DEVNULL, timeout=timeout, env={**os.environ, 'LC_ALL': 'C'})


def openssl_rows(text):
    for line in text.splitlines():
        match = re.fullmatch(r'\+R(\d+):(\d+):(?:\d+:)?([^:]+):([\d.]+)', line)
        if match is None:
            continue
        kind, count, name, seconds = match.groups()
        operation = OPENSSL_OPS.get(int(kind))
        algorithm = NAMES.get(name.lower())
        if operation and algorithm:
            yield {'algorithm': algorithm, 'operation': operation, 'count': int(count), 'seconds': float(seconds)}


def openssl_support():
    supported = {}
    missing = []
    for flag, algorithms, operations in TASKS:
        supported[flag] = []
        for argument, algorithm in algorithms.items():
            result = run(['openssl', 'speed', '-mr', '-testmode', flag, argument], timeout=20)
            observed = {row['operation'] for row in openssl_rows(result.stdout) if row['algorithm'] == algorithm}
            if result.returncode == 0 and observed == operations:
                supported[flag].append(argument)
            else:
                missing.append(algorithm)
    return supported, missing


def benchmark_openssl(supported, seconds):
    results = []
    for flag, algorithms, operations in TASKS:
        arguments = supported[flag]
        if not arguments:
            continue
        measured = run(['openssl', 'speed', '-mr', '-elapsed', '-seconds', str(seconds), flag, *arguments],
                       timeout=max(45, seconds * (len(arguments) + 1) * 4))
        expected = {(algorithms[name], operation) for name in arguments for operation in operations}
        observed = {(row['algorithm'], row['operation']): row for row in openssl_rows(measured.stdout)}
        if measured.returncode or not expected <= observed.keys():
            raise ValueError(f'incomplete OpenSSL timings for {", ".join(arguments)}\n{measured.stdout}')
        for key in sorted(expected):
            row = observed[key]
            if not row['count'] or not row['seconds']:
                raise ValueError(f'empty OpenSSL timing for {key[0]} {key[1]}')
            row['ops_per_second'] = row['count'] / row['seconds']
            results.append(row)
    return results


def benchmark_aws(binary, seconds):
    measured = run([binary, str(1000 * seconds)], timeout=max(60, seconds * 50))
    if measured.returncode:
        raise ValueError(f'AWS-LC benchmark exited {measured.returncode}\n{measured.stdout}')
    rows = list(csv.DictReader(io.StringIO(measured.stdout)))
    pairs = {(row['algorithm'], row['operation']) for row in rows}
    expected = {(name, operation) for _, algorithms, operations in TASKS for name in algorithms.values()
                if name != 'SLH-DSA-SHA2-128s' for operation in operations}
    if len(pairs) != len(rows) or pairs != expected:
        raise ValueError('unexpected rows in AWS-LC benchmark')
    for row in rows:
        for field in ('count', 'public_bytes', 'private_bytes', 'result_bytes'):
            row[field] = int(row[field])
        for field in ('seconds', 'ops_per_second'):
            row[field] = float(row[field])
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('aws', type=Path, help='release xs-crypto-pq binary')
    parser.add_argument('--seconds', type=int, default=1, help='minimum timed seconds per operation')
    parser.add_argument('--blocks', type=int, default=3, help='number of paired blocks after the A/A control')
    parser.add_argument('--seed', type=int, default=40, help='order randomization seed')
    args = parser.parse_args()
    if args.seconds < 1 or args.blocks < 1:
        parser.error('--seconds and --blocks must be positive')

    started = datetime.datetime.now(datetime.timezone.utc).isoformat()
    version = run(['openssl', 'version'], timeout=5)
    supported, missing = openssl_support()
    if not any(supported.values()):
        parser.error('OpenSSL speed lacks the requested KEM and signature benchmarks')
    blocks = [('A/A', ['openssl', 'openssl'])]
    orders = [['openssl', 'aws-lc-rs'] if index % 2 == 0 else ['aws-lc-rs', 'openssl']
              for index in range(args.blocks)]
    random.Random(args.seed).shuffle(orders)
    blocks.extend(('paired', order) for order in orders)
    report = {'host': platform.node(), 'kernel': platform.release(), 'machine': platform.machine(),
              'openssl': version.stdout.strip(), 'start_utc': started, 'seed': args.seed, 'seconds': args.seconds,
              'cpu_affinity': sorted(os.sched_getaffinity(0)) if hasattr(os, 'sched_getaffinity') else None,
              'load_start': os.getloadavg(),
              'openssl_unavailable': missing, 'aws_lc_unavailable': ['SLH-DSA-SHA2-128s'], 'blocks': []}
    for number, (kind, order) in enumerate(blocks, 1):
        arms = []
        for backend in order:
            print(f'block {number}/{len(blocks)} ({kind}): {backend}', file=sys.stderr, flush=True)
            if backend == 'openssl':
                rows = benchmark_openssl(supported, args.seconds)
            else:
                rows = benchmark_aws(args.aws.resolve(), args.seconds)
            arms.append({'backend': backend, 'rows': rows})
        report['blocks'].append({'kind': kind, 'arms': arms})
    report['load_end'] = os.getloadavg()
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        sys.exit(str(error))
