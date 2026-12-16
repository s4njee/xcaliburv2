#!/usr/bin/env python3
"""Execute a block plan and append one self-describing record per sample.

Runs detached on the driver host, with only the standard library. It reaches
the other endpoint over SSH, and runs every timed transfer under measure.py
on the host that acts as the SSH client, so neither the controller nor this
process is in the timed path. Records go to samples.jsonl and one line per
block attempt to blocks.jsonl, each flushed as it is written.
"""
import datetime
import fcntl
import json
import os
import pathlib
import re
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

import ssh_setup

SCHEMA = 1
HELPER = '/usr/local/sbin/xsbench-helper'
SSH = ('ssh', '-oBatchMode=yes', '-oConnectTimeout=10')
# What the transfer itself uses to reach the peer, as benchmarks/run.py does.
RSH = 'ssh -oBatchMode=yes -oCompression=no -oControlMaster=no -oConnectTimeout=10'
CLEAN_ENV = ('env', 'XSYNC_CONFIG=', 'XSYNC_OPTS=')
ENGINES = ('xs', 'xs-rs')  # tools staged from a recorded build, checked by hash
GATES = {'max_busy': 0.10, 'max_dirty_bytes': 16 << 20, 'max_temp_c': 70.0, 'settle_timeout_s': 120}
# vcgencmd get_throttled: bits 0-3 are current conditions, 16-19 "has occurred".
THROTTLE_NOW, THROTTLE_EVER = 0xF, 0xF0000


class Void(Exception):
    """A sample is unusable for a reason that does not depend on how long it took."""


def utc():
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='milliseconds')


class Host:
    """One endpoint: this machine, or a peer reached over SSH."""

    def __init__(self, name, spec, local, bundle=None):
        self.name, self.local, self.bundle = name, local, bundle
        self.ssh, self.root, self.interface = spec['ssh'], spec['root'], spec['interface']
        self.has_helper = spec.get('helper', False)
        self.system = spec.get('system', 'Linux')
        self.gates = dict(GATES, **spec.get('gates', {}))

    def sync_argv(self, path):
        """Flush one filesystem where the system can, everything where it cannot (macOS)."""
        return ['sync', '-f', path] if self.system == 'Linux' else ['sync']

    def shell(self, script, check=True, timeout=None):
        # The peer's login shell may not be a POSIX one (mars uses fish), so sh runs the script there too.
        argv = ['sh', '-c', script] if self.local else [*SSH, self.ssh, 'sh -c ' + shlex.quote(script)]
        done = subprocess.run(argv, capture_output=True, text=True, timeout=timeout, stdin=subprocess.DEVNULL)
        if check and done.returncode:
            raise RuntimeError(f'{self.name}: `{script[:200]}` exited {done.returncode}: {done.stderr.strip()[-400:]}')
        return done

    def run(self, *argv, **options):
        return self.shell(shlex.join(map(str, argv)), **options)

    def bin(self, name):
        """Where a staged script is: in the plan's bundle, or beside the binaries for a plan made before bundles."""
        return f'{self.root}/lib/{self.bundle}/{name}' if self.bundle else f'{self.root}/bin/{name}'

    def probe(self, *arguments):
        return json.loads(self.run('python3', self.bin('probe.py'), *arguments, timeout=120).stdout)

    def memory_bytes(self):
        """The host's memory, asked once: what decides whether a corpus stays cached between samples."""
        if not hasattr(self, '_memory'):
            done = self.shell("awk '/^MemTotal:/{print $2*1024}' /proc/meminfo 2>/dev/null || sysctl -n hw.memsize", check=False)
            try:
                self._memory = int(float(done.stdout.split()[0]))
            except (IndexError, ValueError):
                self._memory = 0
        return self._memory

    def read_files(self, files):
        """{key: text, or None if absent} for several files in one command, not one SSH round trip each.
        `files` maps a key to a path, or to (path, bytes) to read only a file's last bytes."""
        keys, parts = list(files), []
        for index, key in enumerate(keys):
            path, tail = files[key] if isinstance(files[key], tuple) else (files[key], None)
            quoted = shlex.quote(path)
            reader = f'tail -c {int(tail)} {quoted}' if tail else f'cat {quoted}'
            parts.append(f"if [ -r {quoted} ]; then printf '\\036{index}\\n'; {reader}; else printf '\\037{index}\\n'; fi")
        output = self.shell('; '.join(parts), check=False).stdout
        result = dict.fromkeys(keys)
        for chunk in re.split(r'(?=[\x1e\x1f]\d+\n)', output):
            if chunk[:1] in ('\x1e', '\x1f'):
                head, _, body = chunk.partition('\n')
                result[keys[int(head[1:])]] = body if chunk[0] == '\x1e' else None
        return result

    def snapshot(self):
        return self.probe('snapshot', '--interface', self.interface)

    def helper(self, *verb):
        if self.has_helper:
            self.run('sudo', '-n', HELPER, *verb, timeout=120)


def parse_stats(text):
    """The numbers of an rsync-style --stats report, keyed by their labels."""
    result = {}
    for line in text.splitlines():
        match = re.match(r'\s*([A-Za-z][A-Za-z ]+?):\s+([\d,.]+)', line)
        if match:
            value = match.group(2).replace(',', '').rstrip('.')
            result[match.group(1).strip().lower().replace(' ', '_')] = float(value) if '.' in value else int(value)
    return result


def busy_fraction(before, after):
    """Share of CPU time not idle between two /proc/stat `cpu` lines."""
    first, second = (list(map(int, line.split()[1:])) for line in (before, after))
    total = sum(second) - sum(first)
    idle = (second[3] + second[4]) - (first[3] + first[4])
    return 1.0 - idle / total if total > 0 else 0.0


