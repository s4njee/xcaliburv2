"""Exercise the real dispatcher with fake indexing and controllable encode tasks."""
from collections import Counter
from concurrent.futures import Future, ThreadPoolExecutor
from contextlib import ExitStack
import importlib.util
import json
from fractions import Fraction
from pathlib import Path
import sys
import tempfile
import threading
import time
from types import SimpleNamespace


def load(path, root):
    recipe = root / 'recipe.json'
    recipe.write_text(json.dumps(dict(
        output=str(root), tools=dict(python='python3', ffmpeg='unused', ffprobe='unused'),
        video=dict(schedule='chunks'), audio={}, subtitles={'mode':'none'}, buffer_episodes=2,
        workers=[dict(name='apollo', host=None, slots=2, min_free_mib=4500)])))
    spec = importlib.util.spec_from_file_location('runner', path)
    runner = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = runner
    sys.argv = [str(path), str(recipe), str(root)]
    spec.loader.exec_module(runner)
    runner.index_worker = lambda worker,target,log=None: None
    return runner


def make_plan(root, name, chunks, stage):
    directory = root / name
    directory.mkdir()
    return SimpleNamespace(source=root / (name + '.mkv'), directory=directory,
                           settings={'deinterlace': 'qtgmc'},
                           specs=[(i,40*i,40) for i in range(chunks)],
                           stage=lambda worker,*,index=True: stage(worker))


def handoff(runner, root):
    first_started, slow_started, indexed, replay_started = (threading.Event() for _ in range(4))
    release_fast, release_slow, release_replay = (threading.Event() for _ in range(3))
    active, starts = set(), Counter()
    maximum = 0
    lock = threading.Lock()

    def stage(name):
        indexed.set()
        return root / 'next'

    first = make_plan(root, 'first', 2, lambda name: root / 'first')
    second = make_plan(root, 'next', 2, stage)
    plans = {p.source: p for p in (first,second)}
    runner.plan_episode = plans.__getitem__
    runner.sample = lambda worker, paths: (64000, {key: (10, 1.0) for key in paths})
    prepared=threading.Event()
    original_prep=runner.prepare_subtitles
    def prepare(plan):
        if plan is second:
            prepared.set()
        return {}
    runner.prepare_subtitles=prepare

    def fake_chunk(worker, directory, target, spec):
        nonlocal maximum
        key = (directory.name,spec[0])
        with lock:
            starts[key] += 1
            active.add(key)
            maximum = max(maximum,len(active))
        try:
            if key==('first',0):
                first_started.set()
                assert release_fast.wait(10)
            elif key==('first',1):
                slow_started.set()
                assert release_slow.wait(10)
            elif key==('next',0):
                replay_started.set()
                assert release_replay.wait(10)
        finally:
            with lock:
                active.remove(key)

    original_chunk, runner.chunk = runner.chunk, fake_chunk
    with ExitStack() as stack:
        queue = runner.Prefetch(stack,[first.source,second.source])
        jobs = stack.enter_context(ThreadPoolExecutor(2))
        stats = stack.enter_context(ThreadPoolExecutor(1))
        driver = stack.enter_context(ThreadPoolExecutor(1))
        queue.fill(0)
        current = runner.EpisodeDispatch(first,0,time.monotonic())
        pending = driver.submit(runner.dispatch,current,queue,jobs,stats)
        try:
            assert first_started.wait(5) and slow_started.wait(5)
            assert indexed.wait(5)
            assert prepared.wait(5), 'subtitle preparation waited for the encode to finish'
            assert not replay_started.is_set()
            release_fast.set()
            assert replay_started.wait(5), 'free slot did not start the indexed next episode'
            assert not pending.done()
            deadline = time.monotonic()+5
            while time.monotonic()<deadline:
                status = json.loads((root/'status.json').read_text())
                if status.get('lookahead',{}).get('active')==1:
                    assert status['workers']['apollo']['active']==2
                    assert status['workers']['apollo']['lookahead_active']==1
                    assert status['workers']['apollo']['lookahead_fps']==1.0
                    assert status['lookahead']['frames_total']==80
                    assert status['lookahead']['frames_encoded']==10
                    assert status['lookahead']['fps']==1.0
                    assert status['episode']==first.source.name
                    assert status['frames_encoded']==50, status
                    break
                time.sleep(.03)
            else:
                raise AssertionError('lookahead activity was not published')
            release_slow.set()
            promoted = pending.result(timeout=5)
            assert len(current.done)==2
            assert promoted.plan is second and promoted.activity=={0:'apollo'}
            following = driver.submit(runner.dispatch,promoted,queue,jobs,stats)
            release_replay.set()
            assert following.result(timeout=5) is None
            assert promoted.done=={0:'apollo',1:'apollo'}
            assert starts==Counter({('first',0):1, ('first',1):1, ('next',0):1, ('next',1):1})
            assert maximum==2
        finally:
            release_fast.set()
            release_slow.set()
            release_replay.set()
            runner.cancel.set()
    runner.cancel.clear()
    runner.chunk = original_chunk
    runner.prepare_subtitles=original_prep


