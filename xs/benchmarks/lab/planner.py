#!/usr/bin/env python3
"""The 6-hourly planner's deterministic half: what the model sees, and the gate its plan must pass.

Every six hours the dashboard server (server/planner.mjs) asks Claude to choose the next six hours
of experiments for each runner. This script does everything around that call that must not depend
on a model:

    planner.py evidence           print the evidence: runners, queues, links, staged builds and
                                  corpora, recent verdicts, trees and earlier plans
    planner.py apply PLAN.json    validate the model's plan item by item, write the experiments
                                  that pass as specs and one deadline-bounded tree per runner,
                                  and let the conductor queue them

Rules the gate enforces whatever the plan says:
- only runners that are running (a runner paused by hand is left alone) and links that are not retired;
- only builds staged on every host of the link, flags and tune keys from an allowlist, pinned corpora
  present where the copy reads them, plan.py's own spec checks;
- every new experiment is a screening; a confirmation happens only through `promote` on fresh blocks;
- each runner gets at most WINDOW_HOURS of new work, at its link's measured pace, and the tree's
  deadline is the window's end, so nothing it holds is queued afterwards;
- `results/planner/STOP` stops everything.

The model never runs a command. Everything it proposed and everything the gate decided is kept in
results/planner/<window>/.
"""
import argparse
import datetime
import json
import pathlib
import re
import shlex
import subprocess
import sys
import tomllib

import conduct
import plan
import preflight

HERE = pathlib.Path(__file__).resolve().parent
RESULTS = HERE.parent / 'results'
PLANNER = RESULTS / 'planner'
EXPERIMENTS = HERE.parent / 'experiments'
AUTO_SPECS = EXPERIMENTS / 'auto'
TREES = EXPERIMENTS / 'trees'
QUESTIONS = EXPERIMENTS / 'questions.toml'
STOP = PLANNER / 'STOP'

WINDOW_HOURS = 6.0
MAX_EXPERIMENTS = 4          # per runner per window
MAX_ARMS = 6
BLOCKS = (2, 12)
CONFIRM_BLOCKS = 8
FINDINGS_DAYS = 3

FLAGS = ({'-a', '-aH', '-H', '-z', '-az', '-aHz', '-azH', '-W', '-O', '--no-atomic', '--inplace', '--whole-file'}
         | {f'-j{n}' for n in range(1, 17)} | {f'--compress-level={n}' for n in range(-20, 10)})
CP_FLAGS = {'-a', '-r', '-R', '-p'}
TUNE_KEYS = {'block_target', 'small_max', 'send_queue', 'recv_queue', 'listing_window', 'read_batch_files',
             'read_batch_bytes', 'q1_soft_send', 'q1_soft_recv', 'write_chunk', 'coalesce_under', 'coalesce_to',
             'pipe_size', 'jobs', 'scan_workers', 'send_streams', 'zstd_fast_at', 'zstd_slow_at', 'wait_peer_poll_ms'}


def now():
    return datetime.datetime.now(datetime.timezone.utc)


def iso(moment):
    return moment.strftime('%Y-%m-%dT%H:%MZ')


# -- evidence ----------------------------------------------------------------------------------

def active_runners(config):
    """{driver: [links]} for links that are not retired, as the dashboard's collector groups them."""
    drivers = {}
    for name, link in config['links'].items():
        if link.get('retired'):
            continue
        driver = link.get('driver') or config.get('driver') or link['hosts'][0]
        driver = config['hosts'].get(driver, {}).get('runner_of', driver)
        drivers.setdefault(driver, []).append(name)
    return drivers


def host_inventory(config, name):
    """Builds and corpora a host holds, from its benchmark root."""
    host = plan.driver_named(config, name)
    root = shlex.quote(host['root'])
    done = plan.remote(host, f'ls {root}/bin 2>/dev/null; echo ---; ls {root}/corpora 2>/dev/null', timeout=60)
    if done.returncode:
        return None
    bins, _, corpora = done.stdout.partition('---')
    return {'builds': sorted(b[3:] for b in bins.split() if b.startswith('xs-')),
            'corpora': sorted(c.removesuffix('.manifest.json') for c in corpora.split() if c.endswith('.manifest.json'))}


_PACE = None


