#!/usr/bin/env python3
"""Create the xs-rs manifest and detached release signatures on the signing machine."""

import argparse
import hashlib
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ASSETS = ('xs-rs-darwin-universal', 'xs-rs-linux-amd64', 'xs-rs-linux-arm64')
SIGNATURES = (('ed25519', 64), ('ml-dsa-65', 3309))


def sign(directory, version, public_keys, private_keys):
    checksums = [f'# xs-rs release {version}\n']
    for name in ASSETS:
        with (directory / name).open('rb') as asset:
            digest = hashlib.file_digest(asset, 'sha256').hexdigest()
        checksums.append(f'{digest}  {name}\n')

    with tempfile.TemporaryDirectory(prefix='.signing-', dir=directory) as temp:
        staging = Path(temp)
        manifest = staging / 'SHA256SUMS'
        manifest.write_text(''.join(checksums), encoding='ascii')
        signed = []
        for (scheme, size), private_key in zip(SIGNATURES, private_keys, strict=True):
            signature = staging / f'SHA256SUMS.{scheme}.sig'
            subprocess.run(['openssl', 'pkeyutl', '-sign', '-rawin', '-inkey', private_key,
                            '-in', manifest, '-out', signature], check=True)
            if signature.stat().st_size != size:
                raise ValueError(f'{scheme} produced an unexpected signature size')
            public_key = public_keys / f'{scheme}.der'
            subprocess.run(['openssl', 'pkeyutl', '-verify', '-rawin', '-pubin', '-keyform', 'DER',
                            '-inkey', public_key, '-in', manifest, '-sigfile', signature], check=True)
            signed.append(signature)
        for path in (*signed, manifest):
            path.replace(directory / path.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path, help='directory with the three release binaries')
    parser.add_argument('--version', required=True, help='xs-rs version printed by those builds')
    parser.add_argument('--public-keys', required=True, type=Path, help='directory embedded when building the binaries')
    parser.add_argument('--ed25519-key', required=True, type=Path, help='private signing key readable by OpenSSL')
    parser.add_argument('--ml-dsa-65-key', required=True, type=Path, help='private signing key readable by OpenSSL')
    args = parser.parse_args()
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', args.version):
        parser.error('--version must match the release tag, for example 0.1.0')
    sign(args.directory, args.version, args.public_keys, (args.ed25519_key, args.ml_dsa_65_key))


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