def shared_memory(runner, root):
    first = make_plan(root,'memory-first',1,None)
    second = make_plan(root,'memory-next',1,None)
    a = runner.EpisodeDispatch(first,0,time.monotonic())
    b = runner.EpisodeDispatch(second,1,time.monotonic())
    a.targets['apollo'] = first.directory
    b.targets['apollo'] = second.directory
    jobs = SimpleNamespace(submit=lambda *args: Future())
    for q in (a,b):
        q.launch(jobs,{'apollo':2},{'apollo':8000},(a,b))
    assert a.activity=={0:'apollo'}
    assert b.activity=={} and b.prep['apollo']=='Waiting for memory'


def resume_cache(runner, root):
    first = make_plan(root,'cached',2,None)
    second = make_plan(root,'uncached',1,lambda name: root/'next')
    for i,_,_ in first.specs:
        (first.directory/f'{i:05d}.mkv').touch()
    runner.plan_episode = {p.source:p for p in (first,second)}.__getitem__
    with ExitStack() as stack:
        queue = runner.Prefetch(stack,[first.source,second.source])
        queue.fill(0)
        assert queue.worker(0,'apollo').result(timeout=5) is None
        assert queue.worker(1,'apollo').result(timeout=5)==root/'next'

    runner.tools.update(qtgmc_runtime=None, vspipe='unused')
    first.source.write_bytes(b'input')
    fingerprint = first.source.stat()
    stream = {'index':0, 'avg_frame_rate':'30000/1001'}
    fmt, release = 'yuv420p10le', 'test'
    expected = runner.cfg_for(first.source,stream,Fraction(60000,1001),80,fmt,first.settings,release)
    index = first.directory/'worker-apollo'/'index.json'
    index.parent.mkdir()
    index.write_text(json.dumps({'identity':[fingerprint.st_size,fingerprint.st_mtime_ns,expected]}))
    args = first.directory,first.source,fingerprint,stream,fmt,first.settings
    assert runner.indexed_shape(*args,release,True)==(Fraction(60000,1001),80)
    assert runner.indexed_shape(*args,'other release',True) is None


def nvme_delivery(runner, root):
    scratch=root/'spool'
    scratch.mkdir()
    worker=root/'worker-local'
    (worker/'results').mkdir(parents=True)
    (worker/'results'/'00002.mkv').write_bytes(b'data')
    runner.run=lambda *args,**kw: None
    runner.ssh=lambda *args,**kw: None
    runner.remote_size=lambda *args: 4
    pulls,puts,keeps=[],[],[]
    def pull(w, source, dest, log=None):
        pulls.append((w['name'],dest))
        assert dest.parent==scratch
        dest.write_bytes(b'data')
    def put(source, name, log=None):
        assert source.read_bytes()==b'data'
        puts.append((source,name))
    runner.xs_pull=pull
    apollo=dict(name='apollo',host='apollo')
    windows=dict(name='windows',host='windows')
    local=dict(name='local',host=None)
    collector=SimpleNamespace(worker=apollo,put=put,keep=lambda *args: keeps.append(args))
    runner.chunk(apollo,scratch,'/remote-worker',(0,0,40),collector)
    runner.chunk(windows,scratch,'/remote-worker',(1,40,40),collector)
    runner.chunk(local,scratch,worker,(2,80,40),collector)
    assert len(keeps)==1 and keeps[0][:3]==('/remote-worker/results/00000.mkv','00000.mkv',4)
    assert len(pulls)==1 and pulls[0][0]=='windows' and not pulls[0][1].exists()
    assert [name for _,name in puts]==['00001.mkv','00002.mkv']
    assert not list(scratch.glob('*.mkv'))
    runner.mux={'scratch':str(scratch)}
    runner.chunk(windows,scratch,'/remote-worker',(3,120,40))
    assert (scratch/'00003.mkv').read_bytes()==b'data'


