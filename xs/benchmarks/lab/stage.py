#!/usr/bin/env python3
"""Build xs from a commit and stage it, with the lab's scripts, on the benchmark hosts.

A build is made from `git archive` of a commit, never from the working tree,
so a binary cannot contain uncommitted changes. Each host keeps it as
ROOT/bin/xs-<rev12>; `check` refuses a host whose copy is missing, is not
byte-for-byte the recorded build, or reports another or a dirty revision.

The lab's scripts are staged as a bundle, ROOT/lib/<id>, named by the hash of
its contents and never changed once written. A plan names the bundle it was
made with, so staging newer scripts cannot disturb a queued or running plan.

A revision written REV-tune is the same commit built with XSYNC_TUNABLES=ON,
for experiments that set engine constants. It is a separate build with its own
record, staged as ROOT/bin/xs-<rev12>-tune.

`--engine xs-rs` does the same for the Rust engine (plan-mixed-order.md):
`cargo build --release --locked -p xs-rs` of the exported repository at that
commit, here for linux/amd64 and, for each `--on HOST`, on that host for its
own platform (the Mac). It is staged as ROOT/bin/xs-rs-<rev12>. It links the
host's own zstd and xxhash, as an installed xs-rs does. Its `--version` names
the newest commit that touched xs/rs/, not the commit built, so that is the
stamp `check` expects.
"""
import argparse
import datetime
import hashlib
import json
import os
import pathlib
import re
import platform
import shlex
import shutil
import subprocess
import sys
import tempfile

import preflight

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parent.parent
BUILDS = REPO / '.bench' / 'lab' / 'builds'             # binaries, not tracked
RECORDS = HERE.parent / 'results' / 'lab' / 'builds'    # their hashes, tracked
ARCHES = {'x86_64': 'amd64', 'aarch64': 'arm64', 'arm64': 'arm64'}


ENGINES = ('xs', 'xs-rs')
# MONO-7 moved the C++ engine out of xs/ after this commit: the last C++ release, which a plan's
# C++ arm (tool "xs") names as its rev.
LAST_CPP = '7a8a0ff6'
XS_RS_TREE = 'xs/rs'  # xs-rs's version stamp is the newest commit that touched this folder


def artifact_for(system, machine, engine='xs'):
    """The build a host of this kind runs, or None."""
    arch = ARCHES.get(machine)
    return f'{engine}-{"darwin" if system == "Darwin" else "linux"}-{arch}' if arch else None


def engine_of(record):
    return record.get('engine', 'xs')


def binary_name(record):
    """What a host calls a staged build: xs-<rev12> or xs-rs-<rev12>."""
    return f'{engine_of(record)}-{record["rev12"]}'


def build_dir(revision, engine='xs'):
    """Where a build's binaries and record are kept: BUILDS/<rev12>, or BUILDS/xs-rs-<rev12>."""
    name = build_id(revision)
    return BUILDS / (name if engine == 'xs' else f'{engine}-{name}')


def run_on(host, script, **options):
    """Run a shell command on a host: directly if it is this machine, else over SSH."""
    # The login shell there may not be a POSIX one, so sh runs the script on either kind of host.
    command = ['sh', '-c', script] if host.get('local') else [*preflight.SSH, *preflight.jump_for(host['ssh']), host['ssh'], 'sh -c ' + shlex.quote(script)]
    return subprocess.run(command, capture_output=True, text=True, stdin=subprocess.DEVNULL, **options)


def copy_to(host, paths, directory):
    if host.get('local'):
        for path in paths:
            shutil.copy2(path, directory)
    else:
        run('scp', '-q', '-oBatchMode=yes', *preflight.jump_for(host['ssh']), *paths, f'{host["ssh"]}:{directory}/')
SCRIPTS = (HERE / 'probe.py', HERE / 'corpus.py', HERE / 'corpora.json', HERE / 'agent.py', HERE / 'runner.py',
           HERE / 'xspipe.py', HERE / 'ssh_setup.py', HERE.parent / 'measure.py', REPO / 'rs' / 'delayssh.py')


def run(*command, **options):
    return subprocess.run(list(map(str, command)), check=True, **options)


def sha256(path):
    return hashlib.sha256(pathlib.Path(path).read_bytes()).hexdigest()


TUNE = '-tune'


