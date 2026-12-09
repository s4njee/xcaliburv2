#!/usr/bin/env python3
"""Build the current checkout for one host and use xs's atomic remote installer."""
import argparse
import os
import pathlib
import platform
import shutil
import subprocess
import sys
import tempfile
import uuid

REPO = pathlib.Path(__file__).resolve().parent.parent


def run(*args, **kwargs):
    return subprocess.run(list(map(str, args)), check=True, cwd=REPO, **kwargs)


def revision():
    result = subprocess.run(['git', 'rev-parse', '--short=12', 'HEAD'], cwd=REPO,
                            capture_output=True, text=True)
    if result.returncode:
        return 'unknown'
    # Include untracked source files as well as edits to tracked application inputs.
    dirty = run('git', 'status', '--porcelain', '--', 'src', 'cmake', 'tools', 'completions',
                'CMakeLists.txt', 'CMakePresets.json', capture_output=True, text=True).stdout
    return result.stdout.strip() + ('-dirty' if dirty else '')


def build_linux(artifact, output, git_hash):
    arch = artifact.removeprefix('xs-linux-')
    image = 'xsync-deploy-' + uuid.uuid4().hex
    container = None
    try:
        run('docker', 'build', '--platform', 'linux/' + arch, '--build-arg',
            'XSYNC_GIT_HASH=' + git_hash, '-t', image, '-f', 'tools/release.Dockerfile', '.')
        container = run('docker', 'create', '--platform', 'linux/' + arch, image, '/xs', '--version',
                        capture_output=True, text=True).stdout.strip()
        run('docker', 'cp', container + ':/xs', output / artifact)
        (output / artifact).chmod(0o755)
        # Check that the release runs with no loader or libraries in the scratch image.
        run('docker', 'start', '-a', container)
        status = run('docker', 'inspect', '-f', '{{.State.ExitCode}}', container,
                     capture_output=True, text=True).stdout.strip()
        if status != '0':
            raise RuntimeError('standalone Linux release failed (exit ' + status + ')')
    finally:
        if container:
            subprocess.run(['docker', 'rm', '-f', container], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL)
        subprocess.run(['docker', 'image', 'rm', image], stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL)


def build_darwin(artifact, output, git_hash):
    if platform.system() != 'Darwin':
        raise RuntimeError('deploying to macOS requires building on macOS')
    build = REPO / 'build-deploy-darwin'
    run('cmake', '-S', '.', '-B', build, '-G', 'Ninja', '-DCMAKE_BUILD_TYPE=Release',
        '-DXSYNC_RELEASE_STATIC=ON', '-DXSYNC_BUILD_RELEASE_SET=OFF',
        '-DCMAKE_OSX_ARCHITECTURES=arm64;x86_64', '-DCMAKE_OSX_DEPLOYMENT_TARGET=11.0',
        '-DXSYNC_GIT_HASH=' + git_hash)
    run('cmake', '--build', build, '--target', 'xsync', '-j', '8')
    arches = run('lipo', '-archs', build / 'xs', capture_output=True, text=True).stdout.split()
    if set(arches) != {'arm64', 'x86_64'}:
        raise RuntimeError('macOS release must contain arm64 and x86_64')
    dependencies = run('otool', '-L', build / 'xs', capture_output=True, text=True).stdout
    if any('/opt/' in line or '/usr/local/' in line for line in dependencies.splitlines()[1:]):
        raise RuntimeError('macOS release depends on third-party dynamic libraries')
    shutil.copy2(build / 'xs', output / artifact)


def deploy(args):
    git_hash = revision()
    print(f'Building {args.artifact} from {git_hash} for {args.host}', flush=True)
    # Refresh the installer too, so its version check matches the new release.
    build = REPO / 'build-deploy-client'
    run('cmake', '-S', '.', '-B', build, '-G', 'Ninja', '-DCMAKE_BUILD_TYPE=Release',
        '-DXSYNC_BUILD_RELEASE_SET=OFF', '-DXSYNC_RELEASE_STATIC=OFF',
        '-DXSYNC_GIT_HASH=' + git_hash)
    run('cmake', '--build', build, '--target', 'xsync', '-j', '8')
    # Private staging prevents a failed build from installing stale dist/ artifacts.
    with tempfile.TemporaryDirectory(prefix='xsync-deploy-') as staging:
        output = pathlib.Path(staging)
        if args.artifact.startswith('xs-linux-'):
            build_linux(args.artifact, output, git_hash)
        else:
            build_darwin(args.artifact, output, git_hash)
        env = dict(os.environ, XSYNC_RELEASE_DIR=str(output), XSYNC_CONFIG='', XSYNC_OPTS='')
        command = [build / 'xs', '--install=' + args.host, '--rsh=' + args.rsh]
        if args.force:
            command.append('--force')
        run(*command, env=env)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host', required=True)
    parser.add_argument('--artifact', required=True,
                        choices=('xs-linux-amd64', 'xs-linux-arm64', 'xs-darwin-universal'))
    parser.add_argument('--rsh', required=True)
    parser.add_argument('--force', action='store_true')
    args = parser.parse_args()
    try:
        deploy(args)
    except subprocess.CalledProcessError as error:
        print(f'xs: deploy command failed (exit {error.returncode}): {error.cmd[0]}', file=sys.stderr)
        return error.returncode if error.returncode > 0 else 20
    except (OSError, RuntimeError) as error:
        print(f'xs: deploy failed: {error}', file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        print('xs: deploy interrupted', file=sys.stderr)
        return 20
    return 0


if __name__ == '__main__':
    sys.exit(main())