def renamed_publication(runner, root):
    legacy, final, receipt = (root / name for name in
                              ('source.av1.mkv', 'Series.S01E01.1080p.AV1-XDiS.mkv', 'published.json'))
    legacy.write_bytes(b'original')
    assert not runner.already_published(final,legacy,receipt)
    receipt.write_text(json.dumps([runner.recipe_id,legacy.stat().st_size]))
    final.write_bytes(b'collision')
    try:
        runner.already_published(final,legacy,receipt)
        raise AssertionError('unexpected replacement of a different output')
    except RuntimeError:
        pass
    final.unlink()
    inode = legacy.stat().st_ino
    assert runner.already_published(final,legacy,receipt)
    assert not legacy.exists() and final.stat().st_ino == inode
    assert runner.already_published(final,legacy,receipt)
    # A full batch can adopt a pilot that was published at the former depth.
    original_recipe = json.loads((root/'recipe.json').read_text())
    for count in (1, 2):
        old = runner.recipe_hash(dict(original_recipe,buffer_episodes=count))
        receipt.write_text(json.dumps([old,final.stat().st_size]))
        assert runner.already_published(final,legacy,receipt)


def two_episodes_ahead(runner, root):
    staged = []
    prepared = []
    plans = {}
    indexing_started = threading.Event()
    release_index = threading.Event()
    furthest_source_staged = threading.Event()
    for i in range(4):
        def stage(name, number=i):
            staged.append(number)
            if number == 2:
                furthest_source_staged.set()
            return root / f'buffer-{number}'
        plan = make_plan(root,f'buffer-{i}',1,stage)
        plans[plan.source] = plan
    runner.buffer_episodes = 3
    runner.plan_episode = plans.__getitem__
    runner.prepare_subtitles = lambda plan: prepared.append(plan.source.stem)
    def index(worker, target, log=None):
        if target.name == 'buffer-0':
            indexing_started.set()
            assert release_index.wait(timeout=5)
    runner.index_worker = index
    with ExitStack() as stack:
        queue = runner.Prefetch(stack,list(plans))
        queue.fill(0)
        try:
            assert sorted(queue.plans)==[0,1,2]
            assert indexing_started.wait(timeout=5)
            assert furthest_source_staged.wait(timeout=5)
            assert not queue.staged[0,'apollo'].done()
        finally:
            release_index.set()
        for future in list(queue.staged.values()) + list(queue.prepared.values()):
            future.result(timeout=5)
        assert staged==[0,1,2]
        assert prepared==['buffer-0','buffer-1','buffer-2']
        queue.release(0)
        queue.fill(1)
        assert sorted(queue.plans)==[1,2,3]
        queue.staged[3,'apollo'].result(timeout=5)
        queue.prepared[3].result(timeout=5)
        assert staged==[0,1,2,3]
        assert prepared[-1]=='buffer-3'


def shared_worker_index(runner, root):
    local_index_started, release_index = threading.Event(), threading.Event()
    remote_staged = {name:threading.Event() for name in ('apollo','windows')}
    calls = []
    runner.workers = {name:dict(name=name,host=None if name=='freya' else name,slots=1)
                      for name in ('freya','apollo','windows')}
    runner.workers['freya']['slots'] = 0
    def stage(name):
        if name in remote_staged:
            remote_staged[name].set()
        return root/name
    plan = make_plan(root,'shared-index',1,stage)
    plan.media_source = plan.source
    runner.plan_episode = lambda source: plan
    runner.prepare_subtitles = lambda plan: {}
    def index(worker, target, log=None):
        if worker['name']=='freya':
            local_index_started.set()
            assert release_index.wait(5)
        calls.append(('indexed',worker['name']))
    def share(worker,target,local,source,log):
        assert local==root/'freya' and source==plan.source and target==root/worker['name']
        assert ('indexed','freya') in calls
        calls.append(('copied',worker['name']))
        if worker['name']=='windows':
            raise OSError('test transfer failure')
        return True
    runner.index_worker, runner.share_index = index, share
    with ExitStack() as stack:
        queue = runner.Prefetch(stack,[plan.source])
        queue.fill(0)
        try:
            assert local_index_started.wait(5)
            assert all(staged.wait(5) for staged in remote_staged.values())
            assert not calls
        finally:
            release_index.set()
        for name in runner.workers:
            assert queue.worker(0,name).result(timeout=5)==root/name
        assert calls.count(('indexed','freya'))==1
        for name in remote_staged:
            assert calls.index(('copied',name)) < calls.index(('indexed',name))

    calls.clear()
    following = make_plan(root,'apollo-index',1,stage)
    following.media_source = following.source
    runner.job['index'] = {'worker':'apollo','overrides':{plan.source.name:'freya'}}
    runner.workers['freya']['slots'] = 1
    runner.plan_episode = lambda source: following
    def pull(worker,target,episode,log):
        assert worker['name']=='apollo' and episode is following
        calls.append(('pulled','apollo'))
    def share_from_apollo(worker,target,cache,source,log):
        assert cache==following.directory/'index-from-apollo' and source==following.source
        assert ('pulled','apollo') in calls
        calls.append(('copied',worker['name']))
        return True
    runner.pull_index, runner.share_index = pull, share_from_apollo
    with ExitStack() as stack:
        queue = runner.Prefetch(stack,[following.source])
        queue.fill(0)
        for name in runner.workers:
            queue.worker(0,name).result(timeout=5)
    assert calls[:2]==[('indexed','apollo'),('pulled','apollo')]
    for name in ('freya','windows'):
        assert calls.index(('copied',name)) < calls.index(('indexed',name))