def identify(revision):
    """(full commit hash, build id, whether it is the tunables build) of REV or REV-tune."""
    tunables = revision.endswith(TUNE)
    full = resolve(revision[:-len(TUNE)] if tunables else revision)
    return full, full[:12] + (TUNE if tunables else ''), tunables


def build_id(revision):
    return identify(revision)[1]


def resolve(revision):
    """The full hash of a commit, or exit."""
    done = subprocess.run(['git', '-C', str(REPO), 'rev-parse', '--verify', '--quiet', revision + '^{commit}'],
                          capture_output=True, text=True)
    if done.returncode:
        raise SystemExit(f'{revision} is not a commit')
    return done.stdout.strip()


def load_build(revision, engine='xs'):
    record = build_dir(revision, engine) / 'build.json'
    if not record.exists():
        option = '' if engine == 'xs' else f' --engine {engine}'
        raise SystemExit(f'{revision} has not been built: run stage.py build{option} --rev {revision}')
    return json.loads(record.read_text())


def xs_rs_stamp(full):
    """The commit an xs-rs built from `full` names in `--version`: the newest that touched xs/rs/."""
    stamp = run('git', '-C', REPO.parent, 'log', '-1', '--format=%h', '--abbrev=12', full, '--', XS_RS_TREE,
                capture_output=True, text=True).stdout.strip()
    if not stamp:
        raise SystemExit(f'{full[:12]} has no {XS_RS_TREE}')
    return stamp


def xs_rs_version_problem(version, stamp):
    """Why an `xs-rs --version` line is not the clean build stamped `stamp`, or None."""
    if not version:
        return 'does not run'
    if '-dirty' in version:
        return f'was built from a dirty tree ("{version}")'
    if not version.startswith(('xs ', 'xs-rs ')) or not version.endswith(f'git {stamp})'):
        return f'reports "{version}", expected git {stamp}'
    return None


# A builder host's part of an xs-rs build, in a folder of its own. The source arrives as source.tar;
# the binary is left as xs-rs.built. $1 is the version stamp. A Mac links Homebrew's xxhash and zstd.
REMOTE_BUILD = """set -eu
: "${HOME:?}"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
if [ -d /opt/homebrew/lib ]; then export LIBRARY_PATH="/opt/homebrew/lib${LIBRARY_PATH:+:$LIBRARY_PATH}"; fi
cd "$HOME/.cache/xsbench-build"
rm -rf ./src ./xs-rs.built
mkdir src
tar -x -C src -f source.tar
rm -f ./source.tar
cd src
# The package and binary are `xs` since MONO-7, `xs-rs` in older commits.
bin=$(sed -n -e 's/^name = "\\(xs\\)"$/\\1/p' -e 's/^name = "\\(xs-rs\\)"$/\\1/p' xs/rs/xs-rs/Cargo.toml | head -n 1)
XS_RS_GIT_HASH="$1" CARGO_TARGET_DIR="$HOME/.cache/xsbench-build/target" cargo build --release --locked -p "$bin" --bin "$bin"
cd ..
cp "target/release/$bin" xs-rs.built
rm -rf ./src
./xs-rs.built --version
"""
REMOTE_FOLDER = '.cache/xsbench-build'  # under the builder's home


