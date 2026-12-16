"""The indexed-video backend for xdis video. xq, not this process, queues recipes."""
from collections import deque
from concurrent.futures import ThreadPoolExecutor, wait, FIRST_COMPLETED
from contextlib import ExitStack
from dataclasses import dataclass
from fractions import Fraction
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import posixpath
import re
import shlex
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import threading
import time
import uuid

runtime = Path(__file__).resolve().parent
job = json.loads(Path(sys.argv[1]).read_text())
state = Path(sys.argv[2])
outdir = Path(job['output'])
live = state.parent / 'live-av1.json'
tools = job['tools']
video, audio, subtitles = (job[k] for k in ('video', 'audio', 'subtitles'))
mux = job.get('mux')
output_names = job.get('output_names', {})
def recipe_hash(fields):
    return hashlib.sha256(json.dumps(fields,sort_keys=True).encode()).hexdigest()


# Scheduling, naming and scratch placement do not change the output media.
receipt_recipe = {k:v for k,v in job.items() if k not in ('mux','output_names','buffer_episodes','index')}
recipe_id = recipe_hash(receipt_recipe)
# Older receipts included the buffer size. Both were valid settings on disk.
receipt_ids = {recipe_id, *(recipe_hash(dict(receipt_recipe,buffer_episodes=n)) for n in (1,2))}
cancel = threading.Event()
workers = {w['name']: w for w in job['workers']}
ff, fp = tools['ffmpeg'], tools['ffprobe']
buffer_episodes = job.get('buffer_episodes', 1)
children = set()
child_lock = threading.Lock()


def run(args, *, capture=False, log=None, timeout=None):
    if cancel.is_set():
        raise InterruptedError('video job interrupted')
    with child_lock:
        p = sp.Popen(args, stdin=sp.DEVNULL, stdout=sp.PIPE if capture else log,
                     stderr=log, text=capture, start_new_session=True)
        children.add(p)
        if cancel.is_set():
            os.killpg(p.pid, signal.SIGTERM)
    try:
        value, _ = p.communicate(timeout=timeout)
        if p.returncode:
            if cancel.is_set():
                raise InterruptedError('video job interrupted')
            raise sp.CalledProcessError(p.returncode, args)
        return value if capture else None
    except sp.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)
        p.communicate()
        raise
    finally:
        with child_lock:
            children.discard(p)