def gate_problem(host, previous, current):
    """Why a host is not ready for a sample, or None."""
    gates, memory = host.gates, current.get('memory', {})
    if previous.get('cpu_jiffies') and current.get('cpu_jiffies'):
        busy = busy_fraction(previous['cpu_jiffies'][0], current['cpu_jiffies'][0])
        if busy > gates['max_busy']:
            return f'{host.name} is {busy:.0%} busy'
    dirty = memory.get('Dirty', 0) + memory.get('Writeback', 0)
    if dirty > gates['max_dirty_bytes']:
        return f'{host.name} has {dirty >> 20} MiB dirty'
    hottest = max(current.get('temp_millic', {}).values(), default=0) / 1000
    if hottest > gates['max_temp_c']:
        return f'{host.name} is at {hottest:.0f} C'
    if int(current.get('throttled', '0x0'), 16) & THROTTLE_NOW:
        return f'{host.name} is throttled ({current["throttled"]})'
    return None


def throttle_problem(host, before, after):
    """A throttle condition that arose during a sample, or None."""
    first, second = (int(state.get('throttled', '0x0'), 16) for state in (before, after))
    if second & THROTTLE_NOW or (second & THROTTLE_EVER) != (first & THROTTLE_EVER):
        return f'{host.name} throttled during the sample ({before.get("throttled")} -> {after.get("throttled")})'
    return None


def work_path(host, run_id, *parts):
    """A path under the host's owned work directory for this run; never anything else."""
    for part in (run_id, *parts):
        if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]*', part):
            raise ValueError(f'unsafe path component {part!r}')
    return '/'.join((host.root, 'work', run_id, *parts))


def client_role(arm, cell):
    """Which end starts the transfer: the arm's choice if it makes one, else the cell's."""
    return arm.get('client') or cell['client']


def engine_env(arm, role, host, run_id, tag, end):
    """measure.py options that give one end of a tunables build its constants and its metrics file."""
    options = []
    if tune := arm.get('tune', {}).get(role):
        options += ['--env', f'XSYNC_TUNE={tune}']
    if arm.get('metrics'):
        options += ['--env', 'XSYNC_METRICS=' + work_path(host, run_id, 'logs', f'{tag}.{end}.engine.json')]
    return options


RESOLVE = 'import socket,sys; print(socket.getaddrinfo(sys.argv[1], 22, socket.AF_INET, socket.SOCK_STREAM)[0][4][0])'


def ssh_target(client, peer, addresses):
    """(user@host, extra ssh options) by which a client reaches a peer.

    With an address the run looked up once, the name is not resolved again for
    every transfer: a host's multicast DNS can take five seconds to answer when
    its cache has lapsed, which is noise in the timing, not part of either tool.
    The host key is still checked against the peer's name.
    """
    address = (addresses or {}).get(f'{client.name}>{peer.name}')
    if not address:
        return peer.ssh, []
    user, _, name = peer.ssh.rpartition('@')
    return (f'{user}@{address}' if user else address), [f'-oHostKeyAlias={name}']


def transfer_rsh(arm, alias, log):
    # Keep OpenSSH's own trace apart from application stderr on both engines.
    options = ['-v', '-S', 'none', '-E', log + '.ssh', *alias, *arm.get('ssh_options', [])]
    return RSH + ' ' + shlex.join(options)


def ssh_transport(trace):
    patterns = {'key_exchanges': 'algorithm:', 'ciphers_to_server': 'client->server cipher:',
                'ciphers_to_client': 'server->client cipher:'}
    return {'kind': 'ssh', **{key: sorted(set(re.findall(rf'^debug1: kex: {label} (\S+)', trace, re.M)))
                             for key, label in patterns.items()}}


def pipe_command(arm, cell, hosts, run_id, tag, addresses=None, local_link=False):
    """A pipe arm's transfer: xspipe.py's tar streams, pushed from the sender or, local, run on the receiver.

    On a local link both roots are on this machine: the streams read the sender's tree and need no network.
    """
    sender, receiver = hosts[cell['sender']], hosts[cell['receiver']]
    client = receiver if arm['local'] or local_link else sender
    source = f'{(sender if local_link else client).root}/corpora/{cell["corpus"]}'
    destination = work_path(receiver, run_id, cell['id'], arm['name'])
    log = work_path(client, run_id, 'logs', tag)
    pipe = ['python3', client.bin('xspipe.py'), 'push', '--src', source, '--dest', destination,
            '--streams', str(arm['streams']), '--codec', arm['codec']]
    if not (arm['local'] or local_link):
        target, alias = ssh_target(sender, receiver, addresses)
        pipe += ['--rsh', transfer_rsh(arm, alias, log), '--target', target,
                 '--measure', shlex.join(['python3', receiver.bin('measure.py')]),
                 '--metrics-base', work_path(receiver, run_id, 'logs', f'{tag}.peer')]
    argv = [*CLEAN_ENV, 'python3', client.bin('measure.py'), '--metrics',
            work_path(client, run_id, 'logs', f'{tag}.client.json'), '--', *pipe]
    peer = sender if client is receiver else receiver
    return client, peer, argv, f'{shlex.join(argv)} > {shlex.quote(log + ".out")} 2> {shlex.quote(log + ".err")}'


def merged_metrics(text):
    """One measure.py record from several (a pipe's receiving streams): the slowest wall, summed CPU."""
    parts = [json.loads(line) for line in text.splitlines() if line.strip()]
    if not parts:
        return None
    return {'returncode': max((part['returncode'] for part in parts), key=abs),
            'wall_seconds': max(part['wall_seconds'] for part in parts),
            'user_seconds': sum(part['user_seconds'] for part in parts),
            'system_seconds': sum(part['system_seconds'] for part in parts),
            'max_rss_bytes': max(part['max_rss_bytes'] for part in parts),
            'voluntary_switches': sum(part['voluntary_switches'] for part in parts),
            'involuntary_switches': sum(part['involuntary_switches'] for part in parts),
            'streams': len(parts)}


def fixed_flags(arm):
    """Options every sample of a tool gets: its report, no fallback to rsync, and no progress display."""
    return {'xs': ['--stats', '--no-fallback', '--no-progress'],
            'xs-rs': ['--stats', '--no-fallback', '--progress=never']}.get(arm['tool'], ['--stats'])