def alternating_indexes(runner, root):
    active = {name:threading.Event() for name in ('apollo','freya')}
    release = threading.Event()
    first = make_plan(root,'apollo-episode',1,lambda name: root/'apollo-episode'/name)
    second = make_plan(root,'freya-episode',1,lambda name: root/'freya-episode'/name)
    plans = {plan.source:plan for plan in (first,second)}
    for plan in plans.values():
        plan.media_source = plan.source
    hosts = {first.directory:'apollo',second.directory:'freya'}
    runner.job['index'] = {'workers':['apollo','freya']}
    runner.plan_episode = plans.__getitem__

    def index(worker,target,log=None):
        name = worker['name']
        if name==hosts[target.parent]:
            active[name].set()
            assert release.wait(5)

    def share(worker,target,cache,source,log):
        plan = plans[source]
        if plan is first:
            assert cache==first.directory/'index-from-apollo'
        else:
            assert cache==second.directory/'freya'
        return True

    runner.index_worker = index
    runner.share_index = share
    runner.pull_index = lambda *args: None
    with ExitStack() as stack:
        queue = runner.Prefetch(stack,list(plans))
        queue.fill(0)
        try:
            assert active['apollo'].wait(5)
            assert active['freya'].wait(5), 'Freya waited for Apollo before building its own index'
            assert not queue.worker(0,'freya').done()
        finally:
            release.set()
        for future in queue.staged.values():
            future.result(timeout=5)


def encoder_provenance(runner, root):
    plan = make_plan(root,'encoder-settings',2,None)
    plan.receipt = root/'published.json'
    plan.settings.update(crf=23,preset=4,lp=3)
    the_version = 'v4.3.0-152-g5fdf6b2f3'
    (plan.directory/'00000-freya.log').write_text('SVT-AV1 Encoder Lib '+the_version+'\n')
    (plan.directory/'00001.encoder.json').write_text(json.dumps(the_version))
    assert runner.encode_settings(plan)['svt_av1_version']==the_version
    (plan.directory/'00001.encoder.json').write_text('"v4.4.0"')
    mixed = runner.encode_settings(plan)
    assert 'svt_av1_version' not in mixed
    assert mixed['svt_av1_versions']==[the_version,'v4.4.0']
    assert not mixed['svt_av1_version_incomplete']
    (plan.directory/'00001.encoder.json').unlink()
    assert runner.encode_settings(plan)['svt_av1_version_incomplete']


def field_packet_counts(runner, root):
    source=root/'field-pictures.mkv'
    stream=dict(index=0,codec_name='h264',field_order='tt',avg_frame_rate='30000/1001')
    original_run=runner.run
    def probe(args, *, capture):
        assert capture and args[-1]==source
        if '-read_intervals' in args:
            return '{"streams":[{"nb_read_packets":"240","nb_read_frames":"120"}]}'
        assert '-count_frames' in args and '-count_packets' not in args
        return '{"streams":[{"nb_read_frames":"44874"}]}'
    runner.run=probe
    try:
        assert runner.avc_field_packets(source,stream)
        assert runner.rate_count(source,stream,field_packets=True)==(Fraction(30000,1001),44874)
    finally:
        runner.run=original_run