def build_xs_rs(revision, rebuild=False, builders=()):
    """Build xs-rs from a commit: on this machine for linux/amd64, and on each builder for its own platform.

    `builders` is [(name, host config)]. A build already recorded keeps its binaries; a builder whose
    platform it lacks adds one.
    """
    full, name_id, tunables = identify(revision)
    if tunables:
        raise SystemExit('xs-rs has no tunables build')
    short, stamp = full[:12], xs_rs_stamp(full)
    here = artifact_for(platform.system(), platform.machine(), 'xs-rs')
    if here != 'xs-rs-linux-amd64':
        raise SystemExit('build xs-rs on a linux/amd64 machine: it makes the Linux hosts\' binary')
    output = build_dir(revision, 'xs-rs')
    record = None
    if (output / 'build.json').exists() and not rebuild:
        record = json.loads((output / 'build.json').read_text())
    artifacts = dict(record['artifacts']) if record else {}
    wanted = {here: None}
    for name, host in builders:
        system, machine = run_on(host, 'uname -s; uname -m', timeout=30).stdout.split() or (None, None)
        if not (artifact := artifact_for(system, machine, 'xs-rs')):
            raise SystemExit(f'{name}: cannot tell what kind of host it is')
        wanted[artifact] = (name, host)
    if record and all(artifact in artifacts for artifact in wanted):
        return record
    output.mkdir(parents=True, exist_ok=True)
    tarball = output / 'source.tar'
    run('git', '-C', REPO.parent, 'archive', '--format=tar', '-o', tarball, full)
    try:
        for artifact, builder in wanted.items():
            if artifact in artifacts:
                continue
            print(f'building {artifact} from {short} (version stamp {stamp})', flush=True)
            log = output / f'build-{artifact}.log'
            if builder is None:
                version = build_here(output, tarball, stamp, log, output / artifact)
            else:
                version = build_there(*builder, tarball, stamp, log, output / artifact)
            if problem := xs_rs_version_problem(version, stamp):
                raise SystemExit(f'{artifact}: {problem}')
            artifacts[artifact] = {'sha256': sha256(output / artifact), 'bytes': (output / artifact).stat().st_size,
                                   'version': version}
    finally:
        tarball.unlink(missing_ok=True)
    record = {'engine': 'xs-rs', 'revision': full, 'rev12': short, 'git': stamp, 'tunables': False,
              'artifacts': artifacts, 'utc': datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds')}
    (output / 'build.json').write_text(json.dumps(record, indent=2) + '\n')
    RECORDS.mkdir(parents=True, exist_ok=True)
    (RECORDS / f'xs-rs-{short}.json').write_text(json.dumps(record, indent=2) + '\n')
    return record


def package_name(source):
    """The Rust engine's package and binary in an exported commit: `xs` since MONO-7, `xs-rs` before."""
    manifest = (pathlib.Path(source) / 'xs' / 'rs' / 'xs-rs' / 'Cargo.toml').read_text()
    return re.search(r'^name = "(xs|xs-rs)"$', manifest, re.M).group(1)


def build_here(output, tarball, stamp, log, binary):
    """Build xs-rs on this machine, on disk beside the build (the tree is too large for a RAM /tmp)."""
    source = output / 'src'
    shutil.rmtree(source, ignore_errors=True)
    source.mkdir()
    try:
        run('tar', '-x', '-C', source, '-f', tarball)
        name = package_name(source)
        environment = {**os.environ, 'XS_RS_GIT_HASH': stamp, 'CARGO_TARGET_DIR': str(BUILDS / 'xs-rs-target'),
                       'CARGO_BUILD_JOBS': os.environ.get('CARGO_BUILD_JOBS', '8')}
        with open(log, 'w') as stream:
            done = subprocess.run(['cargo', 'build', '--release', '--locked', '-p', name, '--bin', name],
                                  cwd=source, env=environment, stdout=stream, stderr=subprocess.STDOUT)
    finally:
        shutil.rmtree(source, ignore_errors=True)
    if done.returncode:
        raise SystemExit(f'cargo build failed; see {log}')
    shutil.copy2(BUILDS / 'xs-rs-target' / 'release' / name, binary)
    binary.chmod(0o755)
    return (run(binary, '--version', capture_output=True, text=True).stdout.splitlines() or [''])[0]


def build_there(name, host, tarball, stamp, log, binary):
    """Build xs-rs on a builder host for its own platform; returns what the binary says it is, run there."""
    if run_on(host, f'mkdir -p "$HOME/{REMOTE_FOLDER}"').returncode:
        raise SystemExit(f'{name}: cannot create ~/{REMOTE_FOLDER}')
    run('scp', '-q', '-oBatchMode=yes', *preflight.jump_for(host['ssh']), tarball,
        f'{host["ssh"]}:{REMOTE_FOLDER}/source.tar')
    with open(log, 'w') as stream:
        done = subprocess.run([*preflight.SSH, *preflight.jump_for(host['ssh']), host['ssh'],
                               'sh -c ' + shlex.quote(REMOTE_BUILD) + ' build ' + shlex.quote(stamp)],
                              stdout=stream, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
    if done.returncode:
        raise SystemExit(f'{name}: cargo build failed; see {log}')
    run('scp', '-q', '-oBatchMode=yes', *preflight.jump_for(host['ssh']),
        f'{host["ssh"]}:{REMOTE_FOLDER}/xs-rs.built', binary)
    binary.chmod(0o755)
    lines = [line for line in log.read_text().splitlines() if line.startswith(('xs ', 'xs-rs '))]
    return lines[-1] if lines else ''


def build(revision, rebuild=False):
    """Build the static Linux release of a commit for both architectures."""
    full, name_id, tunables = identify(revision)
    short = full[:12]
    output = BUILDS / name_id
    option = 'ON' if tunables else 'OFF'
    native = artifact_for(platform.system(), platform.machine()) if platform.system() == 'Darwin' else None
    artifacts = {}
    if (output / 'build.json').exists() and not rebuild:
        record = json.loads((output / 'build.json').read_text())
        if not native or native in record['artifacts']:
            return record
        artifacts = record['artifacts']  # built before this machine was an endpoint: add its own binary
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as source:
        archive = subprocess.Popen(['git', '-C', str(REPO), 'archive', '--format=tar', full], stdout=subprocess.PIPE)
        run('tar', '-x', '-C', source, stdin=archive.stdout)
        if archive.wait():
            raise SystemExit('git archive failed')
        if not (pathlib.Path(source) / 'CMakeLists.txt').exists():
            raise SystemExit(f'{short} has no C++ engine (MONO-7 retired it): build the C++ arm at {LAST_CPP}, '
                             'the last C++ release, or pass --engine xs-rs')
        if native and native not in artifacts:
            # This machine's own binary, from the same exported commit, for when it is an endpoint.
            print(f'building {native} from {short}', flush=True)
            with open(output / 'build-native.log', 'w') as log:
                done = subprocess.run(f'cmake -S {shlex.quote(source)} -B {shlex.quote(source)}/native -G Ninja '
                                      f'-DCMAKE_BUILD_TYPE=Release -DXSYNC_GIT_HASH={short} -DXSYNC_TUNABLES={option} && '
                                      f'cmake --build {shlex.quote(source)}/native --target xsync -j 8',
                                      shell=True, stdout=log, stderr=subprocess.STDOUT)
            if done.returncode:
                raise SystemExit(f'native build failed; see {output / "build-native.log"}')
            shutil.copy2(pathlib.Path(source) / 'native' / 'xs', output / native)
            version = run(output / native, '--version', capture_output=True, text=True).stdout.splitlines()[0]
            if problem := version_problem(version, short, tunables):
                raise SystemExit(f'{native}: {problem}')
            artifacts[native] = {'sha256': sha256(output / native), 'bytes': (output / native).stat().st_size,
                                 'version': version}
        for arch in ('amd64', 'arm64'):
            if f'xs-linux-{arch}' in artifacts:
                continue
            image, name = f'xsbench-xs-{name_id}-{arch}', f'xs-linux-{arch}'
            print(f'building {name} from {name_id}', flush=True)
            with open(output / f'build-{arch}.log', 'w') as log:
                done = subprocess.run(['docker', 'build', '--platform', f'linux/{arch}', '--build-arg',
                                       f'XSYNC_GIT_HASH={short}', '--build-arg', f'XSYNC_TUNABLES={option}',
                                       '-t', image, '-f',
                                       f'{source}/tools/release.Dockerfile', source],
                                      stdout=log, stderr=subprocess.STDOUT)
            if done.returncode:
                raise SystemExit(f'docker build failed; see {output / f"build-{arch}.log"}')
            container = run('docker', 'create', '--platform', f'linux/{arch}', image, '/xs', '--version',
                            capture_output=True, text=True).stdout.strip()
            try:
                run('docker', 'cp', f'{container}:/xs', output / name)
                version = run('docker', 'start', '-a', container, capture_output=True, text=True).stdout
            finally:
                run('docker', 'rm', '-f', container, capture_output=True)
            (output / name).chmod(0o755)
            version = version.splitlines()[0] if version else ''
            if problem := version_problem(version, short, tunables):
                raise SystemExit(f'{name}: {problem}')
            artifacts[name] = {'sha256': sha256(output / name), 'bytes': (output / name).stat().st_size,
                               'version': version}
    record = {'revision': full, 'rev12': name_id, 'git': short, 'tunables': tunables, 'artifacts': artifacts,
              'dockerfile_sha256': hashlib.sha256(run('git', '-C', REPO, 'show', f'{full}:tools/release.Dockerfile',
                                                      capture_output=True).stdout).hexdigest(),
              'utc': datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds')}
    (output / 'build.json').write_text(json.dumps(record, indent=2) + '\n')
    RECORDS.mkdir(parents=True, exist_ok=True)
    (RECORDS / f'{name_id}.json').write_text(json.dumps(record, indent=2) + '\n')
    return record


def version_problem(version, short, tunables=False):
    """Why a `--version` line is not the clean build of a revision, or None."""
    if not version:
        return 'does not run'
    if '-dirty' in version:
        return f'was built from a dirty tree ("{version}")'
    fields = version.split('  ')
    if f'git {short}' not in fields:
        return f'reports "{version}", expected git {short}'
    if ('tunables' in fields) != tunables:
        return f'is {"" if "tunables" in fields else "not "}a tunables build ("{version}")'
    return None


def script_hashes():
    return {path.name: sha256(path) for path in SCRIPTS}


def bundle_id(hashes=None):
    """The name of the script bundle: a hash of every script's name and contents."""
    hashes = script_hashes() if hashes is None else hashes
    return hashlib.sha256(json.dumps(sorted(hashes.items())).encode()).hexdigest()[:12]


def check_host(name, record, scripts, report):
    """Problems with what one host has staged, as a list of sentences."""
    if 'error' in report:
        return [f'{name}: {report["error"]}']
    short, binary, engine = record['rev12'], binary_name(record), engine_of(record)
    artifact = artifact_for(report.get('system', 'Linux'), report.get('machine'), engine)
    if artifact not in record['artifacts']:
        return [f'{name}: no build for a {report.get("system", "Linux")} {report.get("machine")} host']
    problems = []
    found = report.get('files', {}).get(binary)
    if found is None:
        problems.append(f'{name}: {binary} is not staged')
    elif found != record['artifacts'][artifact]['sha256']:
        problems.append(f'{name}: {binary} is not the recorded build of {short} (stale or replaced)')
    elif problem := (xs_rs_version_problem(report.get('versions', {}).get(binary), record['git'])
                     if engine == 'xs-rs' else
                     version_problem(report.get('versions', {}).get(binary), record.get('git', short),
                                     record.get('tunables', False))):
        problems.append(f'{name}: {binary} {problem}')
    for script, digest in scripts.items():
        found = report.get('files', {}).get(script)
        if found is None:
            problems.append(f'{name}: {script} is not staged')
        elif found != digest:
            problems.append(f'{name}: {script} differs from the working copy')
    if not report.get('rsync', {}).get('path'):
        problems.append(f'{name}: rsync is not installed')
    return problems


def staged_report(host, record):
    names = [binary_name(record), *script_hashes()]
    return preflight.probe(host, 'staged', '--root', host['root'], '--bundle', bundle_id(),
                          *(['--rsync', host['rsync']] if host.get('rsync') else []), *names)


def check(config, names, record):
    """Reports and problems for the named hosts."""
    reports, problems, scripts = {}, [], script_hashes()
    for name in names:
        reports[name] = staged_report(config['hosts'][name], record)
        problems += check_host(name, record, scripts, reports[name])
    return reports, problems


def push_bundle(name, host):
    """Put the current scripts on a host as ROOT/lib/<id>, unless that bundle is already there."""
    bundle = bundle_id()
    library = host['root'] + '/lib'
    final, incoming = f'{library}/{bundle}', f'{library}/{bundle}.incoming'
    if run_on(host, f'test -d {shlex.quote(final)}').returncode == 0:
        return bundle
    made = run_on(host, f'rm -rf {shlex.quote(incoming)} && mkdir -p {shlex.quote(incoming)}')
    if made.returncode:
        raise SystemExit(f'{name}: cannot create {incoming}: {made.stderr.strip()}')
    copy_to(host, SCRIPTS, incoming)
    report = preflight.probe(host, 'staged', '--root', host['root'], '--bundle', f'{bundle}.incoming', *script_hashes())
    if report.get('files') != script_hashes():
        raise SystemExit(f'{name}: the scripts arrived damaged; nothing was installed')
    # A directory rename is atomic, and a bundle is never written to again.
    moved = run_on(host, f'mv {shlex.quote(incoming)} {shlex.quote(final)}')
    if moved.returncode:
        raise SystemExit(f'{name}: {moved.stderr.strip()}')
    return bundle


def push(config, names, record):
    """Copy the build and the scripts to each host, verifying the binary before it takes its name."""
    short, binary = record['rev12'], binary_name(record)
    built = BUILDS / (short if engine_of(record) == 'xs' else binary)
    for name in names:
        host = config['hosts'][name]
        system, machine = run_on(host, 'uname -s; uname -m', timeout=30).stdout.split() or (None, None)
        artifact = artifact_for(system, machine, engine_of(record))
        if artifact not in record['artifacts']:
            raise SystemExit(f'{name}: no build for a {system or "unreachable"} {machine or ""} host')
        directory = host['root'] + '/bin'
        if run_on(host, f'mkdir -p {shlex.quote(directory)}/.incoming').returncode:
            raise SystemExit(f'{name}: cannot create {directory}')
        # Everything arrives beside its name and is renamed into place, so a run in progress
        # never executes a half-written file.
        staging = built / f'{binary}.incoming'
        shutil.copy2(built / artifact, staging)
        copy_to(host, [staging], directory)
        staging.unlink()
        push_bundle(name, host)
        report = preflight.probe(host, 'staged', '--root', host['root'], f'{binary}.incoming')
        if report.get('files', {}).get(f'{binary}.incoming') != record['artifacts'][artifact]['sha256']:
            raise SystemExit(f'{name}: the copy of {artifact} arrived damaged; nothing was replaced')
        moved = run_on(host, f'cd {shlex.quote(directory)} && chmod 755 {binary}.incoming && '
                             f'mv -f {binary}.incoming {binary}; rmdir .incoming 2>/dev/null; true')
        if moved.returncode:
            raise SystemExit(f'{name}: {moved.stderr.strip()}')
        print(f'{name}: staged {binary} ({artifact}) and script bundle {bundle_id()}', flush=True)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    for command, text in (('build', 'build a commit for linux/amd64 and linux/arm64'),
                          ('push', 'copy a build and the lab scripts to the hosts'),
                          ('check', 'verify what the hosts have staged')):
        p = commands.add_parser(command, help=text)
        p.add_argument('--rev', default='HEAD', help='commit to build or stage (default HEAD)')
        p.add_argument('--engine', choices=ENGINES, default='xs-rs',
                       help=f'xs-rs, the Rust engine (default), or xs, the C++ one (last release {LAST_CPP})')
        p.add_argument('--hosts', type=pathlib.Path, default=HERE / 'hosts.toml')
        if command == 'build':
            p.add_argument('--rebuild', action='store_true', help='replace an existing build of this commit')
            p.add_argument('--on', action='append', default=[], metavar='HOST',
                           help='xs-rs: also build on this host, for its own platform (a Mac)')
        else:
            p.add_argument('--host', action='append', help='host to act on (default: every host with a root)')
    args = parser.parse_args(argv)
    if args.command == 'build':
        if args.engine == 'xs-rs':
            config = preflight.load(args.hosts) if args.on else {'hosts': {}}
            if unknown := [name for name in args.on if name not in config['hosts']]:
                parser.error('unknown host: ' + ', '.join(unknown))
            record = build_xs_rs(args.rev, args.rebuild, [(name, config['hosts'][name]) for name in args.on])
        elif args.on:
            parser.error('--on is for --engine xs-rs')
        else:
            record = build(args.rev, args.rebuild)
        for name, artifact in record['artifacts'].items():
            print(name, artifact['sha256'], artifact['version'])
        return
    try:
        config = preflight.load(args.hosts)
    except (OSError, preflight.ConfigError) as error:
        parser.error(str(error))
    names = args.host or [name for name, host in config['hosts'].items() if host.get('root')]
    if unknown := [name for name in names if not config['hosts'].get(name, {}).get('root')]:
        parser.error('no benchmark root declared for: ' + ', '.join(unknown))
    record = load_build(args.rev, args.engine)
    if args.command == 'push':
        push(config, names, record)
    reports, problems = check(config, names, record)
    for name, report in reports.items():
        rsync = report.get('rsync', {})
        print(f'{name}: {binary_name(record)} {(report.get("files", {}).get(binary_name(record)) or "missing")[:16]}, '
              f'{rsync.get("version")} {(rsync.get("sha256") or "")[:16]}')
    for problem in problems:
        print('PROBLEM', problem)
    if problems:
        sys.exit(1)
    print(f'every host has the recorded build {binary_name(record)}')


if __name__ == '__main__':
    main()