def parts_command(arm, cell, hosts, run_id, tag, parts, addresses=None):
    """A two-part arm's transfer: one run per part of the cell's union corpus, into one destination.

    `serial` runs them one after the other in the arm's order and stops at a failure; `concurrent`
    starts them together. The sample's time is the whole script's, measured on the client, from the
    first start to the last exit. Each run is measured on its own as well, as tag.pN.
    """
    runs = []
    for index, role in enumerate(arm['parts']):
        part = {key: value for key, value in arm.items() if key not in ('parts', 'mode')}
        client, peer, _, script = transfer_command(part, dict(cell, corpus=parts[cell['corpus']][role]), hosts,
                                                   run_id, f'{tag}.p{index}', addresses)
        runs.append(script)
    argv = [*CLEAN_ENV, 'python3', client.bin('measure.py'), '--metrics',
            work_path(client, run_id, 'logs', f'{tag}.client.json'), '--', 'sh', '-c', combined(runs, arm['mode'])]
    log = work_path(client, run_id, 'logs', tag)
    return client, peer, argv, f'{shlex.join(argv)} > {shlex.quote(log + ".out")} 2> {shlex.quote(log + ".err")}'


def combined(scripts, mode):
    """One sh script that runs several: `serial` in order, stopping at the first failure, or
    `concurrent` all at once. It fails if any of them does."""
    if mode == 'serial':
        return ' && '.join(f'{{ {script}; }}' for script in scripts)
    started = ' '.join(f'{{ {script}; }} & p{index}=$!;' for index, script in enumerate(scripts))
    waited = ' '.join(f'wait $p{index} || status=1;' for index in range(len(scripts)))
    return f'{started} status=0; {waited} exit $status'


def summed_stats(reports):
    """One --stats report from several runs' (a two-part arm's): counts and byte totals added up."""
    total = {}
    for report in reports:
        for key, value in report.items():
            if not any(word in key for word in ('rate', 'speedup', 'per_sec', 'time')):
                total[key] = total.get(key, 0) + value
    return total


def transfer_command(arm, cell, hosts, run_id, tag, addresses=None, local_link=False, parts=None):
    """(client host, shell script) for one timed transfer, measured on both ends."""
    if arm.get('parts'):
        return parts_command(arm, cell, hosts, run_id, tag, parts, addresses)
    if arm['tool'] == 'pipe':
        return pipe_command(arm, cell, hosts, run_id, tag, addresses, local_link)
    sender, receiver = hosts[cell['sender']], hosts[cell['receiver']]
    if local_link:
        # One machine, two drives: the tool copies between its own paths, as one measured process.
        source = f'{sender.root}/corpora/{cell["corpus"]}/'
        destination = work_path(receiver, run_id, cell['id'], arm['name']) + '/'
        fixed = fixed_flags(arm)
        paths = [source, destination]
        if arm['tool'] == 'cp':
            # cp copies a directory's contents with SRC/. into a DEST it creates; it has no --stats.
            fixed, paths = [], [source + '.', destination.rstrip('/')]
        argv = [*CLEAN_ENV, 'python3', receiver.bin('measure.py'), '--metrics',
                work_path(receiver, run_id, 'logs', f'{tag}.client.json'),
                *engine_env(arm, 'receiver', receiver, run_id, tag, 'client'), '--', arm['binary'][receiver.name],
                *arm['flags'], *fixed, *paths]
        log = work_path(receiver, run_id, 'logs', tag)
        return receiver, sender, argv, f'{shlex.join(argv)} > {shlex.quote(log + ".out")} 2> {shlex.quote(log + ".err")}'
    client = sender if client_role(arm, cell) == 'sender' else receiver
    peer = receiver if client is sender else sender
    source = f'{sender.root}/corpora/{cell["corpus"]}/'
    destination = work_path(receiver, run_id, cell['id'], arm['name']) + '/'
    program = arm['binary'][peer.name]
    role = client_role(arm, cell)
    peer_program = shlex.join(['python3', peer.bin('measure.py'), '--metrics',
                               work_path(peer, run_id, 'logs', f'{tag}.peer.json'),
                               *engine_env(arm, 'receiver' if role == 'sender' else 'sender', peer, run_id, tag, 'peer'),
                               '--', program])
    fixed = fixed_flags(arm)
    target, alias = ssh_target(client, peer, addresses)
    remote = lambda path: f'{target}:{path}'
    paths = [source, remote(destination)] if client is sender else [remote(source), destination]
    tool = [arm['binary'][client.name]]
    if delay := arm.get('delay_s', {}).get(cell['id']):
        # An injected, known slowdown, inside the measured region.
        tool = ['sh', '-c', 'sleep "$0"; exec "$@"', f'{delay:.4f}', *tool]
    # An arm may add options to the SSH client the transfer uses, such as a cipher.
    log = work_path(client, run_id, 'logs', tag)
    rsh = transfer_rsh(arm, alias, log)
    argv = [*CLEAN_ENV, 'python3', client.bin('measure.py'), '--metrics',
            work_path(client, run_id, 'logs', f'{tag}.client.json'),
            *engine_env(arm, role, client, run_id, tag, 'client'), '--', *tool,
            *arm['flags'], *fixed, '-e', rsh, f'--rsync-path={peer_program}', *paths]
    return client, peer, argv, f'{shlex.join(argv)} > {shlex.quote(log + ".out")} 2> {shlex.quote(log + ".err")}'