def stop(signum, _frame):
    cancel.set()
    # Do not acquire a lock from the signal handler while the main thread may hold it.
    for p in tuple(children):
        try:
            os.killpg(p.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass


for sig in (signal.SIGTERM, signal.SIGINT):
    signal.signal(sig, stop)


def atomic(path, obj):
    fd, name = tempfile.mkstemp(prefix='.write-', dir=path.parent)
    try:
        with os.fdopen(fd, 'w') as out:
            json.dump(obj, out)
        Path(name).replace(path)
    finally:
        Path(name).unlink(missing_ok=True)


def inspect(path, *, count=False):
    more = ['-count_packets'] if count else []
    return json.loads(run([fp, '-v', 'error', *more, '-show_streams', '-show_format',
                           '-show_chapters', '-of', 'json', path], capture=True))


def avc_field_packets(source, stream):
    if stream.get('codec_name')!='h264' or stream.get('field_order') not in ('tt','bb','tb','bt'):
        return False
    probe = [fp,'-v','error','-select_streams',str(stream['index'])]
    # Some Blu-ray AVC titles store each field in its own packet. Decode a
    # short sample to tell these apart from interlaced frames in single packets.
    sample=json.loads(run([*probe,'-read_intervals','%+#240','-count_packets','-count_frames',
                           '-show_entries','stream=nb_read_packets,nb_read_frames',
                           '-of','json',source],capture=True))['streams'][0]
    return int(sample.get('nb_read_packets',0))>int(sample.get('nb_read_frames',0))+1


def rate_count(source, stream, *, field_packets=False):
    rate = Fraction(stream['avg_frame_rate'])
    if rate <= 0:
        raise RuntimeError('source has no usable frame rate')
    probe = [fp,'-v','error','-select_streams',str(stream['index'])]
    counter,field = ('-count_frames','nb_read_frames') if field_packets else ('-count_packets','nb_read_packets')
    if field_packets:
        # Count decoded frames without spending time on the loop filter.
        # BestSource independently verifies the count with its normal decoder.
        probe.extend(['-threads','6','-skip_loop_filter','all'])
    measured=json.loads(run([*probe,counter,'-show_entries','stream='+field,'-of','json',source],
                            capture=True))
    return rate,int(measured['streams'][0][field])


def pick(tracks, rule):
    if rule['mode'] == 'none':
        return []
    if rule['tracks'] is None:
        return list(enumerate(tracks))
    if any(i >= len(tracks) for i in rule['tracks']):
        raise RuntimeError(f'track list does not exist in source: {rule["tracks"]}')
    return [(i, tracks[i]) for i in rule['tracks']]


def version(args):
    first = run([*args, '-version'], capture=True).splitlines()[0].split()
    if len(first) < 3 or first[:2] != ['ffmpeg', 'version']:
        raise RuntimeError('unexpected FFmpeg version output')
    return first[2]


def progress_file(path):
    try:
        with path.open('rb') as f:
            f.seek(max(0, f.seek(0, 2) - 1600))
            return f.read().decode()
    except (OSError, ValueError):
        return ''


def progress_values(data):
    try:
        values = dict(x.split('=', 1) for x in data.splitlines() if '=' in x)
        return int(values.get('frame', 0)), max(0., float(values.get('fps', 0)))
    except ValueError:
        return 0, 0.


def memory(data):
    for row in data.splitlines():
        if row.startswith('MemAvailable:'):
            return int(row.split()[1]) // 1024
    return None


ssh_dir = tempfile.TemporaryDirectory(prefix='xdis-video-ssh-')
ssh_opts = ['ssh', '-S', ssh_dir.name + '/%C', '-o', 'ControlMaster=auto',
            '-o', 'ControlPersist=15', '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes',
            '-o', 'ConnectTimeout=8', '-o', 'ServerAliveInterval=6', '-o', 'ServerAliveCountMax=3']
sync_opts = ['rsync', '--secluded-args', '--timeout=90', '-e', shlex.join(ssh_opts)]
copy_opts = [*sync_opts, '--partial', '--append-verify']


def ssh(w, argv, **opts):
    return run([*ssh_opts, w['host'], shlex.join(map(str, argv))], **opts)


def xs_copy(sources, dest, log=None, *, progress_json=False):
    xs = shutil.which('xs') or shutil.which('xs-rs')
    if xs is None:
        # xq may be started by the systemd user manager before a login shell.
        xs = next((str(p) for p in (Path.home()/'.local/bin/xs',Path.home()/'.local/bin/xs-rs')
                   if p.is_file() and os.access(p,os.X_OK)),None)
    if xs is None:
        raise RuntimeError('NVMe mux transfers require xs-rs (xs)')
    progress_args = ['--progress=json'] if progress_json else []
    run([xs, '-a', '-j4', '--no-fallback', '--no-auto-compress', *progress_args, '-e', shlex.join(ssh_opts),
         '--', *sources, dest], log=log)


def unique_part(path):
    return f'{path}.part-{uuid.uuid4().hex}'


def remote_size(w, path):
    return int(ssh(w,['stat','-c','%s','--',path],capture=True,timeout=20))


def xs_push(source, w, dest, log=None):
    part = unique_part(dest)
    try:
        xs_copy([source], w['host']+':'+part,log)
        if remote_size(w,part)!=source.stat().st_size:
            raise RuntimeError('uploaded file size differs')
        ssh(w,['mv','-T','--',part,dest],timeout=20)
    except Exception:
        try:
            ssh(w,['rm','-f','--',part],timeout=10)
        except (OSError,sp.SubprocessError):
            pass
        raise


def xs_pull(w, source, dest, log=None, *, transfer_progress=None):
    expected = remote_size(w,source)
    part = Path(unique_part(dest))
    try:
        if transfer_progress is None:
            xs_copy([w['host']+':'+source],part,log)
        else:
            progress = dest.with_name('mux-return.progress.jsonl')
            with progress.open('wb') as events:
                transfer_progress(progress,expected)
                xs_copy([w['host']+':'+source],part,events,progress_json=True)
        if part.stat().st_size!=expected:
            raise RuntimeError('returned file size differs')
        part.replace(dest)
    finally:
        part.unlink(missing_ok=True)


REMOTE_INSTALL = """
import errno, os, shutil, sys
src, dst, part, size = sys.argv[1:]
if os.stat(src).st_size!=int(size): raise RuntimeError('source size differs')
try:
    try:
        os.link(src,part)
    except OSError as exc:
        if exc.errno!=errno.EXDEV: raise
        shutil.copyfile(src,part)
    if os.stat(part).st_size!=int(size): raise RuntimeError('copied file size differs')
    os.replace(part,dst)
finally:
    if os.path.exists(part): os.unlink(part)
"""


class Collector:
    """An episode-specific NVMe directory independent of worker cache cleanup."""
    def __init__(self, worker, root, digest, release):
        self.worker = worker
        self.home = ssh(worker,['printenv','HOME'],capture=True,timeout=12).strip()
        if not self.home.startswith('/') or '\n' in self.home:
            raise RuntimeError('invalid remote mux home directory')
        root = self.expand(root)
        self.source_lock = threading.Lock()
        self.worker_cache = posixpath.join(self.home,'.cache','xdis-video',digest,worker['name'])
        self.ocr_python = self.expand(mux.get('remote_ocr_python'))
        self.ocr_bin = self.expand(mux.get('remote_ocr_bin'))
        self.tessdata = self.expand(mux.get('remote_tessdata'))
        ssh(worker,['test','-d',root],timeout=15)
        self.directory = posixpath.join(root,'xdis-video-mux',digest)
        ssh(worker,['mkdir','-p','--',self.directory],timeout=15)
        got = version([*ssh_opts,worker['host'],shlex.join([tools['remote_ffmpeg']])])
        if got!=release:
            raise RuntimeError(f'{worker["name"]}: mux FFmpeg {got} != {release}')
        inventory = ssh(worker,['find',self.directory,'-maxdepth','1','-type','f','-size','+0c',
                                '-name','[0-9][0-9][0-9][0-9][0-9].mkv','-printf','%f\n'],
                        capture=True,timeout=20)
        self.available = set(inventory.splitlines())

    def path(self, name):
        return posixpath.join(self.directory,name)

    def expand(self, path):
        return posixpath.join(self.home,path[2:]) if path and path.startswith('~/') else path

    def put(self, source, name, log=None):
        xs_push(source,self.worker,self.path(name),log)

    def keep(self, source, name, size, log=None):
        dest = self.path(name)
        ssh(self.worker,[tools['python'],'-c',REMOTE_INSTALL,source,dest,unique_part(dest),size],log=log)

    def source(self, local_source, worker_source=None):
        name = local_source.name
        size = local_source.stat().st_size
        with self.source_lock:
            try:
                if remote_size(self.worker,self.path(name))==size:
                    return
            except (ValueError,sp.SubprocessError):
                pass
            existing = worker_source or posixpath.join(self.worker_cache,name)
            try:
                present = remote_size(self.worker,existing)==size
            except (ValueError,sp.SubprocessError):
                present = False
            if present:
                self.keep(existing,name,size)
            else:
                self.put(local_source,name)

    def subtitle(self, source, ordinal, lang, sup, srt, update):
        self.source(source)
        remote_sup = self.path(sup.name)
        update('Extracting PGS',self.worker['name'])
        ssh(self.worker,['nice','-n','8',tools['remote_ffmpeg'],'-nostdin','-v','error','-xerror',
                         '-y','-i',self.path(source.name),'-map',f'0:s:{ordinal}',
                         '-c:s','copy','-f','sup',remote_sup])
        if not self.ocr_python:
            xs_pull(self.worker,remote_sup,sup)
            update('OCR',None)
            local_ocr(lang,sup)
            return
        update('OCR',self.worker['name'])
        self.put(runtime/'ocr.py','ocr.py')
        env = []
        if self.ocr_bin:
            path = ssh(self.worker,['printenv','PATH'],capture=True,timeout=15).strip()
            env.append('PATH='+self.ocr_bin+':'+path)
        if self.tessdata:
            env.append('TESSDATA_PREFIX='+self.tessdata)
        ssh(self.worker,['nice','-n','8','env',*env,self.ocr_python,self.path('ocr.py'),lang,remote_sup])
        xs_pull(self.worker,self.path(srt.name),srt)

    def finish(self, cmd, concat, source, part, update):
        update('Staging mux inputs',worker=self.worker['name'])
        self.source(source)
        mapped = {str(source):self.path(source.name),str(part):self.path(part.name)}
        to_ship = [concat,*[Path(cmd[i+1]) for i,a in enumerate(cmd[:-1])
                          if a=='-i' and Path(cmd[i+1]).suffix=='.srt']]
        for p in to_ship:
            self.put(p,p.name)
            mapped[str(p)] = self.path(p.name)
        progress = self.path('mux.progress')
        ssh(self.worker,['rm','-f','--',progress],timeout=15)
        update('Muxing',worker=self.worker['name'],progress=progress)
        ssh(self.worker,[tools['remote_ffmpeg'],'-nostats','-progress',progress,
                         *(mapped.get(str(a),str(a)) for a in cmd[1:])])
        def show_transfer(progress, size):
            update('Returning mux',worker=self.worker['name'],progress=progress,transfer_bytes=size)

        xs_pull(self.worker,self.path(part.name),part,transfer_progress=show_transfer)

    def cleanup(self):
        ssh(self.worker,['rm','-rf','--',self.directory],timeout=60)


def cfg_for(source, stream, rate, frames, fmt, settings, content_version, remote=False):
    colors = []
    for key, flag in [('color_range','-color_range'), ('color_space','-colorspace'),
                      ('color_primaries','-color_primaries'), ('color_transfer','-color_trc')]:
        value = stream.get(key)
        if value not in (None, 'unknown', 'unspecified', 'reserved'):
            colors += [flag, value]
    vspipe = tools['vspipe']
    if not remote and (launcher := bestsource_launcher()) is not None:
        vspipe = str(launcher)
    return {'source': str(source), 'video_index': stream['index'], 'rate': str(rate),
            'frames': frames, 'field_order': stream.get('field_order','unknown'), 'format': fmt,
            'runtime': tools['qtgmc_runtime'], 'video': settings, 'color_args': colors,
            'ffmpeg_version': content_version, 'ffmpeg': tools['remote_ffmpeg'] if remote else ff,
            'ffprobe': tools['remote_ffprobe'] if remote else fp, 'vspipe': vspipe}


def bestsource_launcher():
    # An optional runtime can pin the decoder libraries used by vspipe on the fleet.
    root = tools['qtgmc_runtime']
    if root and tools['vspipe']=='vspipe':
        launcher = Path(root).expanduser()/'tools'/'vspipe-bestsource'
        if launcher.is_file() and os.access(launcher,os.X_OK):
            return launcher


def index_worker(w, target, log=None):
    if w['host']:
        ssh(w,[tools['python'],posixpath.join(target,'worker.py'),'index'],log=log)
    else:
        run([tools['python'],Path(target)/'worker.py','index'],log=log)


REMOTE_SHARED_INDEX = """
import fcntl, hashlib, os, sys
from pathlib import Path
source, index = map(Path, sys.argv[1:3])
size, mtime_ns = map(int, sys.argv[3:])
with (index.parent/'index.lock').open('a') as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    stat = source.stat()
    if stat.st_size != size:
        raise RuntimeError('staged source size differs')
    if stat.st_mtime_ns != mtime_ns:
        os.utime(source, ns=(stat.st_atime_ns, mtime_ns))
    if index.is_file():
        print(hashlib.sha256(index.read_bytes()).hexdigest())
"""

REMOTE_INSTALL_INDEX = """
import fcntl, hashlib, sys
from pathlib import Path
part, index = map(Path, sys.argv[1:3])
if hashlib.sha256(part.read_bytes()).hexdigest()!=sys.argv[3]:
    raise RuntimeError('transferred index checksum differs')
with (index.parent/'index.lock').open('a') as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    (index.parent/'index.json').unlink(missing_ok=True)
    part.replace(index)
"""


def share_index(w, target, local, source, log):
    indexes = list(Path(local).glob('source-index*.bsindex'))
    if len(indexes)!=1 or not indexes[0].stat().st_size:
        raise RuntimeError('expected one verified BestSource index')
    index = indexes[0]
    if not w['host']:
        target = Path(target)
        dest = target/index.name
        with (target/'index.lock').open('a') as lock:
            fcntl.flock(lock,fcntl.LOCK_EX)
            payload = index.read_bytes()
            if dest.is_file() and dest.read_bytes()==payload:
                return False
            part = Path(unique_part(dest))
            try:
                part.write_bytes(payload)
                (target/'index.json').unlink(missing_ok=True)
                part.replace(dest)
            finally:
                part.unlink(missing_ok=True)
        return True
    dest = posixpath.join(target,index.name)
    remote_source = posixpath.join(target,'source'+source.suffix)
    stat = source.stat()
    current = ssh(w,[tools['python'],'-c',REMOTE_SHARED_INDEX,remote_source,dest,
                     stat.st_size,stat.st_mtime_ns],capture=True,timeout=20)
    checksum = hashlib.sha256(index.read_bytes()).hexdigest()
    if current.strip()==checksum:
        return False
    part = unique_part(dest)
    try:
        if mux is not None:
            xs_push(index,w,part,log)
        else:
            run([*sync_opts,'--',index,w['host']+':'+part],log=log,timeout=40)
        ssh(w,[tools['python'],'-c',REMOTE_INSTALL_INDEX,part,dest,checksum],log=log,timeout=20)
    finally:
        if not cancel.is_set():
            try:
                ssh(w,['rm','-f','--',part],log=log,timeout=10)
            except (OSError,sp.SubprocessError):
                pass
    return True


def index_relay(plan, name):
    return plan.directory/f'index-from-{name}'


def pull_index(w, target, plan, log):
    relay = index_relay(plan,w['name'])
    relay.mkdir(exist_ok=True)
    filename = f'source-index.{plan.stream["index"]}.bsindex'
    remote = posixpath.join(target,filename)
    destination = relay/filename
    destination.unlink(missing_ok=True)
    if mux is not None:
        xs_pull(w,remote,destination,log)
    else:
        run([*sync_opts,'--',w['host']+':'+remote,destination],log=log,timeout=40)


def setup(w, source, stream, rate, frames, fmt, settings, content_version, digest, directory,
          collector=None, *, index=True, frame_script=None):
    if not w['host']:
        target = directory / ('worker-' + w['name'])
        target.mkdir(exist_ok=True)
        atomic(target / 'worker.json', cfg_for(source, stream, rate, frames, fmt, settings, content_version))
        for fname in ('worker.py', 'frames.vpy'):
            (target / fname).write_bytes((runtime / fname).read_bytes())
        if frame_script is not None:
            (target/'frames.vpy').write_text(frame_script)
        if index:
            index_worker(w,target)
        return target
    got = version([*ssh_opts, w['host'], shlex.join([tools['remote_ffmpeg']])])
    if got != content_version:
        raise RuntimeError(f'{w["name"]}: FFmpeg {got} != {content_version}')
    home = ssh(w, ['printenv', 'HOME'], capture=True, timeout=12).strip()
    if not home.startswith('/') or '\n' in home:
        raise RuntimeError('invalid SSH home directory')
    target = posixpath.join(home, '.cache', 'xdis-video', digest, w['name'])
    remote_src = posixpath.join(target, 'source' + source.suffix)
    ssh(w, ['mkdir', '-p', '--', target], timeout=12)
    # The cache key changes with the local source's inode, size and mtime.
    try:
        st = int(ssh(w, ['stat', '-c', '%s', '--', remote_src], capture=True, timeout=12))
    except (ValueError, sp.CalledProcessError):
        st = -1
    if st != source.stat().st_size:
        if collector is not None and collector.worker['name']==w['name']:
            collector.source(source)
            ssh(w,[tools['python'],'-c',REMOTE_INSTALL,collector.path(source.name),remote_src,
                   unique_part(remote_src),source.stat().st_size])
        elif mux is not None:
            xs_push(source,w,remote_src)
        else:
            partial = remote_src + '.partial'
            run([*copy_opts, '--', source, w['host'] + ':' + partial])
            if remote_size(w,partial)!=source.stat().st_size:
                raise RuntimeError('staged source size differs')
            ssh(w, ['mv', '-T', '--', partial, remote_src], timeout=15)
    if collector is not None and collector.worker['name']==w['name']:
        collector.source(source,remote_src)
    ship = directory / ('setup-' + w['name'])
    ship.mkdir(exist_ok=True)
    config = ship / 'worker.json'
    worker_config = cfg_for(remote_src,stream,rate,frames,fmt,settings,content_version,remote=True)
    if bestsource_launcher() is not None:
        root = tools['qtgmc_runtime']
        if root.startswith('~/'):
            root = posixpath.join(home,root[2:])
        launcher = posixpath.join(root,'tools','vspipe-bestsource')
        try:
            ssh(w,['test','-x',launcher],timeout=15)
        except sp.CalledProcessError as exc:
            if exc.returncode!=1:
                raise
        else:
            worker_config['vspipe'] = launcher
    # Keep input timestamps consistent for BestSource builds that check them.
    stat = source.stat()
    ssh(w,['touch','-m','-d',f'@{stat.st_mtime_ns//10**9}.{stat.st_mtime_ns%10**9:09d}',
           '--',remote_src],timeout=15)
    atomic(config,worker_config)
    script = runtime/'frames.vpy'
    if frame_script is not None:
        script = ship/'frames.vpy'
        script.write_text(frame_script)
    scripts = [runtime/'worker.py',script,config]
    if mux is not None:
        xs_copy(scripts,w['host']+':'+target+'/')
    else:
        run([*sync_opts, '--checksum', '--', *scripts, w['host']+':'+target+'/'],timeout=70)
    if index:
        index_worker(w,target)
    return target


SVT_BANNER = re.compile(rb'SVT-AV1 Encoder Lib[ \t]+(v?[0-9][0-9A-Za-z.+_-]*)')


def chunk(w, directory, target, spec, collector=None):
    i = spec[0]
    if collector is None and (directory/f'{i:05d}.mkv').is_file():
        return
    deliver_chunk(w,directory,target,spec,collector)
    log = directory/f'{i:05d}-{w["name"]}.log'
    # A worker may reuse an already verified result after a transfer error. Its
    # previous banner is still in the append-only log for this chunk and worker.
    versions = SVT_BANNER.findall(log.read_bytes())
    if versions:
        atomic(directory/f'{i:05d}.encoder.json',versions[-1].decode('ascii'))


def deliver_chunk(w, directory, target, spec, collector=None):
    i, start, length = spec
    fname = f'{i:05d}.mkv'
    final = directory / fname
    if collector is None and final.is_file():
        return
    with (directory / f'{i:05d}-{w["name"]}.log').open('ab') as log:
        if not w['host']:
            run([tools['python'], target / 'worker.py', 'encode', str(i), str(start), str(length)], log=log)
            encoded = target/'results'/fname
            if collector is not None:
                collector.put(encoded,fname,log)
            else:
                os.link(encoded,final)
        else:
            script = posixpath.join(target, 'worker.py')
            ssh(w, [tools['python'], script, 'encode', str(i), str(start), str(length)], log=log)
            remote = posixpath.join(target, 'results', fname)
            if collector is not None:
                if collector.worker['name']==w['name']:
                    collector.keep(remote,fname,remote_size(w,remote),log)
                else:
                    relay = Path(unique_part(directory/(fname+'.relay')))
                    try:
                        xs_pull(w,remote,relay,log)
                        collector.put(relay,fname,log)
                    finally:
                        relay.unlink(missing_ok=True)
                return
            if mux is not None:
                xs_pull(w,remote,final,log)
                return
            partial = directory / (fname + '.' + w['name'] + '.partial')
            run([*copy_opts, '--', w['host'] + ':' + remote, partial], log=log)
            size = remote_size(w,remote)
            if partial.stat().st_size != size:
                raise RuntimeError('returned chunk size differs')
            partial.replace(final)


def sample(w, paths):
    try:
        if not w['host']:
            return (memory(Path('/proc/meminfo').read_text()),
                    {key: progress_values(progress_file(Path(path))) for key, path in paths.items()})
        cmd = 'cat /proc/meminfo'
        keys = list(paths)
        for i, key in enumerate(keys):
            p = shlex.quote(paths[key])
            cmd += f"; printf '\\n@{i}\\n'; tail -c 1600 {p} 2>/dev/null || :"
        blocks = run([*ssh_opts,w['host'],cmd], capture=True, timeout=5).split('\n@')
        states = {}
        for b in blocks[1:]:
            key, _, txt = b.partition('\n')
            states[keys[int(key)]] = progress_values(txt)
        return memory(blocks[0]), states
    except (OSError, sp.SubprocessError, ValueError, IndexError):
        return None, {}


def read_limits():
    values = {name: w['slots'] for name,w in workers.items()}
    try:
        new = json.loads((state/'slots.json').read_text())
        for name,n in new.items():
            if name in values and type(n) is int and 0 <= n <= 32:
                values[name] = n
    except (OSError, ValueError, AttributeError):
        pass
    return values


def duration(x):
    return {'secs': max(0,int(x)), 'nanos': 0}


def snapshot(src, phase, specs, done, active, limits, mem, frames, prep, started, ahead=None, ahead_frames=None):
    hosts = {}
    for n in workers:
        extra = sum(n == x for x in ahead.activity.values()) if ahead else 0
        hosts[n] = {'active': sum(n == x for x in active.values())+extra, 'limit': limits[n],
                    'available_mib': mem.get(n), 'phase': prep.get(n,'Ready')}
        if extra:
            hosts[n]['lookahead_active'] = extra
            if ahead_frames is not None:
                hosts[n]['lookahead_fps'] = sum(ahead_frames[i][1] for i,h in ahead.activity.items()
                                                if h==n and i in ahead_frames
                                                and 0<ahead_frames[i][0]<ahead.plan.specs[i][2])
    count = sum(specs[i][2] for i in done)
    reported = sum(max(0,min(specs[i][2],frames.get(i,(0,0))[0])) for i in active)
    fps = sum(frames.get(i,(0,0))[1] for i in active if frames.get(i,(0,0))[0] < specs[i][2])
    total = sum(spec[2] for spec in specs)
    status = {'phase': phase, 'episode': src.name, 'frames_encoded': count+reported,
              'frames_verified':count, 'frames_total':total, 'fps':fps, 'workers':hosts}
    log = []
    if ahead and (ahead.activity or ahead.done):
        name = ahead.plan.source.name
        count_active, count_done = len(ahead.activity), len(ahead.done)
        spans = ahead.plan.specs
        verified = sum(spans[i][2] for i in ahead.done)
        progress = ahead_frames or {}
        reported = sum(max(0,min(spans[i][2],progress.get(i,(0,0))[0])) for i in ahead.activity)
        status['lookahead'] = {'episode': name, 'active': count_active, 'verified': count_done,
                               'frames_verified': verified, 'frames_encoded': verified+reported,
                               'frames_total': sum(t for _,_,t in spans),
                               'fps': sum(w.get('lookahead_fps',0.) for w in hosts.values())}
        log.append(f'Lookahead: {name} ({count_active} active, {count_done} verified)')
    atomic(state/'status.json',status)
    video_hosts = [dict(name=n,active=r['active'],tasks=r['limit'],reserved=r['active'],slots=r['limit'])
                   for n,r in hosts.items()]
    chunks = []
    for i,_,n in specs:
        h = done.get(i) or active.get(i)
        present,f = frames.get(i,(0,0))
        p='verified' if i in done else 'encoding' if i in active else 'planned'
        chunks.append(dict(index=i,phase=p,host=h,frames=n if i in done else min(n,present),total=n,
                           fps=f if i in active and f>0 else None))
    view = dict(state=phase,units_total=0,units_settled=0,units_failed=0,pages_done=0,
                bytes_before=0,bytes_after=0,workers=[],units=[],questions=0,
                elapsed=duration(time.monotonic()-started),
                eta=duration((total-count-reported)/fps) if fps>0 and count+reported<total else None,
                selected=None,
                video=dict(name=src.name,frames_total=total,frames_encoded=count+reported,
                           frames_verified=count,fps=fps,hosts=video_hosts,chunks=chunks))
    atomic(live,dict(at_ms=int(time.time()*1000),rev='video',snapshot=view,log=log))


def phase(label, msg=None):
    status=state/'status.json'
    current=json.loads(status.read_text())
    current['phase']=label
    atomic(status,current)
    view=json.loads(live.read_text())
    view['at_ms']=int(time.time()*1000)
    view['snapshot']['state']=label
    if msg:
        view['log'].append(msg)
    atomic(live,view)


def cached_chunks(plan):
    collector = getattr(plan,'collector',None)
    if collector is not None:
        return {i:'cache' for i,_,_ in plan.specs if f'{i:05d}.mkv' in collector.available}
    return {i:'cache' for i,_,_ in plan.specs if (plan.directory/f'{i:05d}.mkv').is_file()}


PREP_RETRY_DELAYS = (5, 15, 30, 60)


@dataclass
class PreparationFailure:
    message: str
    attempts: int
    retry_at: float | None


class EpisodeDispatch:
    """The next episode's queue and in-flight work survive promotion to current."""
    def __init__(self, plan, number, started):
        self.plan, self.number, self.started = plan, number, started
        self.done = cached_chunks(plan)
        self.waiting = deque(spec for spec in plan.specs if spec[0] not in self.done)
        self.targets, self.warmed, self.tasks, self.errors = {}, {}, {}, {}
        self.activity, self.attempts, self.recent = {}, {}, {}
        self.failure = None
        self.reserve = 3500 if plan.settings['deinterlace']=='qtgmc' else 1600
        self.eligible = list(workers)
        if video['schedule']=='files':
            # Files mode prefers one host for each file, rotating among the available hosts.
            rotate = number % len(self.eligible)
            self.eligible = self.eligible[rotate:] + self.eligible[:rotate]
        self.prep = dict.fromkeys(self.eligible, 'Preparing source / index')

    def ready(self, prefetch, limits):
        if not self.waiting or self.failure:
            return
        now = time.monotonic()
        pool = []
        for name in self.eligible:
            if not limits[name]:
                continue
            error = self.errors.get(name)
            if error is None or (error.retry_at is not None and now>=error.retry_at):
                pool.append(name)
        if video['schedule']=='files':
            pool = pool[:1]
        for n in pool:
            if n not in self.targets and n not in self.warmed.values():
                retry = n in self.errors
                if retry:
                    self.prep[n] = 'Retrying source / index'
                self.warmed[prefetch.worker(self.number,n,retry=retry)] = n

    def reap(self):
        for f,n in list(self.warmed.items()):
            if not f.done():
                continue
            del self.warmed[f]
            try:
                target = f.result()
                if target is None:
                    if self.waiting:
                        raise RuntimeError('cached episode no longer has all its chunks')
                    continue
                self.errors.pop(n,None)
                self.targets[n] = target
                self.prep[n] = 'Ready'
            except Exception as exc:
                previous = self.errors.get(n)
                attempts = previous.attempts+1 if previous else 1
                delay = PREP_RETRY_DELAYS[min(attempts-1,len(PREP_RETRY_DELAYS)-1)]
                retry_at = time.monotonic()+delay if workers[n]['host'] else None
                self.errors[n] = PreparationFailure(str(exc),attempts,retry_at)
                self.prep[n] = 'Unavailable'
                print(f'{n}: preparation failed for {self.plan.source.name}: {exc}',flush=True)
        # A remote host can keep trying while other hosts make progress. An
        # episode with no usable workers still fails after a bounded retry window.
        if self.waiting and not self.warmed and all(
            (error:=self.errors.get(n)) is not None and
            (error.retry_at is None or error.attempts>len(PREP_RETRY_DELAYS))
            for n in self.eligible
        ):
            errors={n:error.message for n,error in self.errors.items()}
            self.failure = RuntimeError(f'no workers ready for {self.plan.source.name}: {errors}')
        for f,(n,spec) in list(self.tasks.items()):
            if not f.done():
                continue
            del self.tasks[f]
            i = spec[0]
            self.activity.pop(i)
            self.recent.pop(i)
            try:
                f.result()
                self.done[i] = n
                print(f'{n}: verified chunk {i+1}/{len(self.plan.specs)} ({self.plan.source.name})',flush=True)
            except Exception as exc:
                self.attempts[i] = self.attempts.get(i,0)+1
                print(f'{n}: chunk {i+1} failed ({self.plan.source.name}): {exc}',flush=True)
                if self.attempts[i]>=3:
                    self.failure = exc
                else:
                    self.waiting.append(spec)

    def launch(self, jobs, limits, mem, fleet):
        if self.failure:
            return
        now = time.monotonic()
        for n,target in self.targets.items():
            busy = sum(q.activity_count(n) for q in fleet)
            # New child processes take time to appear in MemAvailable. Charge
            # reservations from both episodes against one host's memory budget.
            held = sum(q.reserve for q in fleet for host, at in q.recent.values()
                       if host==n and now-at<6)
            headroom = workers[n]['min_free_mib'] or 2048
            while self.waiting and busy < limits[n]:
                if mem.get(n) is None or mem[n] < headroom+self.reserve+held:
                    self.prep[n] = 'Waiting for memory'
                    break
                self.prep[n] = 'Ready'
                spec = self.waiting.popleft()
                self.activity[spec[0]] = n
                self.recent[spec[0]] = (n,now)
                collector = getattr(self.plan,'collector',None)
                args = (workers[n],self.plan.directory,target,spec)
                f = jobs.submit(chunk,*args,collector) if collector else jobs.submit(chunk,*args)
                self.tasks[f] = (n,spec)
                busy += 1
                held += self.reserve

    def activity_count(self, name):
        return sum(name==host for host in self.activity.values())

    def progress_paths(self, name):
        return {(self.number,i):posixpath.join(self.targets[name],'results',f'{i:05d}.progress')
                for i,n in self.activity.items() if n==name}

    def snapshot(self, label, limits, mem, frames, ahead=None, ahead_frames=None):
        prep = self.prep.copy()
        if ahead and not self.waiting:
            for n in ahead.eligible:
                if ahead.waiting and self.activity_count(n)+ahead.activity_count(n)<limits[n]:
                    prep[n] = ahead.prep[n]
        snapshot(self.plan.source,label,self.plan.specs,self.done,self.activity,
                 limits,mem,frames,prep,self.started,ahead,ahead_frames)


def dispatch(current, prefetch, jobs, stats):
    ahead = None
    limits, mem, ahead_reports = read_limits(), {}, {}
    last_poll = last_log = 0.
    while True:
        if cancel.is_set():
            raise InterruptedError('video job interrupted')
        current.reap()
        if current.failure:
            raise current.failure
        if ahead:
            ahead.reap()
        if not (current.waiting or current.tasks):
            break
        if not current.waiting and ahead is None and buffer_episodes>1 and video['schedule']=='chunks':
            plan = prefetch.plans.get(current.number+1)
            if plan and plan.done() and plan.exception() is None and plan.result() is not None:
                ahead = EpisodeDispatch(plan.result(),current.number+1,time.monotonic())
        fleet = (current,ahead) if ahead else (current,)
        now = time.monotonic()
        if now-last_poll>=1.5:
            limits = read_limits()
            samples = {}
            for n in workers:
                if any(n in q.targets for q in fleet):
                    paths = {}
                    for q in fleet:
                        paths.update(q.progress_paths(n))
                    samples[n] = stats.submit(sample,workers[n],paths)
            reports, ahead_reports = {}, {}
            for n,f in samples.items():
                mem[n], data = f.result()
                reports.update({i:value for (episode,i),value in data.items() if episode==current.number})
                if ahead:
                    ahead_reports.update({i:value for (episode,i),value in data.items() if episode==ahead.number})
            current.snapshot('Encoding' if current.activity else 'Waiting for a worker',
                             limits,mem,reports,ahead,ahead_reports)
            last_poll = now
        if now-last_log>=12:
            print(f'{current.plan.source.name}: {len(current.done)}/{len(current.plan.specs)} chunks verified; '+
                  ', '.join(f'{n} {sum(q.activity_count(n) for q in fleet)}/{limits[n]}'
                            for n in current.eligible),flush=True)
            last_log = now
        current.ready(prefetch,limits)
        current.launch(jobs,limits,mem,fleet)
        # A retried chunk on the current episode takes priority again. Running
        # lookahead chunks are never preempted.
        if ahead and not current.waiting:
            ahead.ready(prefetch,limits)
            ahead.launch(jobs,limits,mem,fleet)
        pending = [f for q in fleet for f in (*q.tasks,*q.warmed)]
        if pending:
            wait(pending,timeout=.4,return_when=FIRST_COMPLETED)
        else:
            cancel.wait(.4)
    current.snapshot('Muxing',limits,mem,{},ahead,ahead_reports)
    return ahead


def local_ocr(lang, sup):
    cmd = [tools['ocr_python'],runtime/'ocr.py',lang,sup]
    if tools['tessdata']:
        cmd = ['env','TESSDATA_PREFIX='+tools['tessdata'],*cmd]
    run(cmd)


TEXT_SUBS = {'subrip','ass','ssa','webvtt','mov_text','text'}


def prepare_subtitles(plan):
    if plan is None or subtitles['mode']!='tesseract':
        return {}
    tracks = [s for s in plan.traits['streams'] if s['codec_type']=='subtitle']
    selected = [(n,s) for n,s in pick(tracks,subtitles) if s['codec_name'] not in TEXT_SUBS]
    if not selected:
        return {}
    tracks_to_prepare = {}
    for n,s in selected:
        if s['codec_name']!='hdmv_pgs_subtitle':
            raise RuntimeError(f'no Tesseract extractor for {s["codec_name"]}, subtitle {n}')
        lang=s.get('tags',{}).get('language')
        if not lang or lang=='und' or not re.fullmatch('[A-Za-z]{2,3}',lang):
            raise RuntimeError(f'subtitle {n} needs a language tag for Tesseract')
        code=run([tools['ocr_python'],runtime/'ocr.py','--language',lang],capture=True).strip()
        if not re.fullmatch('[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8})?',code):
            raise RuntimeError(f'invalid OCR language name {code!r}')
        tracks_to_prepare[n]=(lang,plan.directory/f'subtitle-{n}.{code}.sup')
    srt_files={n:p.with_suffix('.srt') for n,(_,p) in tracks_to_prepare.items()}
    identity=hashlib.sha256(json.dumps(
        [subtitles,tools['ocr_python'],tools['tessdata'],(mux or {}).get('worker'),
         (mux or {}).get('remote_ocr_python'),(mux or {}).get('remote_ocr_bin'),
         (mux or {}).get('remote_tessdata'),[(n,lang,p.name) for n,(lang,p) in tracks_to_prepare.items()]],
        sort_keys=True).encode()+(runtime/'ocr.py').read_bytes()).hexdigest()
    ready=plan.directory/'subtitles-ready.json'
    def sizes():
        return {str(n):p.stat().st_size for n,p in srt_files.items()}
    try:
        current=sizes()
        if json.loads(ready.read_text())==[identity,current] and all(current.values()):
            return srt_files
    except (OSError,ValueError):
        pass
    progress=state/'subtitle-progress'
    progress.mkdir(exist_ok=True)
    status=progress/(plan.digest+'.json')
    try:
        for n,(lang,sup) in tracks_to_prepare.items():
            def update(label,worker):
                atomic(status,dict(episode=plan.source.name,track=n+1,phase=label,worker=worker))
                print(f'{plan.source.name}: {label} for subtitle {n+1} on {worker or "coordinator"}',flush=True)
            srt=srt_files[n]
            if plan.collector:
                plan.collector.subtitle(plan.media_source,n,lang,sup,srt,update)
            else:
                update('Extracting PGS',None)
                run([ff,'-nostdin','-v','error','-xerror','-y','-i',plan.media_source,'-map',f'0:s:{n}',
                     '-c:s','copy','-f','sup',sup])
                update('OCR',None)
                local_ocr(lang,sup)
            if not srt.is_file() or not srt.stat().st_size:
                raise RuntimeError(f'OCR did not produce text for subtitle {n}')
        atomic(ready,[identity,sizes()])
        return srt_files
    finally:
        status.unlink(missing_ok=True)


def stream_args(source, traits, concat, prepared):
    audios=pick([s for s in traits['streams'] if s['codec_type']=='audio'],audio)
    subs=pick([s for s in traits['streams'] if s['codec_type']=='subtitle'],subtitles)
    cmd=[ff,'-nostdin','-hide_banner','-v','error','-xerror','-y','-f','concat','-safe','1',
         '-i',concat,'-i',source]
    mapping=['-map','0:v:0']
    other=['-map_metadata','1','-map_chapters','1','-c:v','copy']
    for i,(ordinal,s) in enumerate(audios):
        mapping+=['-map',f'1:a:{ordinal}']
        other+=['-c:a:'+str(i),'copy' if audio['mode']=='copy' else 'libopus']
        if audio['mode']=='opus':
            channels=s.get('channels',1)
            k=audio['mono_kbps' if channels==1 else 'stereo_kbps' if channels==2 else 'surround_kbps']
            other+=['-b:a:'+str(i),f'{k}k','-vbr:a:'+str(i),'on','-compression_level:a:'+str(i),'10']
            if channels>2:
                other+=['-mapping_family:a:'+str(i),'1']
            if s.get('channel_layout') in ('5.1(side)','5.1'):
                # The DTS layout may switch near a disc boundary. Preserve all six
                # surround channels and accept stereo tails with quiet extra channels.
                other+=['-filter:a:'+str(i),'aresample=out_chlayout=5.1']
    extra=2
    for i,(ordinal,s) in enumerate(subs):
        if subtitles['mode']=='copy' or s['codec_name'] in TEXT_SUBS:
            mapping+=['-map',f'1:s:{ordinal}']
            other+=['-c:s:'+str(i),'copy']
            continue
        lang=s['tags']['language']
        cmd+=['-i',prepared[ordinal]]
        mapping+=['-map',f'{extra}:s:0']
        other+=['-c:s:'+str(i),'srt','-metadata:s:s:'+str(i),'language='+lang]
        title=s.get('tags',{}).get('title') or lang
        other+=['-metadata:s:s:'+str(i),'title='+title+' (Tesseract OCR)']
        flags='+'.join(k for k in ('forced','default','hearing_impaired') if s.get('disposition',{}).get(k))
        other+=['-disposition:s:'+str(i),flags or '0']
        extra+=1
    return cmd+mapping+other, len(audios), len(subs)


@dataclass
class Episode:
    source: Path
    final: Path
    fingerprint: object
    traits: dict
    stream: dict
    rate: Fraction
    frames: int
    fmt: str
    settings: dict
    release: str
    digest: str
    directory: Path
    receipt: Path
    recipe_id: str
    specs: list
    media_source: Path
    collector: Collector | None = None
    frame_script: str | None = None

    def stage(self, name, *, index=True):
        return setup(workers[name],self.media_source,self.stream,self.rate,self.frames,
                     self.fmt,self.settings,self.release,self.digest,self.directory,self.collector,
                     index=index,frame_script=self.frame_script)


def file_identity(st):
    return st.st_dev,st.st_ino,st.st_size,st.st_mtime_ns


def copy_checked(source, dest, size):
    with source.open('rb') as src,dest.open('xb') as dst:
        while block:=src.read(4*1024*1024):
            if cancel.is_set():
                raise InterruptedError('video job interrupted')
            dst.write(block)
        dst.flush()
        os.fsync(dst.fileno())
    if dest.stat().st_size!=size:
        raise RuntimeError('file copy size differs')


def stage_local_source(source, fingerprint, dest):
    if dest.is_file():
        staged = dest.stat()
        if (staged.st_size,staged.st_mtime_ns)==(fingerprint.st_size,fingerprint.st_mtime_ns):
            return
    part = Path(unique_part(dest))
    try:
        copy_checked(source,part,fingerprint.st_size)
        shutil.copystat(source,part)
        if file_identity(source.stat())!=file_identity(fingerprint):
            raise RuntimeError('source changed during NVMe staging')
        part.replace(dest)
    finally:
        part.unlink(missing_ok=True)


def reuse_legacy_chunks(metadata, directory, specs, collector):
    """A placement change need not discard already verified coordinator chunks."""
    for i,_,_ in specs:
        name = f'{i:05d}.mkv'
        dest = directory/name
        if collector is not None:
            if name in collector.available:
                continue
            found = next((p/name for p in (directory,metadata) if (p/name).is_file()),None)
            if found is not None:
                collector.put(found,name)
                collector.available.add(name)
        elif not dest.exists() and (metadata/name).is_file():
            part = Path(unique_part(dest))
            try:
                copy_checked(metadata/name,part,(metadata/name).stat().st_size)
                part.replace(dest)
            finally:
                part.unlink(missing_ok=True)


def indexed_shape(directory, source, fingerprint, stream, fmt, settings, release, deint):
    """Reuse the verified local frame count for the same source identity and worker config."""
    rate = Fraction(stream['avg_frame_rate']) * (2 if deint else 1)
    if rate<=0:
        return None
    for path in directory.glob('worker-*/index.json'):
        try:
            size, mtime, cfg = json.loads(path.read_text())['identity']
            frames = cfg['frames']
            if (size,mtime)!=(fingerprint.st_size,fingerprint.st_mtime_ns) or type(frames) is not int or frames<=0:
                continue
            if cfg==cfg_for(source,stream,rate,frames,fmt,settings,release):
                return rate,frames
        except (OSError,ValueError,TypeError,KeyError):
            continue
    return None


def already_published(final, legacy, receipt):
    def verified(path):
        if path.is_symlink() or not path.is_file() or not receipt.is_file():
            return False
        saved = json.loads(receipt.read_text())
        return (isinstance(saved,list) and len(saved)==2 and isinstance(saved[0],str)
                and saved[0] in receipt_ids and saved[1]==path.stat().st_size)

    if not final.exists() and not final.is_symlink():
        if legacy==final or not verified(legacy):
            return False
        try:
            os.link(legacy,final)
        except FileExistsError:
            if not final.samefile(legacy):
                raise
    if not verified(final):
        raise RuntimeError(f'will not replace {final}')
    if legacy!=final and legacy.exists() and final.samefile(legacy):
        legacy.unlink(missing_ok=True)
    print(f'Already published: {final}',flush=True)
    return True


def plan_episode(source):
    legacy=outdir/(source.stem+'.av1.mkv')
    final=outdir/output_names.get(source.name,legacy.name)
    fingerprint=source.stat()
    traits=inspect(source)
    streams=[s for s in traits['streams'] if s['codec_type']=='video' and not s['disposition']['attached_pic']]
    if len(streams)!=1:
        raise RuntimeError('expected exactly one motion video stream')
    stream=streams[0]
    order=stream.get('field_order')
    settings=video.copy()
    if settings['deinterlace']=='auto':
        settings['deinterlace']='qtgmc' if order in ('tt','bb','tb','bt') else 'none'
    deint=settings['deinterlace']=='qtgmc'
    if deint and order not in ('tt','bb','tb','bt'):
        raise RuntimeError('QTGMC needs a known interlaced field order')
    if settings['deinterlace']=='none' and order not in ('progressive',None,'unknown'):
        raise RuntimeError('interlaced flag requires video.deinterlace = "qtgmc" or "weave"')
    if stream.get('color_transfer') in ('smpte2084','arib-std-b67'):
        raise RuntimeError('use xdis av1 for HDR; this recipe backend is SDR only')
    fmt='yuv420p10le' if deint else stream.get('pix_fmt')
    if fmt not in ('yuv420p','yuv420p10le'):
        raise RuntimeError('expected 8- or 10-bit 4:2:0 video')
    if abs(float(stream.get('start_time','0'))) > .005:
        raise RuntimeError('video recipes require a zero-start timeline')
    release=version([ff])
    field_packets=deint and avc_field_packets(source,stream)
    script=(runtime/'frames.vpy').read_text()
    if field_packets:
        # BestSource's inferred frame rate can follow the field timestamps
        # here. Reattach the stream rate to the decoded frames before bobbing.
        nominal=Fraction(stream['avg_frame_rate'])
        script=script.replace("if filter_mode == 'qtgmc':",
                              f'clip = vs.core.std.AssumeFPS(clip, fpsnum={nominal.numerator}, '
                              f'fpsden={nominal.denominator})\n'+"if filter_mode == 'qtgmc':")
    identity=json.dumps([str(source),str(outdir),fingerprint.st_size,fingerprint.st_mtime_ns,
                          fingerprint.st_ino, settings,tools['qtgmc_runtime'],release],sort_keys=True)
    digest=hashlib.sha256((identity+script+
                           (runtime/'worker.py').read_text()).encode()).hexdigest()[:32]
    metadata=state/digest
    metadata.mkdir(exist_ok=True)
    receipt=metadata/'published.json'
    if already_published(final,legacy,receipt):
        return
    directory,media_source,collector=metadata,source,None
    if mux is not None:
        directory=Path(mux['scratch'])/'xdis-video'/digest
        directory.mkdir(parents=True,exist_ok=True)
        media_source=directory/('source'+source.suffix)
        print(f'{source.name}: staging source on local NVMe scratch {directory}',flush=True)
        stage_local_source(source,fingerprint,media_source)
        if name:=mux.get('worker'):
            collector=Collector(workers[name],mux.get('remote_scratch') or '~/.cache',digest,release)
            print(f'{source.name}: collecting verified chunks on {name}: {collector.directory}',flush=True)
        else:
            print(f'{source.name}: collecting verified chunks on local scratch',flush=True)
    indexed=indexed_shape(directory,media_source,media_source.stat() if mux else fingerprint,stream,
                          fmt,settings,release,deint)
    if indexed is None and mux is not None:
        indexed=indexed_shape(metadata,source,fingerprint,stream,fmt,settings,release,deint)
    if indexed is None:
        rate,frames=rate_count(media_source,stream,field_packets=field_packets)
        if deint:
            frames,rate=2*frames,2*rate
    else:
        rate,frames=indexed
    step=frames if video['schedule']=='files' else max(1, round(rate*video['chunk_seconds']))
    specs=[(i,start,min(step,frames-start)) for i,start in enumerate(range(0,frames,step))]
    if mux is not None:
        reuse_legacy_chunks(metadata,directory,specs,collector)
    return Episode(source,final,fingerprint,traits,stream,rate,frames,fmt,settings,
                   release,digest,directory,receipt,recipe_id,specs,media_source,collector,
                   script if field_packets else None)


class Prefetch:
    """Stage sources, build indexes and validate copies in separate lanes."""
    def __init__(self, stack, episodes):
        self.episodes=episodes
        self.planner=stack.enter_context(ThreadPoolExecutor(max_workers=1))
        self.subtitle_pool=stack.enter_context(ThreadPoolExecutor(max_workers=1))
        self.transfers={n:stack.enter_context(ThreadPoolExecutor(max_workers=1)) for n in workers}
        self.builders={n:stack.enter_context(ThreadPoolExecutor(max_workers=1)) for n in workers}
        self.pools={n:stack.enter_context(ThreadPoolExecutor(max_workers=1)) for n in workers}
        self.plans={}
        self.staged={}
        self.prepared={}
        indexing=job.get('index') or {}
        local=next((n for n,w in workers.items() if not w['host']),None)
        self.indexers=indexing.get('workers') or [indexing.get('worker') or (mux or {}).get('worker') or local]
        self.index_overrides=indexing.get('overrides',{})
        self.progress=state/'prep-progress'
        self.progress.mkdir(exist_ok=True)

    def fill(self, first):
        for i in range(first,min(len(self.episodes),first+buffer_episodes)):
            if i not in self.plans:
                self.plans[i]=self.planner.submit(plan_episode,self.episodes[i])
                self.prepared[i]=self.subtitle_pool.submit(
                    lambda future=self.plans[i]:prepare_subtitles(future.result()))
            if buffer_episodes>1 and video['schedule']=='chunks':
                for name,slots in read_limits().items():
                    if slots:
                        self.worker(i,name)

    def worker(self, i, name, *, retry=False):
        key=(i,name)
        previous=self.staged.get(key)
        if retry and previous and previous.done() and (previous.cancelled() or previous.exception() is not None):
            del self.staged[key]
        if key not in self.staged:
            plan_future=self.plans[i]
            primary = self.index_overrides.get(self.episodes[i].name,self.indexers[i%len(self.indexers)])
            shared = self.worker(i,primary) if primary is not None and primary!=name else None
            def stage():
                plan=plan_future.result()
                # A resumed episode whose chunks all survived only needs muxing.
                # Do not queue a large source transfer ahead of the next episode.
                if plan is None or len(cached_chunks(plan))==len(plan.specs):
                    return None
                print(f'{name}: staging {plan.source.name}',flush=True)
                status=self.progress/(name+'-source.json')
                atomic(status,dict(episode=plan.source.name,phase='Staging source'))
                try:
                    return plan.stage(name,index=False)
                finally:
                    status.unlink(missing_ok=True)
            source_ready=self.transfers[name].submit(stage)
            def index():
                target=source_ready.result()
                if target is None:
                    return None
                plan=plan_future.result()
                suffix='-index-build.json' if shared is None else '-index.json'
                status=self.progress/(name+suffix)
                progress=plan.directory/f'index-{name}.log'
                def update(phase):
                    atomic(status,dict(episode=plan.source.name,phase=phase,log=str(progress)))
                with progress.open('wb') as log:
                    try:
                        if shared is not None:
                            try:
                                update(f'Waiting for {primary.capitalize()} index')
                                origin=shared.result()
                                if origin is not None:
                                    cache=index_relay(plan,primary) if workers[primary]['host'] else origin
                                    update(f'Copying {primary.capitalize()} index')
                                    if share_index(workers[name],target,cache,plan.media_source,log):
                                        print(f'{name}: copied {primary} index for {plan.source.name}',
                                              flush=True)
                            except Exception as exc:
                                if cancel.is_set():
                                    raise
                                print(f'{name}: shared index unavailable for {plan.source.name}: {exc}',
                                      file=sys.stderr,flush=True)
                        update('Indexing')
                        index_worker(workers[name],target,log)
                        if name==primary and workers[name]['host'] and len(workers)>1:
                            try:
                                pull_index(workers[name],target,plan,log)
                            except Exception as exc:
                                if cancel.is_set():
                                    raise
                                print(f'{name}: could not return index for {plan.source.name}: {exc}',
                                      file=sys.stderr,flush=True)
                    except Exception:
                        update('Index failed')
                        raise
                update('Indexed')
                print(f'{name}: staged and indexed {plan.source.name}',flush=True)
                return target
            # Waiting for a copy of an older episode cannot delay building the
            # next episode's index on the same host.
            pool=self.builders[name] if shared is None else self.pools[name]
            self.staged[key]=pool.submit(index)
        return self.staged[key]

    def release(self, i):
        # A host deletes the completed episode before it stages anything beyond
        # the current lookahead. Verified spans already live on their collector.
        for name,w in workers.items():
            future=self.staged.pop((i,name),None)
            if future is not None and w['host']:
                def clean(future=future,w=w,name=name):
                    try:
                        target=future.result()
                        if target:
                            ssh(w,['rm','-rf','--',target],timeout=45)
                    except Exception as exc:
                        print(f'{name}: cache cleanup deferred: {exc}',file=sys.stderr,flush=True)
                self.pools[name].submit(clean)
        self.plans.pop(i,None)
        self.prepared.pop(i,None)


def publish_verified(part, final, receipt, recipe_id):
    size = part.stat().st_size
    publish_from = part
    if part.stat().st_dev!=final.parent.stat().st_dev:
        publish_from = Path(unique_part(final))
    try:
        if publish_from!=part:
            copy_checked(part,publish_from,size)
        if cancel.is_set():
            raise InterruptedError('video job interrupted')
        atomic(receipt,[recipe_id,size])
        os.link(publish_from,final)
    finally:
        if publish_from!=part:
            publish_from.unlink(missing_ok=True)


def encode_settings(plan):
    settings = dict(encoder='SVT-AV1', **{
        key: plan.settings[key] for key in ('crf','preset','deinterlace','lp')})
    seen = set()
    incomplete = False
    for i,_,_ in plan.specs:
        stem = f'{i:05d}'
        record = plan.directory/(stem+'.encoder.json')
        if record.is_file():
            seen.add(json.loads(record.read_text()))
            continue
        # Older versions of the coordinator kept banners but no per-success
        # receipt. For imported chunks, only claim a build if those logs agree.
        versions = {v.decode('ascii') for folder in {plan.directory,plan.receipt.parent}
                    for log in folder.glob(stem+'-*.log')
                    for v in SVT_BANNER.findall(log.read_bytes())}
        seen.update(versions)
        incomplete |= len(versions)!=1
    if len(seen)==1 and not incomplete:
        settings['svt_av1_version'] = next(iter(seen))
    elif seen or incomplete:
        settings['svt_av1_versions'] = sorted(seen)
        settings['svt_av1_version_incomplete'] = incomplete
    return settings


def finish_episode(plan, started, report, subtitle_future):
    status = state/'mux-progress.json'
    def update(label,worker=None,progress=None,transfer_bytes=None):
        if mux is not None:
            data = dict(episode=plan.source.name,phase=label,worker=worker,
                        progress=str(progress) if progress else None,frames=plan.frames)
            if transfer_bytes is not None:
                data.update(transfer='xsync',transfer_bytes=transfer_bytes)
            atomic(status,data)
    try:
        if not subtitle_future.done():
            update('Waiting for prepared subtitles')
        finish_and_publish(plan,started,report,update,subtitle_future.result())
    finally:
        if mux is not None:
            status.unlink(missing_ok=True)


def finish_and_publish(plan, started, report, update, prepared):
    source,final,fingerprint,traits,rate,frames,directory,receipt,recipe_id,specs=(
        plan.source,plan.final,plan.fingerprint,plan.traits,plan.rate,plan.frames,
        plan.directory,plan.receipt,plan.recipe_id,plan.specs)
    concat=directory/'encoded.ffconcat'
    concat.write_text('ffconcat version 1.0\n'+''.join(
        f"file '{i:05d}.mkv'\nduration {float(count/rate):.9f}\n" for i,_,count in specs))
    print(f'{source.name}: finishing audio, subtitles and mux',flush=True)
    cmd, na, ns=stream_args(plan.media_source,traits,concat,prepared)
    part=directory/'assembled.mkv'
    cmd+=['-metadata:s:v:0','XDIS_ENCODE_SETTINGS='+json.dumps(encode_settings(plan),sort_keys=True),
          '-avoid_negative_ts','disabled',part]
    if plan.collector:
        print(f'{source.name}: muxing on {plan.collector.worker["name"]}',flush=True)
        plan.collector.finish(cmd,concat,plan.media_source,part,update)
    else:
        if mux is not None:
            progress = directory/'mux.progress'
            progress.unlink(missing_ok=True)
            cmd[1:1]=['-nostats','-progress',progress]
            update('Muxing',progress=progress)
        run(cmd)
    update('Verifying mux')
    if report:
        phase('Verifying mux')
    result=inspect(part,count=True)
    out=result['streams']
    if (out[0]['codec_name']!='av1' or int(out[0]['nb_read_packets'])!=frames
        or abs(Fraction(out[0]['avg_frame_rate'])-rate)>.001
        or sum(s['codec_type']=='audio' for s in out)!=na
        or sum(s['codec_type']=='subtitle' for s in out)!=ns):
        raise RuntimeError('mux verification failed')
    def chapters(j):
        return [(Fraction(c['time_base'])*c['start'],Fraction(c['time_base'])*c['end'])
                for c in j.get('chapters',[])]
    if chapters(traits)!=chapters(result):
        raise RuntimeError('source and output chapter times differ')
    if file_identity(source.stat())!=file_identity(fingerprint):
        raise RuntimeError('source changed during encoding')
    update('Publishing verified mux')
    publish_verified(part,final,receipt,recipe_id)
    part.unlink()
    if report:
        snapshot(source,'Published',specs,{i:'verified' for i,_,_ in specs},{},read_limits(),{}, {},{},started)
    print(final,flush=True)
    # All scratch is kept on mux failure so a restart does not re-encode.
    if plan.collector:
        try:
            plan.collector.cleanup()
        except (OSError,sp.SubprocessError) as exc:
            print(f'published; remote mux cleanup deferred: {exc}',file=sys.stderr)
    for folder in {directory,receipt.parent}:
        for path in folder.iterdir():
            if path == receipt:
                continue
            try:
                if path.is_dir() and not path.is_symlink():
                    shutil.rmtree(path)
                else:
                    path.unlink()
            except OSError as exc:
                print(f'published; could not remove {path}: {exc}',file=sys.stderr)


def main():
    atomic(state/'workers.json',{name:w['slots'] for name,w in workers.items()})
    episodes=list(map(Path,job['input']))
    if '--first-episode-only' in sys.argv[3:]:
        episodes=episodes[:1]
    with ExitStack() as stack:
        queue=Prefetch(stack,episodes)
        jobs=stack.enter_context(ThreadPoolExecutor(max_workers=max(2,len(workers)*32)))
        stats=stack.enter_context(ThreadPoolExecutor(max_workers=len(workers)))
        muxer=stack.enter_context(ThreadPoolExecutor(max_workers=1))
        pending=promoted=None
        try:
            queue.fill(0)
            for i,source in enumerate(episodes):
                if cancel.is_set():
                    raise InterruptedError('video job interrupted')
                if pending and pending.done():
                    pending.result()
                    pending=None
                if promoted is not None:
                    current=promoted
                else:
                    started=time.monotonic()
                    snapshot(source,'Reading source',[],{},{},read_limits(),{},{},
                             dict.fromkeys(workers,'Waiting for source'),started)
                    plan=queue.plans[i].result()
                    if plan is None:
                        phase('Already published')
                        queue.release(i)
                        queue.fill(i+1)
                        continue
                    current=EpisodeDispatch(plan,i,started)
                promoted=dispatch(current,queue,jobs,stats)
                prepared=queue.prepared[i]
                queue.release(i)
                queue.fill(i+1)
                if pending:
                    pending.result()
                # Buffered runs hand off the next episode to idle encoders
                # while the coordinator handles audio and OCR for this one.
                report=buffer_episodes==1 or i==len(episodes)-1
                pending=muxer.submit(finish_episode,current.plan,current.started,report,prepared)
                if report:
                    pending.result()
                    pending=None
            if pending:
                pending.result()
        except BaseException as exc:
            stop(None,None)
            try:
                phase('Interrupted' if isinstance(exc,(InterruptedError,KeyboardInterrupt)) else 'Failed', str(exc))
            except (OSError, ValueError, KeyError):
                pass
            raise
    return 0

if __name__=='__main__':
    try:
        sys.exit(main())
    except (InterruptedError,KeyboardInterrupt):
        sys.exit(130)
    except Exception as e:
        print(f'xdis video: {e}',file=sys.stderr)
        sys.exit(1)
    finally:
        for w in workers.values():
            if w['host']:
                sp.run([*ssh_opts,'-O','exit',w['host']],stdout=sp.DEVNULL,stderr=sp.DEVNULL,timeout=5)
        ssh_dir.cleanup()
