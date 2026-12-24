#!/usr/bin/env python3
"""Describe the checked inputs and SHA-256 of one built release slice."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tomllib


def sha256(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def first_line(*command):
    return subprocess.check_output(command, text=True).splitlines()[0]


def main():
    workspace, artifact = map(Path, sys.argv[1:3])
    target, commit, source_state, sdk = sys.argv[3:]
    lock = workspace / 'Cargo.lock'
    vendor = workspace / 'xs/third_party'
    pinned = json.loads((vendor / 'manifest.json').read_text())
    archives = [
        {'name': name, 'sha256': pinned[name]['sha256'], 'source': pinned[name]['url']}
        for name in ('zstd-1.5.7.tar.gz', 'xxhash-0.8.3.tar.gz')
    ]
    packages = tomllib.loads(lock.read_text())['package']
    for name in ('aws-lc-rs', 'aws-lc-sys', 'libmimalloc-sys'):
        package, = (entry for entry in packages if entry['name'] == name)
        archives.append({'name': f'{name}-{package["version"]}.crate', 'sha256': package['checksum'], 'source': package['source']})
    keys = os.environ.get('XS_RS_RELEASE_KEY_DIR')
    record = {
        'commit': commit,
        'source_state': source_state,
        'source_date_epoch': int(os.environ['SOURCE_DATE_EPOCH']),
        'target': target,
        'artifact': {'name': artifact.name, 'sha256': sha256(artifact)},
        'cargo_lock_sha256': sha256(lock),
        'toolchain': {'rustc': first_line('rustc', '--version'), 'cmake': first_line('cmake', '--version')},
        'components': archives,
        'release_keys': {key: sha256(Path(keys) / key) for key in ('ed25519.der', 'ml-dsa-65.der')} if keys else None,
    }
    if sdk:
        record['toolchain'].update(clang=first_line('clang', '--version'), macos_sdk=sdk)
    else:
        record['toolchain']['zig'] = first_line('zig', 'version')
    artifact.with_name(artifact.name + '.build.json').write_text(json.dumps(record, indent=2) + '\n')


if __name__ == '__main__':
    main()