class Run:
    def __init__(self, plan_path):
        self.directory = pathlib.Path(plan_path).resolve().parent
        self.plan = json.loads(pathlib.Path(plan_path).read_text())
        self.run_id = self.plan['run_id']
        # A host on the driver's own machine (a local link's other drive) is run in place too.
        driver_ssh = self.plan['hosts'][self.plan['driver']]['ssh']
        self.hosts = {name: Host(name, spec, name == self.plan['driver'] or spec['ssh'] == driver_ssh,
                                 self.plan.get('bundle'))
                      for name, spec in self.plan['hosts'].items()}
        self.local_link = bool(self.plan.get('local_link'))
        self.arms = {arm['name']: arm for arm in self.plan['arms']}
        self.cells = {cell['id']: cell for cell in self.plan['cells']}
        self.samples = open(self.directory / 'samples.jsonl', 'a', buffering=1)
        self.blocks = open(self.directory / 'blocks.jsonl', 'a', buffering=1)
        self.done = 0
        self.total = sum(len(block['orders'][0]) for block in self.plan['blocks'])
        self.seeded = set()
        self.last_read = None  # (reader, corpus, cell, block, attempt) of the previous sample's source read
        self.addresses = {}  # 'client>peer': the IPv4 address the client reaches the peer at, looked up once
        self.stopping = False

    def status(self, state, detail=''):
        temporary = self.directory / 'status.json.tmp'
        temporary.write_text(json.dumps({'state': state, 'detail': detail, 'utc': utc(), 'pid': os.getpid(),
                                         'samples_done': self.done, 'samples_planned': self.total}) + '\n')
        temporary.replace(self.directory / 'status.json')

    def append(self, stream, record):
        stream.write(json.dumps(record, separators=(',', ':')) + '\n')
        os.fsync(stream.fileno())

    # -- once per run ------------------------------------------------------

    def ensure_receiver_manifest(self, host, name, corpus):
        """Install missing verification metadata from the plan, preserving existing manifests."""
        script = """import json, pathlib, sys
path = pathlib.Path(sys.argv[1])
pinned = json.loads(sys.argv[2])
if not path.exists():
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        with path.open('x') as stream:
            json.dump(pinned, stream)
    except FileExistsError:
        pass
found = json.loads(path.read_text())
if any(found.get(key) != pinned[key] for key in ('digest', 'quick_digest')):
    sys.exit('receiver manifest differs from the pinned corpus')
"""
        host.run('python3', '-c', script, f'{host.root}/corpora/{name}.manifest.json', json.dumps(corpus))

    def prepare(self):
        """Refuse to start unless every host holds what the plan names."""
        self.status('preparing')
        for host in self.hosts.values():
            names = sorted({pathlib.PurePosixPath(arm['binary'][host.name]).name for arm in self.arms.values()
                            if arm['tool'] in ENGINES} | set(self.plan['scripts']))
            rsync_programs = {arm['binary'][host.name] for arm in self.arms.values() if arm['tool'] == 'rsync'}
            if len(rsync_programs) > 1:
                raise RuntimeError(f'{host.name}: multiple rsync executables need separate provenance')
            report = host.probe('staged', '--root', host.root, *(['--bundle', host.bundle] if host.bundle else []),
                                *(['--rsync', next(iter(rsync_programs))] if rsync_programs else []), *names)
            for arm in self.arms.values():
                name = pathlib.PurePosixPath(arm['binary'][host.name]).name
                if arm['tool'] in ENGINES and report['files'].get(name) != arm['sha256'][host.name]:
                    raise RuntimeError(f'{host.name}: {name} is not the recorded build')
            for name, digest in self.plan['scripts'].items():
                if report['files'].get(name) != digest:
                    raise RuntimeError(f'{host.name}: {name} differs from the planned copy')
            arm_rsync = report.get('rsync', {})
            self.plan.setdefault('observed', {})[host.name] = {'rsync': arm_rsync, 'hostname': report['hostname']}
            if host.has_helper:
                state = dict(line.split('=', 1) for line in
                             host.run('sudo', '-n', HELPER, 'status').stdout.splitlines() if '=' in line)
                if state.get('netem') != 'off' or state.get('netem_timer') != 'off':
                    raise RuntimeError(f'{host.name}: a netem qdisc is active')
                # Exit 3 means this host has no scratch mount configured, which is fine.
                trimmed = None
                for verb in ('mount-scratch', 'trim-scratch'):
                    done = host.run('sudo', '-n', HELPER, verb, check=False, timeout=3600)
                    if done.returncode not in (0, 3):
                        raise RuntimeError(f'{host.name}: {verb}: {done.stderr.strip()}')
                    trimmed = done.stdout.strip() if verb == 'trim-scratch' and done.returncode == 0 else trimmed
                self.plan['observed'][host.name]['trim'] = trimmed
            host.run('mkdir', '-p', work_path(host, self.run_id, 'logs'), f'{host.root}/runs')
            if not self.plan.get('background'):
                # Tell background runs that share this host to wait.
                host.run('touch', f'{host.root}/runs/.foreground-{self.run_id}')
        for name, corpus in self.plan['corpora'].items():
            # A local pipe reads the receiver's own copy, so that copy must be the pinned one as well.
            # A union's parts are read wherever the union is: a two-part arm copies them.
            unions = {union for union, roles in self.plan.get('parts', {}).items() if name in roles.values()}
            readers = {cell['sender'] for cell in self.cells.values() if cell['corpus'] == name or cell['corpus'] in unions}
            if any(arm.get('local') for arm in self.arms.values()) and not self.local_link:
                readers |= {cell['receiver'] for cell in self.cells.values() if cell['corpus'] == name}
            for sender in sorted(readers):
                host = self.hosts[sender]
                manifest = f'{host.root}/corpora/{name}.manifest.json'
                full = any(cell['corpus'] == name and 'ssh_setup' in cell for cell in self.cells.values())
                found = json.loads(host.run('python3', host.bin('corpus.py'), 'verify', f'{host.root}/corpora/{name}',
                                            '--manifest', manifest, *([] if full else ['--quick']), timeout=1800).stdout)
                if found['digest'] != corpus['digest']:
                    raise RuntimeError(f'{sender}: corpus {name} is not the pinned one')
            # Receive-only hosts need the pinned digests, but do not need a source tree.
            for receiver in sorted({cell['receiver'] for cell in self.cells.values() if cell['corpus'] == name}):
                self.ensure_receiver_manifest(self.hosts[receiver], name, corpus)
        for cell in self.cells.values():
            for arm in self.arms.values():
                sender, receiver = self.hosts[cell['sender']], self.hosts[cell['receiver']]
                client = sender if client_role(arm, cell) == 'sender' else receiver
                peer = receiver if client is sender else sender
                key = f'{client.name}>{peer.name}'
                fixed = self.link_address(peer.name)
                if key not in self.addresses and not peer.local:
                    name = peer.ssh.rpartition('@')[2]
                    self.addresses[key] = fixed or client.run('python3', '-c', RESOLVE, name, timeout=60).stdout.strip()
        self.plan['observed']['addresses'] = self.addresses
        for receiver in sorted({cell['receiver'] for cell in self.cells.values()}):
            host = self.hosts[receiver]
            if any(arm.get('writeback') for arm in self.arms.values()):
                if not host.has_helper:
                    raise RuntimeError(f'{receiver}: a writeback arm needs the helper on the receiver')
                version = dict(line.split('=', 1) for line in host.run(HELPER, 'status', check=False).stdout.splitlines()
                               if '=' in line).get('version', '0')
                if int(version) < 3:
                    raise RuntimeError(f'{receiver}: the helper is version {version}; writeback needs version 3')
                host.helper('writeback', 'restore')  # start from the host's own settings
        if any(observed.get('trim') for observed in self.plan['observed'].values() if isinstance(observed, dict)):
            time.sleep(15)  # a drive works through a large trim for a few seconds afterwards
        for host in self.hosts.values():
            host.helper('governor', 'performance')
        (self.directory / 'run.json').write_text(json.dumps(
            {'schema': SCHEMA, 'run_id': self.run_id, 'started_utc': utc(), 'driver': socket.gethostname(),
             'plan': self.plan}, indent=1) + '\n')

    def link_address(self, host):
        """The address the plan's link names for a host, if it reaches it by its own address."""
        for link in self.plan.get('links', {}).values():
            if address := link.get('address', {}).get(host):
                return address
        return None

    def yield_to_foreground(self):
        """A background run waits while a path experiment is using any of its hosts."""
        while self.plan.get('background') and not self.stopping:
            busy = [host.name for host in self.hosts.values()
                    if host.shell(f'find {shlex.quote(host.root + "/runs")} -maxdepth 1 -name ".foreground-*" -mmin -720',
                                  check=False, timeout=60).stdout.strip()]
            if not busy:
                return
            self.status('yielding', 'a path experiment is using ' + ', '.join(busy))
            time.sleep(60)

    def finish(self):
        for host in self.hosts.values():
            try:
                host.run('rm', '-f', f'{host.root}/runs/.foreground-{self.run_id}', check=False, timeout=60)
                host.helper('governor', 'restore')
                if any(arm.get('writeback') for arm in self.arms.values()) and host.name in {
                        cell['receiver'] for cell in self.cells.values()}:
                    host.helper('writeback', 'restore')
                host.run('rm', '-rf', '--', work_path(host, self.run_id), check=False, timeout=600)
            except Exception as error:  # every host gets its turn
                print(f'cleanup on {host.name}: {error}', flush=True)

    # -- once per sample ---------------------------------------------------

    def prepare_destination(self, cell, arm, destination):
        receiver, sender = self.hosts[cell['receiver']], self.hosts[cell['sender']]
        if cell['scenario'] == 'fresh':
            receiver.run('rm', '-rf', '--', destination, timeout=1800)
            receiver.run('mkdir', '-p', os.path.dirname(destination))
        elif cell['scenario'].startswith('update-') or (cell['id'], arm['name']) not in self.seeded:
            # noop: an identical destination, made once and left unchanged by every sample
            if not cell['scenario'].startswith('update-'):
                receiver.run('rm', '-rf', '--', destination, timeout=1800)
            receiver.run('mkdir', '-p', destination)
            # Seeded from whichever end starts this arm's transfers; the other may accept no connections.
            source = sender.root + '/corpora/' + cell['corpus'] + '/'
            if self.local_link:
                checksum = 'c' if cell['scenario'].startswith('update-') else ''
                receiver.shell(f'rsync -aH{checksum} {shlex.quote(source)} {shlex.quote(destination + "/")}', timeout=7200)
                self.seeded.add((cell['id'], arm['name']))
                return
            if client_role(arm, cell) == 'sender':
                target, alias = ssh_target(sender, receiver, self.addresses)
                client, paths = sender, (source, target + ':' + destination + '/')
            else:
                target, alias = ssh_target(receiver, sender, self.addresses)
                client, paths = receiver, (target + ':' + source, destination + '/')
            rsh = ' '.join([RSH, *alias])
            checksum = 'c' if cell['scenario'].startswith('update-') else ''
            client.shell(f'rsync -aH{checksum} -e {shlex.quote(rsh)} {shlex.quote(paths[0])} {shlex.quote(paths[1])}', timeout=7200)
            self.seeded.add((cell['id'], arm['name']))

    def apply_cache(self, cell, destination, arm=None, block=None, attempt=None):
        """Make the cache state the cell asks for. Returns whether the source was read to warm it."""
        sender, receiver = self.hosts[cell['sender']], self.hosts[cell['receiver']]
        if cell['cache'] == 'cold':
            self.last_read = None
            for host in (sender, receiver):
                host.helper('drop-caches')
            return False
        # A local pipe reads the receiver's own copy; on a local link everything reads the sender's drive.
        reader = receiver if (arm or {}).get('local') and not self.local_link else sender
        # The arms of a block run back to back on one cell, and each transfer reads the whole source,
        # so after the first sample of a block the source is still cached, if it fits: reading it all
        # again (a minute for a 216,000-file tree) would only keep the link idle. A corpus over 40% of
        # the reader's memory may have been evicted, so it is read before every sample as before.
        key = (reader.name, cell['corpus'], cell['id'], block, attempt)
        size = self.plan['corpora'][cell['corpus']]['bytes']
        fits = size < 0.4 * reader.memory_bytes()
        warmed = not (fits and self.last_read == key)
        if warmed:
            source = shlex.quote(f'{reader.root}/corpora/{cell["corpus"]}')
            reader.shell(f'find {source} -type f -exec cat {{}} + > /dev/null', timeout=3600)
        self.last_read = key
        if cell['scenario'] != 'fresh':
            receiver.shell(f'find {shlex.quote(destination)} -type f -size +0 > /dev/null', timeout=3600)
        return warmed

    def settle(self, cell, destination):
        """Flush the destination filesystem, then wait until both hosts are quiet. Returns their states."""
        sender, receiver = self.hosts[cell['sender']], self.hosts[cell['receiver']]
        receiver.run(*receiver.sync_argv(os.path.dirname(destination)), timeout=1800)
        started = time.monotonic()
        previous = {host.name: host.snapshot() for host in (sender, receiver)}
        while True:
            time.sleep(1.0)
            current = {host.name: host.snapshot() for host in (sender, receiver)}
            problems = [problem for host in (sender, receiver)
                        if (problem := gate_problem(host, previous[host.name], current[host.name]))]
            waited = time.monotonic() - started
            if not problems:
                return current, waited
            if waited > min(sender.gates['settle_timeout_s'], receiver.gates['settle_timeout_s']):
                raise Void('did not settle: ' + '; '.join(problems))
            previous = current

    def setup_sample(self, cell, arm, sender, receiver, record):
        setup = cell['ssh_setup']
        target, alias = ssh_target(sender, receiver, self.addresses)
        record['cell']['ssh_setup'] = setup
        record.update(client_host=sender.name, peer_host=receiver.name, utc_start=utc())
        try:
            # A new directory per attempt also prevents checking data from an earlier copy.
            parent = work_path(receiver, self.run_id)
            root = receiver.run('mktemp', '-d', f'{parent}/ssh-setup.XXXXXXXX', timeout=30).stdout.strip() \
                if setup['workload'] == 'tiny-one' else parent
            args = SimpleNamespace(host=target, ssh_option=[option.removeprefix('-o') for option in alias],
                                   delay_ms=setup['delay_ms'], xs=pathlib.Path(arm['binary'][sender.name]),
                                   remote_xs=arm['binary'][receiver.name], remote_root=root,
                                   source=pathlib.Path(sender.root) / 'corpora' / 'tiny-one')
            try:
                sample, evidence = ssh_setup.measure_cell(args, arm['expected_kex'], setup['reuse'], setup['workload'])
            finally:
                if setup['workload'] == 'tiny-one':
                    receiver.run('rm', '-rf', '--', root, timeout=30)
            transport = {'kind': 'ssh', 'handshake': 'reused' if setup['reuse'] else 'fresh'}
            for field, observed in (('key_exchanges', 'observed_kex'), ('ciphers_to_server', 'cipher_to_server'),
                                    ('ciphers_to_client', 'cipher_to_client')):
                transport[field] = [evidence[observed]] if evidence.get(observed) else []
            record.update(transport=transport,
                          ssh_setup=sample, wall_s=sample['wall_ms'] / 1000,
                          setup_s=(sample['wall_ms'] if setup['workload'] == 'true' else sample['first_byte_ms']) / 1000,
                          verify={'mode': 'sha256' if setup['workload'] == 'tiny-one' else 'stdout', 'ok': True})
            if setup['reuse']:
                record['ssh_master'] = evidence
            expected = arm['expected_kex']
            if (sample['observed_kex'] != (None if setup['reuse'] else expected) or evidence.get('observed_kex') != expected
                    or any(evidence.get(field) != ssh_setup.CIPHER for field in ('cipher_to_server', 'cipher_to_client'))):
                raise Void(f'unexpected SSH exchange or cipher for {expected}, reuse={setup["reuse"]}')
            record['valid'] = True
        except Void as error:
            record['void_reason'] = str(error)
        except (OSError, RuntimeError, subprocess.TimeoutExpired, ValueError) as error:
            record['void_reason'] = f'SSH setup failed: {str(error)[-500:]}'
        record['utc_end'] = utc()
        self.append(self.samples, record)
        self.done += 1
        return record

    def sample(self, cell, arm, block, attempt, position, previous_arm, verify_full):
        sender, receiver = self.hosts[cell['sender']], self.hosts[cell['receiver']]
        tag = f'{cell["id"]}.b{block}.a{attempt}.{arm["name"]}'
        destination = work_path(receiver, self.run_id, cell['id'], arm['name'])
        no_peer = arm.get('local') or self.local_link  # one process on one machine
        record = {'schema': SCHEMA, 'experiment': self.plan['experiment'], 'spec_sha256': self.plan['spec_sha256'],
                  'run_id': self.run_id, 'seed': self.plan['seed'], 'kind': self.plan['kind'],
                  'cell_id': cell['id'], 'cell': {key: cell[key] for key in
                                                  ('corpus', 'scenario', 'sender', 'receiver', 'client', 'link',
                                                   'cache')},
                  'block': block, 'attempt': attempt, 'position': position, 'arm': arm['name'],
                  'previous_arm': previous_arm, 'control': arm['name'] == self.plan['control'],
                  'tool': arm['tool'], 'rev': arm.get('rev'), 'flags': arm['flags'],
                  'transport': {'kind': 'local'} if no_peer else ssh_transport(''),
                  'expected_kex': arm.get('expected_kex'),
                  'injected_delay_s': arm.get('delay_s', {}).get(cell['id']),
                  'client_role': client_role(arm, cell), 'ssh_options': arm.get('ssh_options', []),
                  'tune': arm.get('tune', {}),
                  'corpus_files': self.plan['corpora'][cell['corpus']]['files'],
                  'corpus_bytes': self.plan['corpora'][cell['corpus']]['bytes'],
                  'valid': False, 'void_reason': None}
        if 'ssh_setup' in cell:
            return self.setup_sample(cell, arm, sender, receiver, record)
        try:
            if arm.get('writeback'):
                receiver.helper('writeback', arm['writeback'])  # before the settle, which flushes under it
            self.prepare_destination(cell, arm, destination)
            change_record = None
            if cell['scenario'].startswith('update-'):
                fraction = {'update-0p1pct': 10, 'update-1pct': 100, 'update-10pct': 1000}[cell['scenario']]
                change_record = work_path(receiver, self.run_id, 'logs', tag + '.changes.json')
                prepared = receiver.run('python3', receiver.bin('corpus.py'), 'stale', destination,
                                        '--manifest', f'{receiver.root}/corpora/{cell["corpus"]}.manifest.json',
                                        '--permyriad', str(fraction), '--seed', f'{self.plan["seed"]}-{block}-{attempt}',
                                        '--work-root', work_path(receiver, self.run_id), '--record', change_record,
                                        timeout=1800)
                record['update'] = json.loads(prepared.stdout)
            record['cache_warmed'] = self.apply_cache(cell, destination, arm, block, attempt)
            before, record['settle_s'] = self.settle(cell, destination)
            if arm.get('parts'):
                # Both parts' runs write into it, possibly at once: it exists before either starts.
                receiver.run('mkdir', '-p', destination)
            client, peer, argv, script = transfer_command(arm, cell, self.hosts, self.run_id, tag, self.addresses,
                                                          self.local_link, self.plan.get('parts'))
            record.update(client_host=client.name, peer_host=peer.name, argv=argv, utc_start=utc())
            exit_status = client.shell(script, check=False, timeout=self.plan['sample_timeout_s']).returncode
            record['utc_end'] = utc()
            sync = receiver.run('python3', '-c', 'import subprocess,sys,time; s=time.perf_counter(); '
                                'subprocess.run(sys.argv[1:],check=True); print(time.perf_counter()-s)',
                                *receiver.sync_argv(destination), check=False,
                                timeout=1800)  # a failed transfer may leave nothing to sync
            after = {host.name: host.snapshot() for host in (sender, receiver)}
            record['host_state'] = {name: {'before': before[name], 'after': after[name]} for name in before}
            # Each end's output, metrics and engine counters in one command per host.
            log = work_path(client, self.run_id, 'logs', tag)
            logs = {role: work_path(host, self.run_id, 'logs', tag) for role, host in (('client', client), ('peer', peer))}
            wanted = {'client': {'out': log + '.out', 'err': (log + '.err', 2000), 'metrics': logs['client'] + '.client.json',
                                 'engine': logs['client'] + '.client.engine.json'},
                      'peer': {'metrics': logs['peer'] + '.peer.json', 'engine': logs['peer'] + '.peer.engine.json'}}
            if arm['tool'] == 'pipe' or no_peer:
                wanted['peer'] = {}  # one record per receiving stream, merged below; a local pipe has no peer at all
            parts = arm.get('parts') or []
            trace_keys = []
            if not no_peer:
                trace_keys = [f'p{index}.ssh' for index in range(len(parts))] if parts else ['ssh']
                wanted['client'].update({key: log + '.' + key for key in trace_keys})
            for index in range(len(parts)):
                wanted['client'].update({f'p{index}.out': log + f'.p{index}.out', f'p{index}.err': (log + f'.p{index}.err', 2000),
                                         f'p{index}.metrics': logs['client'] + f'.p{index}.client.json'})
                wanted['peer'][f'p{index}.metrics'] = logs['peer'] + f'.p{index}.peer.json'
            got = {'client': client.read_files(wanted['client']),
                   'peer': peer.read_files(wanted['peer']) if wanted['peer'] else {}}
            traces = [got['client'][key] or '' for key in trace_keys]
            if traces:
                record['transport'] = ssh_transport('\n'.join(traces))
            record['stdout'], record['stderr'] = got['client']['out'] or '', got['client']['err'] or ''
            record['stats'] = parse_stats(record['stdout'])
            if parts:
                # Each part's own run; the sample's stats are theirs added up, its peer theirs merged.
                load = lambda text: json.loads(text) if text else None
                record['parts'] = [{'part': role, 'corpus': self.plan['parts'][cell['corpus']][role],
                                    'stats': parse_stats(got['client'][f'p{index}.out'] or ''),
                                    'stderr': got['client'][f'p{index}.err'] or '',
                                    'client': load(got['client'][f'p{index}.metrics']),
                                    'peer': load(got['peer'][f'p{index}.metrics'])}
                                   for index, role in enumerate(parts)]
                for entry in record['parts']:
                    entry['wall_s'] = (entry['client'] or {}).get('wall_seconds')
                record['mode'] = arm['mode']
                record['stats'] = summed_stats([entry['stats'] for entry in record['parts']])
                record['stderr'] += ''.join(entry['stderr'] for entry in record['parts'])
            for role, host in (('client', client), ('peer', peer)):
                if role == 'peer' and no_peer:
                    record[role] = None
                    continue
                if arm['tool'] == 'pipe' and role == 'peer':
                    found = None if arm['local'] else host.shell(
                        'cat ' + shlex.quote(logs['peer']) + '.peer.*.json', check=False)
                    record[role] = merged_metrics(found.stdout) if found and found.returncode == 0 else None
                    continue
                if parts and role == 'peer':
                    found = [entry['peer'] for entry in record['parts']]
                    record[role] = None if None in found else merged_metrics(
                        '\n'.join(json.dumps(metrics) for metrics in found))
                    continue
                text = got[role].get('metrics')
                record[role] = json.loads(text) if text else None
            if arm.get('metrics'):
                # What each end of a tunables build counted for itself.
                record['engine'] = {}
                for role in ('client', 'peer'):
                    lines = (got[role].get('engine') or '').strip().splitlines()
                    record['engine'][role] = json.loads(lines[-1]) if lines else None
            if exit_status or not record['client'] or record['client']['returncode']:
                diagnostic = '\n'.join([*traces, record['stderr']]).strip()
                raise Void(f'the transfer exited {exit_status}: {diagnostic[-300:]}')
            if any(not ssh_transport(trace)['key_exchanges'] for trace in traces):
                raise Void('no key exchange observed in the SSH transfer trace')
            if (expected_kex := arm.get('expected_kex')) and record['transport'].get('key_exchanges') != [expected_kex]:
                raise Void(f'SSH did not negotiate the expected key exchange {expected_kex}')
            if not no_peer and (not record['peer'] or record['peer']['returncode']):
                raise Void('the peer process failed or left no metrics')
            if sync.returncode:
                raise Void('could not sync the destination filesystem: ' + sync.stderr.strip()[-200:])
            record['wall_s'] = record['client']['wall_seconds']
            record['sync_s'] = float(sync.stdout)
            record['durable_s'] = record['wall_s'] + record['sync_s']
            counters = lambda name, key: (after[name].get('counters', {}).get(key) or 0) - \
                                         (before[name].get('counters', {}).get(key) or 0)
            record['wire'] = {'sender_tx_bytes': counters(sender.name, 'tx_bytes'),
                              'receiver_rx_bytes': counters(receiver.name, 'rx_bytes'),
                              'sender_retransmits': after[sender.name].get('tcp', {}).get('RetransSegs', 0)
                              - before[sender.name].get('tcp', {}).get('RetransSegs', 0)}
            quick = cell['scenario'] == 'noop' or not verify_full
            manifest = f'{receiver.root}/corpora/{cell["corpus"]}.manifest.json'
            content = arm.get('verify') == 'content'
            if content or self.local_link:
                # Against the sender's manifest, whose file listing beside it names any path that differs;
                # contents only for cp -r, which keeps no modes, times or links.
                manifest = f'{sender.root}/corpora/{cell["corpus"]}.manifest.json'
            checked = receiver.run('python3', receiver.bin('corpus.py'), 'verify', destination, '--manifest', manifest,
                                   *(['--quick'] if quick else []), *(['--content'] if content else []),
                                   check=False, timeout=7200)
            record['verify'] = {'mode': ('quick' if quick else 'full') + ('-content' if content else ''),
                                'ok': checked.returncode == 0}
            if checked.returncode:
                # The paths that differ are on stdout; a checker that could not run says why on stderr.
                raise Void('the destination does not match the corpus manifest: '
                           + (checked.stdout.strip()[:300] or checked.stderr.strip()[-300:]))
            if change_record:
                changed = receiver.run('python3', receiver.bin('corpus.py'), 'verify-changes', destination,
                                       '--record', change_record, check=False, timeout=7200)
                record['verify']['changed_files_ok'] = changed.returncode == 0
                if changed.returncode:
                    raise Void('incremental backup left incorrect content in an edited file')
            for host in (sender, receiver):
                if problem := throttle_problem(host, before[host.name], after[host.name]):
                    raise Void(problem)
            record['valid'] = True
        except Void as void:
            record['void_reason'] = str(void)
        except (RuntimeError, subprocess.TimeoutExpired, ValueError) as error:
            record['void_reason'] = f'harness error: {error}'
        finally:
            if arm.get('writeback'):
                receiver.helper('writeback', 'restore')
        if self.plan.get('eager_cleanup') and cell['scenario'] == 'fresh':
            receiver.run('rm', '-rf', '--', destination, check=False, timeout=1800)  # a host short of space
        self.append(self.samples, record)
        self.done += 1
        return record

    def link_probe(self, cell):
        """Round-trip statistics and the interface used, from the sender's side."""
        sender, receiver = self.hosts[cell['sender']], self.hosts[cell['receiver']]
        if self.local_link:
            return {'local': True}  # no network between two drives of one machine
        report = sender.probe('route', '--peer', self.link_address(receiver.name) or self.plan['hosts'][receiver.name]['name'],
                              '--pings', '10')
        limit = self.plan['links'][cell['link']].get('max_rtt_ms')
        if report.get('dev') != sender.interface:
            raise Void(f'{sender.name} reaches {receiver.name} by {report.get("dev")}, not {sender.interface}')
        if 'rtt_avg_ms' not in report.get('ping', {}):
            raise Void(f'{receiver.name} does not answer ping')
        if limit and report['ping']['rtt_avg_ms'] > limit:
            raise Void(f'round trip is {report["ping"]["rtt_avg_ms"]} ms, above {limit}')
        return report

    def block(self, entry):
        cell = self.cells[entry['cell']]
        for attempt, order in enumerate(entry['orders']):
            summary = {'schema': SCHEMA, 'run_id': self.run_id, 'cell_id': cell['id'], 'block': entry['block'],
                       'attempt': attempt, 'order': order, 'utc': utc(), 'valid': False, 'void_reason': None}
            try:
                summary['link'] = self.link_probe(cell)
                previous = None
                for position, name in enumerate(order):
                    self.status('running', f'{cell["id"]} block {entry["block"]} attempt {attempt} {name}')
                    record = self.sample(cell, self.arms[name], entry['block'], attempt, position, previous,
                                         entry['verify_full'])
                    if not record['valid']:
                        raise Void(f'{name}: {record["void_reason"]}')
                    previous = name
                    if self.stopping:
                        raise Void('stopped')
                summary['valid'] = True
            except Void as void:
                summary['void_reason'] = str(void)
            self.append(self.blocks, summary)
            if summary['valid'] or self.stopping:
                return summary['valid']
        return False

    def execute(self, deadline=None):
        """Run the plan. With a deadline (epoch seconds), start no block that might run past it."""
        lock = open(pathlib.Path(self.plan['hosts'][self.plan['driver']]['root']) / 'runs' / '.lock', 'a+')
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            self.status('refused', 'another run holds the lock')
            return 1
        signal.signal(signal.SIGTERM, lambda *_: setattr(self, 'stopping', True))
        valid, attempted, longest, expired = 0, 0, 180.0, False
        try:
            self.prepare()
            for entry in self.plan['blocks']:
                if self.stopping:
                    break
                if deadline and time.time() + longest > deadline:
                    expired = True
                    break
                self.yield_to_foreground()
                started = time.monotonic()
                valid += self.block(entry)
                attempted += 1
                longest = max(longest, time.monotonic() - started)
        except Exception as error:
            self.finish()
            self.status('failed', f'{type(error).__name__}: {error}')
            raise
        self.finish()
        state = 'stopped' if self.stopping else 'deadline' if expired else 'complete'
        self.status(state, f'{valid} of {attempted} blocks valid, {len(self.plan["blocks"])} planned')
        return 0


if __name__ == '__main__':
    if len(sys.argv) not in (2, 4) or (len(sys.argv) == 4 and sys.argv[2] != '--deadline'):
        sys.exit('usage: agent.py RUN_DIRECTORY/plan.json [--deadline ISO-8601]')
    limit = datetime.datetime.fromisoformat(sys.argv[3]).timestamp() if len(sys.argv) == 4 else None
    sys.exit(Run(sys.argv[1]).execute(limit))
