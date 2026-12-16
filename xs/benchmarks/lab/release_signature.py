#!/usr/bin/env python3
"""Measure OpenSSL verification of a release-shaped SHA256SUMS fixture."""

import argparse
import hashlib
import json
from pathlib import Path
import random
import subprocess
import sys
import tempfile
from time import perf_counter_ns

ALGORITHMS = ('ED25519', 'ML-DSA-65', 'SLH-DSA-SHA2-128s')
ASSETS = ('xs-darwin-universal', 'xs-linux-amd64', 'xs-linux-arm64')


def openssl(*args, expected=0):
    result = subprocess.run(['openssl', *args], stdin=subprocess.DEVNULL, capture_output=True, timeout=30)
    if result.returncode != expected:
        reason = result.stderr or result.stdout
        raise RuntimeError(f'openssl {args[0]} returned {result.returncode}: {reason.decode(errors="replace").strip()}')
    return result.stdout.decode()


def prepare(root, manifest, modified, algorithm):
    key = root / f'{algorithm}.pem'
    public = root / f'{algorithm}.pub.pem'
    signature = root / f'{algorithm}.sig'
    openssl('genpkey', '-algorithm', algorithm, '-out', key)
    openssl('pkey', '-in', key, '-pubout', '-out', public)
    openssl('pkeyutl', '-sign', '-rawin', '-inkey', key, '-in', manifest, '-out', signature)
    verify = ('pkeyutl', '-verify', '-rawin', '-pubin', '-inkey', public, '-sigfile', signature, '-in')
    openssl(*verify, manifest)
    openssl(*verify, modified, expected=1)
    key.unlink()
    return verify, signature.stat().st_size


def collect(blocks, seed):
    rng = random.Random(seed)
    with tempfile.TemporaryDirectory(prefix='xs-k44-release-') as directory:
        root = Path(directory)
        manifest, modified = root / 'SHA256SUMS', root / 'modified'
        lines = [f'{hashlib.sha256(name.encode()).hexdigest()}  {name}\n' for name in ASSETS]
        content = ''.join(lines).encode()
        manifest.write_bytes(content)
        changed = bytes([ord('1') if content[0] == ord('0') else ord('0')]) + content[1:]
        modified.write_bytes(changed)
        checks, sizes = {}, {}
        for algorithm in ALGORITHMS:
            checks[algorithm], sizes[algorithm] = prepare(root, manifest, modified, algorithm)
        samples = []
        for block in range(1, blocks + 1):
            order = list(ALGORITHMS)
            rng.shuffle(order)
            for algorithm in order:
                start = perf_counter_ns()
                openssl(*checks[algorithm], manifest)
                samples.append({'block': block, 'algorithm': algorithm, 'wall_ns': perf_counter_ns() - start})
        return {'openssl': openssl('version').strip(), 'seed': seed, 'manifest_bytes': len(content),
                'signature_bytes': sizes, 'samples': samples}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--blocks', type=int, default=24)
    parser.add_argument('--seed', type=int, default=44)
    args = parser.parse_args()
    if args.blocks < 1:
        parser.error('--blocks must be positive')
    print(json.dumps(collect(args.blocks, args.seed), indent=2))


if __name__ == '__main__':
    try:
        main()
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