def reconnect_worker(runner, root):
    runner.workers = {
        'freya': dict(name='freya', host=None, slots=1, min_free_mib=4500),
        'windows': dict(name='windows', host='windows', slots=1, min_free_mib=4500),
    }
    runner.job['index'] = {'worker': 'freya'}
    runner.index_worker = lambda *args: None
    runner.share_index = lambda *args: True
    runner.prepare_subtitles = lambda plan: {}
    attempts = Counter()
    launches = []

    def stage(name):
        attempts[name] += 1
        if name == 'windows' and attempts[name] == 1:
            raise OSError('SSH session failed during source preparation')
        return root / name

    def finish_chunk(action, worker, directory, target, spec):
        launches.append((worker['name'], spec[0]))
        future = Future()
        future.set_result(None)
        return future

    plan = make_plan(root, 'reconnect', 4, stage)
    plan.media_source = plan.source
    runner.plan_episode = lambda source: plan
    (plan.directory / '00000.mkv').write_bytes(b'previously verified')
    limits = {'freya': 1, 'windows': 1}
    memory = dict.fromkeys(limits, 16000)
    jobs = SimpleNamespace(submit=finish_chunk)
    with ExitStack() as stack:
        queue = runner.Prefetch(stack, [plan.source])
        queue.fill(0)
        current = runner.EpisodeDispatch(plan, 0, time.monotonic())
        current.ready(queue, limits)
        failed = queue.staged[0, 'windows']
        assert isinstance(failed.exception(timeout=5), OSError)
        healthy = queue.staged[0, 'freya']
        healthy.result(timeout=5)
        current.reap()
        assert current.prep['windows'] == 'Unavailable'
        assert current.failure is None
        current.ready(queue, limits)
        assert queue.staged[0, 'windows'] is failed, 'retried before backoff elapsed'
        current.launch(jobs, limits, memory, (current,))
        current.reap()
        assert current.done == {0: 'cache', 1: 'freya'}

        current.errors['windows'].retry_at = 0
        current.ready(queue, {'freya': 1, 'windows': 0})
        assert queue.staged[0, 'windows'] is failed, 'retried a disabled worker'
        current.ready(queue, limits)
        recovered = queue.staged[0, 'windows']
        assert recovered is not failed
        current.ready(queue, limits)
        assert queue.staged[0, 'windows'] is recovered and queue.staged[0, 'freya'] is healthy
        assert recovered.result(timeout=5) == root / 'windows'
        current.reap()
        current.launch(jobs, limits, memory, (current,))
        current.reap()
        assert current.done == {0: 'cache', 1: 'freya', 2: 'freya', 3: 'windows'}
        assert attempts == {'freya': 1, 'windows': 2}
        assert launches == [('freya', 1), ('freya', 2), ('windows', 3)]
        assert (plan.directory / '00000.mkv').read_bytes() == b'previously verified'


def no_workers_recover(runner, root):
    runner.workers = {'windows': dict(name='windows', host='windows', slots=1)}
    runner.job['index'] = {'worker': 'windows'}

    def stage(name):
        raise OSError('remote worker is offline')

    plan = make_plan(root, 'offline', 1, stage)
    runner.plan_episode = lambda source: plan
    with ExitStack() as stack:
        queue = runner.Prefetch(stack, [plan.source])
        queue.fill(0)
        current = runner.EpisodeDispatch(plan, 0, time.monotonic())
        for _ in runner.PREP_RETRY_DELAYS:
            current.ready(queue, {'windows': 1})
            assert isinstance(queue.staged[0, 'windows'].exception(timeout=5), OSError)
            current.reap()
            assert not current.failure
            current.errors['windows'].retry_at = 0
        current.ready(queue, {'windows': 1})
        assert isinstance(queue.staged[0, 'windows'].exception(timeout=5), OSError)
        current.reap()
        assert 'remote worker is offline' in str(current.failure)


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    runner = load(Path(sys.argv[1]),root)
    try:
        handoff(runner,root)
        shared_memory(runner,root)
        resume_cache(runner,root)
        nvme_delivery(runner,root)
        renamed_publication(runner,root)
        encoder_provenance(runner,root)
        two_episodes_ahead(runner,root)
        shared_worker_index(runner,root)
        alternating_indexes(runner,root)
        field_packet_counts(runner,root)
        reconnect_worker(runner,root)
        no_workers_recover(runner,root)
    finally:
        runner.ssh_dir.cleanup()