def pace_table():
    """{(link, corpus): seconds a sample takes}, from the gaps between consecutive sample starts in recent runs.

    A sample's time includes everything around it (cache drop, seeding, settling, verifying), which is
    what a queue estimate needs. Per link alone is not enough: a link that just ran small trees would
    make a 20 GB tree look like seconds.
    """
    global _PACE
    if _PACE is not None:
        return _PACE
    gaps = {}
    plans = sorted(RESULTS.glob('*/*/*/plan.json'), key=lambda path: path.parent.name, reverse=True)[:200]
    for plan_path in plans:
        try:
            made = json.loads(plan_path.read_text())
            link = next(iter(made.get('links', {})))
            corpus_of = {cell['id']: cell['corpus'] for cell in made['cells']}
            samples = [json.loads(line) for line in (plan_path.parent / 'samples.jsonl').read_text().splitlines() if line.strip()]
        except (OSError, ValueError, StopIteration, KeyError):
            continue
        starts = sorted((conduct.parse_time(s['utc_start']), corpus_of.get(s['cell_id'])) for s in samples if s.get('utc_start'))
        for (start, corpus), (following, _) in zip(starts, starts[1:]):
            gap = (following - start).total_seconds()
            if corpus and 0 < gap < 4 * 3600:
                gaps.setdefault((link, corpus), []).append(gap)
    _PACE = {key: sorted(values)[len(values) // 2] for key, values in gaps.items() if len(values) >= 3}
    return _PACE


def sample_seconds(link, corpus):
    return pace_table().get((link, corpus)) or conduct.sample_seconds(link)


def plan_hours(made, done=0):
    """Hours a plan's samples take (after `done` of them), at each cell's corpus pace on its link."""
    link = next(iter(made.get('links', {})), None)
    corpus_of = {cell['id']: cell['corpus'] for cell in made['cells']}
    per_block = [sample_seconds(link, corpus_of[block['cell']]) * len(made['arms']) for block in made['blocks']]
    total = sum(per_block)
    left = total * max(0, 1 - done / max(1, len(made['blocks']) * len(made['arms'])))
    return round(left / 3600, 1)


def spec_hours(path):
    """Hours a spec should take, from the plan it expands to."""
    config = preflight.load(HERE / 'hosts.toml')
    made = plan.make_plan(plan.load_spec(path), config, json.loads((HERE / 'corpora.json').read_text()), 1, 'estimate')
    return plan_hours(made)


def run_samples(run_id):
    try:
        _, made = plan.find_plan(run_id)
        return made
    except SystemExit:
        return None


def runner_view(config, name, links):
    driver = plan.driver_named(config, name)
    status = plan.runner_status(driver)
    if status is None:
        return {'runner': name, 'links': links, 'reachable': False}
    alive = plan.runner_alive(driver, status)
    view = {'runner': name, 'links': links, 'reachable': True, 'alive': alive, 'state': status.get('state'),
            'current': None, 'backlog': [], 'queued_hours': 0.0}
    if status.get('current'):
        run = status['current']['run']
        progress = plan.remote(driver, f'cat {shlex.quote(driver["root"] + "/runs/" + run + "/status.json")} 2>/dev/null', timeout=60)
        try:
            progress = json.loads(progress.stdout)
        except ValueError:
            progress = {}
        made = run_samples(run)
        done = progress.get('samples_done') or 0
        view['current'] = {'run': run, 'experiment': made and made['experiment'], 'samples_done': done,
                           'samples_planned': made and len(made['blocks']) * len(made['arms']),
                           'hours_left': plan_hours(made, done) if made else None}
    runs = plan.listed_runs(driver, 'backlog.txt')
    finished = plan.remote(driver, 'cd ' + shlex.quote(driver['root'] + '/runs') + ' && for r in ' +
                           ' '.join(map(shlex.quote, runs)) + '; do [ -f "$r/status.json" ] && echo "$r"; done', timeout=60).stdout.split() if runs else []
    for run in runs:
        if run in finished or (view['current'] and run == view['current']['run']):
            continue
        made = run_samples(run)
        hours = plan_hours(made) if made else None
        view['backlog'].append({'run': run, 'experiment': made['experiment'] if made else run,
                                'samples': made and len(made['blocks']) * len(made['arms']), 'hours': hours})
        view['queued_hours'] += hours or 0
    view['queued_hours'] = round(view['queued_hours'], 1)
    return view


def findings(active_links):
    """Primary-metric verdicts of experiments analysed in the last few days, on links in use."""
    out, cutoff = [], now().timestamp() - FINDINGS_DAYS * 86400
    for effects_path in RESULTS.glob('*/*/analysis/effects.json'):
        if effects_path.stat().st_mtime < cutoff:
            continue
        try:
            rows = [r for r in json.loads(effects_path.read_text()) if r.get('primary')]
        except (OSError, ValueError):
            continue
        if not rows or rows[0].get('link') not in active_links:
            continue
        spec = next(iter(sorted(effects_path.parent.parent.glob('*/spec.toml'))), None)
        hypothesis = None
        if spec:
            try:
                hypothesis = tomllib.loads(spec.read_text()).get('hypothesis')
            except (OSError, ValueError):
                pass
        out.append({'experiment': rows[0]['experiment'], 'kind': rows[0].get('kind'), 'link': rows[0]['link'],
                    'analysed': iso(datetime.datetime.fromtimestamp(effects_path.stat().st_mtime, datetime.timezone.utc)),
                    'hypothesis': hypothesis,
                    'rows': [{'cell': r['cell_id'], 'arm': r['arm'], 'control': r['control'], 'blocks': r['n_blocks'],
                              'time_ratio': round(r['ratio'], 3) if r.get('ratio') else None,
                              'interval': [round(r['lo'], 3), round(r['hi'], 3)] if r.get('lo') else None,
                              'verdict': r['verdict']} for r in rows][:40]})
    return sorted(out, key=lambda f: f['analysed'], reverse=True)[:30]


def trees():
    out = []
    for view_path in (RESULTS / 'trees').glob('*/view.json'):
        try:
            view = json.loads(view_path.read_text())
        except (OSError, ValueError):
            continue
        if not view.get('active', True) or not (TREES / f'{view["id"]}.toml').exists():
            continue
        out.append({'id': view['id'], 'question': view.get('question'),
                    'nodes': [{'id': n['id'], 'experiment': n.get('experiment'), 'state': n.get('state'),
                               'decision': n.get('decision')} for n in view.get('nodes', []) if n.get('kind') != 'end']})
    return out


def evidence():
    config = preflight.load(HERE / 'hosts.toml')
    drivers = active_runners(config)
    active_links = {link for links in drivers.values() for link in links}
    hosts = sorted({end for link in active_links for end in config['links'][link]['hosts']})
    moment = now()
    previous = sorted(PLANNER.glob('*/applied.json'))[-2:]
    return {
        'now': iso(moment), 'window_hours': WINDOW_HOURS, 'window_end': iso(moment + datetime.timedelta(hours=WINDOW_HOURS)),
        'limits': {'experiments_per_runner': MAX_EXPERIMENTS, 'arms': [2, MAX_ARMS], 'blocks': list(BLOCKS),
                   'xs_flags': sorted(FLAGS), 'cp_flags': sorted(CP_FLAGS), 'tune_keys': sorted(TUNE_KEYS),
                   'scenarios': list(plan.SCENARIOS), 'confirm_blocks': CONFIRM_BLOCKS},
        'runners': [runner_view(config, name, links) for name, links in drivers.items()],
        'links': {name: {'hosts': config['links'][name]['hosts'], 'medium': config['links'][name]['medium'],
                         'driver': next(d for d, links in drivers.items() if name in links),
                         'initiator': config['links'][name].get('initiator'),
                         'minutes_per_sample_by_corpus': {corpus: round(seconds / 60, 1) for (link, corpus), seconds in sorted(pace_table().items()) if link == name}}
                  for name in sorted(active_links)},
        'hosts': {name: host_inventory(config, name) for name in hosts},
        'corpora': {key.split(':')[0]: {k: pin[k] for k in ('files', 'directories', 'bytes')}
                    for key, pin in json.loads((HERE / 'corpora.json').read_text()).items() if key.endswith((':full', ':real'))},
        'findings': findings(active_links),
        'trees': trees(),
        'earlier_plans': [json.loads(p.read_text()).get('summary') for p in previous],
    }


# -- the gate -----------------------------------------------------------------------------------

class Reject(Exception):
    pass


def plain(text, prefix=''):
    name = re.sub(r'[^A-Za-z0-9_-]+', '-', text).strip('-')[:40] or 'experiment'
    return prefix + name


def toml_spec(spec):
    """A spec dictionary as TOML, in the layout the hand-written specs use."""
    lines = [f'# Written by the 6-hourly planner ({spec.pop("_written")}). Why: {spec.pop("_why")}'.replace('\n', ' ')]
    arms, matrix = spec.pop('arms'), spec.pop('matrix')
    lines += [f'{key} = {conduct.toml_value(value)}' for key, value in spec.items()]
    for name, arm in arms.items():
        lines += ['', f'[arms.{name}]'] + [f'{key} = {conduct.toml_value(value)}' for key, value in arm.items()]
    lines += ['', '[matrix]'] + [f'{key} = {conduct.toml_value(value)}' for key, value in matrix.items()]
    return '\n'.join(lines) + '\n'


def build_spec(item, runner, evidence_doc, stamp):
    """A validated spec dictionary for one proposed experiment, or Reject with the reason."""
    links = evidence_doc['links']
    link_name = item.get('link')
    if link_name not in links or links[link_name]['driver'] != runner:
        raise Reject(f'link {link_name} is not an active link of {runner}')
    link = links[link_name]
    arms = item.get('arms') or []
    if not 2 <= len(arms) <= MAX_ARMS:
        raise Reject(f'{len(arms)} arms; 2 to {MAX_ARMS} are allowed')
    blocks = item.get('blocks')
    if not isinstance(blocks, int) or not BLOCKS[0] <= blocks <= BLOCKS[1]:
        raise Reject(f'blocks must be {BLOCKS[0]} to {BLOCKS[1]}')
    names = [a.get('name') for a in arms]
    if len(set(names)) != len(names) or not all(isinstance(n, str) and plan.SAFE.fullmatch(n) for n in names):
        raise Reject('arm names must be plain and distinct')
    if item.get('control') not in names:
        raise Reject('the control must be one of the arms')
    hosts = evidence_doc['hosts']
    readers = set(link['hosts']) if link['medium'] != 'local' else {link['hosts'][0]}
    for host in link['hosts']:
        if not hosts.get(host):
            raise Reject(f'{host} cannot be reached to check what it holds')
    for corpus in item.get('corpus') or []:
        missing = [h for h in readers if corpus not in hosts[h]['corpora']]
        if missing:
            raise Reject(f'corpus {corpus} is not on {", ".join(missing)}')
    spec_arms = {}
    for arm in arms:
        tool = arm.get('tool')
        entry = {'tool': tool}
        flags = arm.get('flags') or []
        if tool == 'xs':
            rev = arm.get('rev') or ''
            try:
                staged_name = plan.stage.load_build(rev)['rev12'] + ('-tune' if rev.endswith('-tune') else '')
            except (plan.SpecError, SystemExit, OSError, KeyError, ValueError):
                raise Reject(f'arm {arm.get("name")}: build {rev} has not been built')
            staged = [h for h in link['hosts'] if staged_name not in hosts[h]['builds']]
            if staged:
                raise Reject(f'build {rev} is not staged on {", ".join(staged)}')
            if any(f not in FLAGS for f in flags):
                raise Reject(f'arm {arm["name"]}: flags outside the allowlist: {[f for f in flags if f not in FLAGS]}')
            entry.update(rev=rev, flags=flags)
            if arm.get('tune'):
                if not rev.endswith('-tune'):
                    raise Reject(f'arm {arm["name"]}: tune needs a -tune build')
                keys = [part.split('=')[0] for part in arm['tune'].split(',')]
                if any(k not in TUNE_KEYS for k in keys):
                    raise Reject(f'arm {arm["name"]}: unknown tune keys')
                entry['tune'] = arm['tune']
                entry['metrics'] = True
        elif tool == 'rsync':
            if any(f not in FLAGS for f in flags):
                raise Reject(f'arm {arm["name"]}: flags outside the allowlist')
            entry['flags'] = flags
        elif tool == 'cp':
            if any(f not in CP_FLAGS for f in flags):
                raise Reject(f'arm {arm["name"]}: cp flags outside the allowlist')
            entry['flags'] = flags
        elif tool == 'pipe':
            streams = arm.get('streams') or 1
            if not isinstance(streams, int) or not 1 <= streams <= 8:
                raise Reject(f'arm {arm["name"]}: a pipe takes 1 to 8 streams')
            entry['streams'] = streams
        else:
            raise Reject(f'arm {arm.get("name")}: tool {tool} is not allowed')
        if arm.get('writeback') == 'eager':
            entry['writeback'] = 'eager'
        if arm.get('verify') == 'content':
            entry['verify'] = 'content'
        spec_arms[arm['name']] = entry
    experiment_id = plain(item.get('id') or 'experiment', f'AP{stamp}-')
    return {
        '_written': iso(now()), '_why': item.get('why') or '',
        'id': experiment_id, 'kind': 'screening',
        'hypothesis': (item.get('hypothesis') or '').strip() or 'Chosen by the planner.',
        'primary': item.get('primary') if item.get('primary') in ('durable_s', 'wall_s') else 'durable_s',
        'delta': min(0.1, max(0.03, float(item.get('delta') or 0.05))),
        'blocks': blocks, 'control': item['control'], 'verify': 'first-last', 'cleanup': 'eager',
        'sample_timeout_s': 7200,
        'arms': spec_arms,
        'matrix': {'link': link_name, 'corpus': item.get('corpus') or [], 'scenario': item.get('scenario') or ['fresh'],
                   'direction': item.get('direction') or [], 'client': [item.get('client') or 'sender'],
                   'cache': item.get('cache') or ['warm']},
    }


def validate_spec_file(path):
    """plan.py's own checks: the spec loads and expands to a plan."""
    config = preflight.load(HERE / 'hosts.toml')
    pins = json.loads((HERE / 'corpora.json').read_text())
    spec = plan.load_spec(path)
    plan.make_plan(spec, config, pins, 1, 'check')


def question_line(experiment_id, question):
    text = ' '.join(str(question).split()).replace('\\', '').replace('"', "'")
    return f'\n"{experiment_id}" = "{text}"\n'


def apply(plan_path, dry_run=False):
    if STOP.exists():
        return {'stopped': True, 'reason': f'{STOP} exists'}
    proposal = json.loads(pathlib.Path(plan_path).read_text())
    window = pathlib.Path(plan_path).parent
    evidence_doc = json.loads((window / 'evidence.json').read_text())
    moment = now()
    stamp = moment.strftime('%m%d%H%M')
    deadline = iso(moment + datetime.timedelta(hours=WINDOW_HOURS))
    runners = {r['runner']: r for r in evidence_doc['runners']}
    AUTO_SPECS.mkdir(parents=True, exist_ok=True)
    applied = {'summary': proposal.get('summary'), 'window_end': deadline, 'runners': []}
    for entry in proposal.get('runners', []):
        name = entry.get('runner')
        record = {'runner': name, 'rationale': entry.get('rationale'), 'accepted': [], 'rejected': [], 'tree': None}
        applied['runners'].append(record)
        runner = runners.get(name)
        if not runner or not runner.get('reachable') or not runner.get('alive'):
            record['rejected'].append({'id': '*', 'reason': f'{name} is not a running runner'})
            continue
        if runner.get('state') == 'paused':
            record['rejected'].append({'id': '*', 'reason': f'{name} is paused by hand; the planner leaves it alone'})
            continue
        current = (runner.get('current') or {}).get('hours_left') or 0
        back_budget = max(0.0, WINDOW_HOURS - current - runner.get('queued_hours', 0))
        # Work queued by hand (or by a hand-written tree) keeps its place: the planner may go ahead of
        # the backlog only when everything waiting there came from earlier planner windows.
        planner_owned = all(str(b.get('experiment', '')).startswith('AP') for b in runner.get('backlog', []))
        front_budget = max(0.0, WINDOW_HOURS - current) if planner_owned else back_budget
        used_front = used = 0.0
        nodes = []
        for item in (entry.get('experiments') or [])[:MAX_EXPERIMENTS]:
            label = item.get('id') or '?'
            try:
                if item.get('existing_spec'):
                    raise Reject('re-running an existing spec is left to the trees that own it')
                spec = build_spec(item, name, evidence_doc, stamp)
                path = AUTO_SPECS / f'{spec["id"]}.toml'
                path.write_text(toml_spec(dict(spec)))
                try:
                    validate_spec_file(path)
                except (plan.SpecError, SystemExit, KeyError, ValueError) as error:
                    path.unlink()
                    raise Reject(f'plan.py refused it: {error}')
                hours = spec_hours(path)
                front = bool(item.get('front'))
                if hours + used > (front_budget if front else back_budget) or (front and hours + used_front > front_budget):
                    path.unlink()
                    raise Reject(f'{hours} h would exceed the window ({front_budget if front else back_budget:.1f} h left'
                                 f'{" ahead of the backlog" if front else " after what is queued"})')
                used += hours
                used_front += hours if front else 0
                nodes.append((spec, item, hours, front))
                record['accepted'].append({'id': spec['id'], 'hours': hours, 'front': front, 'question': item.get('question')})
            except Reject as reason:
                record['rejected'].append({'id': label, 'reason': str(reason)})
        if not nodes:
            continue
        if dry_run:
            for spec, *_ in nodes:
                (AUTO_SPECS / f'{spec["id"]}.toml').unlink(missing_ok=True)
            record['tree'] = '(dry run)'
            continue
        tree_id = f'AUTO-{stamp}-{name}'
        lines = [f'# Written by the 6-hourly planner at {iso(moment)} for {name}; nothing is queued after the deadline.',
                 f'id = "{tree_id}"',
                 f'question = {conduct.toml_value(" ".join(str(entry.get("rationale") or proposal.get("summary") or "The planner's choice for the next six hours.").split()))}',
                 f'deadline = "{deadline}"']
        # The conductor queues start nodes in order, and a front node goes to the head of the backlog, so the
        # front nodes are listed last-first to keep the planner's order.
        front_nodes = [f'N{i}' for i, n in enumerate(nodes) if n[3]]
        back_nodes = [f'N{i}' for i, n in enumerate(nodes) if not n[3]]
        lines.append(f'start = {conduct.toml_value(list(reversed(front_nodes)) + back_nodes)}')
        questions = []
        for i, (spec, item, hours, front) in enumerate(nodes):
            node = f'N{i}'
            lines += ['', f'[nodes.{node}]', f'spec = "auto/{spec["id"]}.toml"',
                      f'question = {conduct.toml_value(" ".join(str(item.get("question") or spec["hypothesis"]).split()))}']
            if front:
                lines.append('front = true')
            questions.append(question_line(spec['id'], item.get('question') or spec['hypothesis']))
            confirm = item.get('confirm')
            if confirm and isinstance(confirm.get('arm'), str) and confirm['arm'] in spec['arms']:
                speed = min(1.5, max(1.0 + spec['delta'], float(confirm.get('min_speed') or 1.0 + spec['delta'])))
                lines += ['', f'  [[nodes.{node}.branch]]',
                          f'  when = {{ arm = "{confirm["arm"]}", speed_lo_at_least = {speed} }}',
                          f'  next = ["{node}c"]', '  label = "clearly faster"',
                          f'  note = "{confirm["arm"]} beats {spec["control"]} even at its interval\'s low end: confirm it"',
                          '', f'  [[nodes.{node}.branch]]', '  otherwise = true', '  next = []', '  label = "no clear gain"',
                          '  note = "not clearly faster: the next window\'s plan reads this"',
                          '', f'[nodes.{node}c]', f'promote = "{node}"', f'id = "{spec["id"]}-confirm"',
                          f'blocks = {CONFIRM_BLOCKS}', f'arm = "{confirm["arm"]}"',
                          f'question = "Does {confirm["arm"]} hold up on {CONFIRM_BLOCKS} fresh blocks?"']
                questions.append(question_line(f'{spec["id"]}-confirm', f'Does {confirm["arm"]} hold up on {CONFIRM_BLOCKS} fresh blocks?'))
        tree_path = TREES / f'{tree_id}.toml'
        tree_path.write_text('\n'.join(lines) + '\n')
        try:
            conduct.load_tree(tree_path)
        except conduct.TreeError as error:
            tree_path.unlink()
            record['rejected'].append({'id': tree_id, 'reason': f'the tree did not load: {error}'})
            record['accepted'] = []
            continue
        with QUESTIONS.open('a') as stream:
            stream.write(''.join(questions))
        record['tree'] = tree_id
    if dry_run:
        return applied
    queued = subprocess.run([sys.executable, str(HERE / 'conduct.py'), 'run'], capture_output=True, text=True, timeout=1800)
    applied['conductor'] = (queued.stdout + queued.stderr)[-2000:]
    (window / 'applied.json').write_text(json.dumps(applied, indent=1) + '\n')
    return applied


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    commands.add_parser('evidence', help='print the evidence the planner sees')
    apply_parser = commands.add_parser('apply', help='validate a plan and queue what passes')
    apply_parser.add_argument('plan', type=pathlib.Path)
    apply_parser.add_argument('--dry-run', action='store_true', help='validate and report only; queue nothing')
    args = parser.parse_args(argv)
    if args.command == 'evidence':
        json.dump(evidence(), sys.stdout, indent=1)
        sys.stdout.write('\n')
    else:
        json.dump(apply(args.plan, args.dry_run), sys.stdout, indent=1)
        sys.stdout.write('\n')


if __name__ == '__main__':
    main()
