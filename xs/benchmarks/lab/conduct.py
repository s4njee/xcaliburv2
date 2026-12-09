#!/usr/bin/env python3
"""Run experiments as a decision tree: what runs next depends on what the last run found.

A tree (benchmarks/experiments/trees/*.toml) names its nodes and the rules between
them, all written before anything runs:

    id = "T2-mac-mars-small"
    question = "What limits xs's small-file copies from the Mac to mars?"
    start = ["P3b"]
    deadline = "2026-10-17T14:00Z"      # nothing new is queued after this

    [nodes.P3b]
    spec = "P3b-hdd-writeback.toml"     # in benchmarks/experiments/
    adopt = "20261016T223339Z-P3b-hdd-writeback"   # a run already queued or running

      [[nodes.P3b.branch]]              # the first rule that holds wins
      when = { arm = "xs-best-eager", verdict = "faster" }
      next = ["P3c", "D1"]
      note = "eager writeback helps on the hard drive"

      [[nodes.P3b.branch]]
      otherwise = true
      next = ["D1"]

    [nodes.P3c]
    promote = "P3b"                     # confirm P3b's best faster arm, fresh blocks
    id = "P3c-hdd-confirm"              # the generated spec's id
    blocks = 12

A rule (`when`, a table or a list of tables that must all hold) picks rows of the
node's primary-metric effects by `arm`, `corpus`, `sender`, `receiver`, `scenario` and `cache` (names or
fnmatch patterns), then asks of them `verdict` (one or a list), `speed_at_least`,
`speed_below` (speed = control time / arm time, as on the dashboard) or
`speed_lo_at_least` (the low end of its 95% interval; the lab gives no verdict under
eight blocks, so a six-block screening is read this way). `gbps_at_least` and `gbps_below`
ask instead how much of the link an arm used: the corpus's bytes over its geometric-mean
time, in Gb/s, from the node's absolute times (filters as above, plus `direction`, e.g.
"mac>freya"). With
`all = true` every picked row must pass, otherwise one is enough. `against =
{ experiment = "K1-congress-ceiling", arm = "xs-z-best" }` compares the node's
absolute times with another experiment's for the same corpus, scenario, cache and
sender instead (no interval: a screening comparison across runs).

A branch's `label` is its short caption on the dashboard's Tree view (else its note, shortened).

`until` and `fill` keep a runner busy: while it is before `until` and the tree has
nothing queued (every branch has reached its end), the conductor queues the `fill`
nodes in turn, each a short replicate, and again when that one finishes. A node's
`question` is the plain-language question it answers, shown on its card.

A node may name itself in `next` to add blocks (`max_runs`, default 1, bounds it;
the decision then reads all its runs with the interval widened for the extra
look). `hold = true` on a branch records "decision needed" instead of queueing.
Decisions go to results/trees/TREE/decisions.jsonl and tree.md, and with --json
to stdout, one object a line, for the dashboard's events.
On a `promote` node, optional `arm` restricts confirmation to that arm (or pattern)
instead of choosing another faster tool from the same screening experiment.
`all_corpora = true` keeps the entire parent matrix for regression guardrails.

    conduct.py run [--json]     advance every tree (fetch, decide, queue)
    conduct.py status           where each tree stands
"""
import argparse
import datetime
import fcntl
import fnmatch
import hashlib
import json
import math
import pathlib
import re
import shlex
import subprocess
import sys
import tomllib

import analyze
import plan
import preflight

HERE = pathlib.Path(__file__).resolve().parent
EXPERIMENTS = HERE.parent / 'experiments'
TREES = EXPERIMENTS / 'trees'
STATE = HERE.parent / 'results' / 'trees'
TERMINAL = ('complete', 'stopped', 'deadline', 'failed', 'refused', 'interrupted')
MAX_CONTINUATIONS = 3  # a node whose runs keep being cut short stops rather than looping
FILTERS = ('arm', 'corpus', 'sender', 'receiver', 'scenario', 'cache')


class TreeError(ValueError):
    pass


def now():
    return datetime.datetime.now(datetime.timezone.utc)


def stamp(moment=None):
    return (moment or now()).strftime('%Y-%m-%dT%H:%M:%SZ')


def parse_time(text):
    return datetime.datetime.fromisoformat(text.replace('Z', '+00:00'))


# -- trees -------------------------------------------------------------------

def load_tree(path):
    tree = tomllib.loads(pathlib.Path(path).read_text())
    for key in ('id', 'start', 'nodes'):
        if key not in tree:
            raise TreeError(f'{path}: a tree needs `{key}`')
    if not plan.SAFE.fullmatch(tree['id']):
        raise TreeError(f'{path}: `id` must be a plain name')
    nodes = tree['nodes']
    for name in [*tree['start'], *tree.get('fill', [])]:
        if name not in nodes:
            raise TreeError(f'{tree["id"]}: node {name} is not defined')
    for name in tree.get('fill', []):
        if 'spec' not in nodes[name]:
            raise TreeError(f'{tree["id"]}: fill node {name} needs a `spec`')
    if tree.get('fill') and not tree.get('until'):
        raise TreeError(f'{tree["id"]}: `fill` needs `until`')
    if tree.get('until'):
        parse_time(tree['until'])
    for name, node in nodes.items():
        if not plan.SAFE.fullmatch(name):
            raise TreeError(f'{tree["id"]}: node {name} needs a plain name')
        if ('spec' in node) == ('promote' in node):
            raise TreeError(f'{tree["id"]}.{name}: a node has a `spec` or `promote`, not both')
        if 'spec' in node and not (EXPERIMENTS / node['spec']).exists():
            raise TreeError(f'{tree["id"]}.{name}: no spec {node["spec"]}')
        if 'promote' in node and node['promote'] not in nodes:
            raise TreeError(f'{tree["id"]}.{name}: promotes an unknown node {node["promote"]}')
        for branch in node.get('branch', []):
            for target in branch.get('next', []):
                if target not in nodes:
                    raise TreeError(f'{tree["id"]}.{name}: a branch leads to unknown node {target}')
            if not branch.get('otherwise') and 'when' not in branch:
                raise TreeError(f'{tree["id"]}.{name}: a branch needs `when` or `otherwise = true`')
    return tree


def tree_files():
    return sorted(TREES.glob('*.toml'))


# -- state ---------------------------------------------------------------------

def state_path(tree):
    return STATE / tree['id'] / 'state.json'


def load_state(tree):
    try:
        return json.loads(state_path(tree).read_text())
    except (OSError, ValueError):
        return {'tree': tree['id'], 'started_utc': stamp(), 'nodes': {}}


def save_state(tree, state):
    path = state_path(tree)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(state, indent=1) + '\n')
    temporary.replace(path)


def node_state(state, name):
    return state['nodes'].setdefault(name, {'state': 'waiting', 'runs': []})


# -- runs ----------------------------------------------------------------------

def local_status(local):
    try:
        return json.loads((local / 'status.json').read_text())
    except (OSError, ValueError):
        return None


def remote_status(run_id):
    """The run's status on its driver, or None before it has started."""
    local, run_plan = plan.find_plan(run_id)
    driver = plan.driver_of(run_plan)
    done = plan.remote(driver, f'cat {shlex.quote(driver["root"] + "/runs/" + run_id + "/status.json")} 2>/dev/null',
                       timeout=60)
    try:
        return json.loads(done.stdout)
    except ValueError:
        return None


def fetch(run_id):
    """Bring a finished run back and rewrite its experiment's report, as `plan.py collect` does."""
    local, run_plan = plan.find_plan(run_id)
    driver = plan.driver_of(run_plan)
    source = f'{driver["root"]}/runs/{run_id}/' if driver.get('local') else f'{driver["ssh"]}:{driver["root"]}/runs/{run_id}/'
    subprocess.run(['rsync', '-a', '--exclude=plan.json', '-e', shlex.join(['ssh', *preflight.jump_for(driver['ssh'])]),
                    source, f'{local}/'], check=True, capture_output=True)
    subprocess.run([sys.executable, str(HERE / 'report.py'), str(local.parent)], capture_output=True)
    return local


def run_state(run_id):
    """(state, local directory): the local copy if it has finished, else the driver's word, fetching once it has."""
    local, _ = plan.find_plan(run_id)
    status = local_status(local)
    if status and status.get('state') in TERMINAL:
        return status['state'], local
    status = remote_status(run_id)
    state = (status or {}).get('state', 'queued')
    if state in TERMINAL:
        fetch(run_id)
    return state, local


def seed_for(tree, name, count):
    return int(hashlib.sha256(f'{tree["id"]}/{name}/{count}'.encode()).hexdigest()[:8], 16) % 100000 + 1


# -- rules ---------------------------------------------------------------------

def matches(value, wanted):
    if wanted is None:
        return True
    wanted = wanted if isinstance(wanted, list) else [wanted]
    return any(fnmatch.fnmatchcase(str(value), str(pattern)) for pattern in wanted)


def rows_of(directories, looks):
    """Primary-metric effects and absolutes of a node's runs."""
    result = analyze.analyse(directories, looks=looks)
    effects = [row for row in result['effects'] if row['primary']]
    primary = effects[0]['metric'] if effects else None
    absolutes = [row for row in result['absolutes'] if row['metric'] == primary]
    return effects, absolutes


def experiment_directories(experiment):
    for folder in (HERE.parent / 'results').glob(f'*/{experiment}'):
        directories = [d for d in analyze.run_directories(folder) if (local_status(d) or {}).get('state') == 'complete']
        if directories:
            return directories
    raise TreeError(f'no complete runs of {experiment} to compare against')


def speed_text(speed, lo=None, hi=None):
    interval = f' [{lo:.2f}, {hi:.2f}]' if lo and hi else ''
    return f'{speed:.2f}×{interval}'


def evidence_of(rows, shown=4):
    """The rows behind a decision, strongest first; the rest are counted."""
    rows = sorted(rows, key=lambda r: -r['speed']) if all('speed' in r for r in rows) else rows
    text = '; '.join(f'{r["corpus"]} {r["sender"]}→{r["receiver"]} {r["arm"]} {r["speed_text"]}'
                     + (f' {r["verdict"]}' if r.get('verdict') and r['verdict'] != 'too few blocks' else '') for r in rows[:shown])
    return text + (f'; {len(rows) - shown} more' if len(rows) > shown else '')


_corpus_bytes = None


def corpus_bytes(corpus):
    global _corpus_bytes
    if _corpus_bytes is None:
        pins = json.loads((HERE / 'corpora.json').read_text())
        # Each corpus has a full (or real) pin and a small test one; runs use the full one.
        _corpus_bytes = {key.split(':')[0]: pin.get('bytes') for key, pin in sorted(pins.items(), key=lambda kv: kv[0].endswith(':test'), reverse=True)}
    return _corpus_bytes.get(corpus)


def picked(rule, effects, absolutes):
    """The rows a rule speaks of, each with a speed against its comparison."""
    rows = []
    if 'gbps_at_least' in rule or 'gbps_below' in rule:
        for row in absolutes:
            if not all(matches(row.get(key), rule.get(key)) for key in FILTERS):
                continue
            if 'direction' in rule and not matches(f'{row["sender"]}>{row["receiver"]}', rule['direction']):
                continue
            size = corpus_bytes(row['corpus'])
            if size and row['geomean']:
                gbps = size * 8 / row['geomean'] / 1e9
                rows.append({**row, 'gbps': gbps, 'speed': gbps, 'speed_text': f'{gbps:.2f} Gb/s'})
        return rows
    if 'against' in rule:
        against = rule['against']
        reference = rows_of(experiment_directories(against['experiment']), 1)[1]
        for row in absolutes:
            if not all(matches(row.get(key), rule.get(key)) for key in FILTERS):
                continue
            arm = against.get('arm', row['arm'])
            same = [r for r in reference if r['arm'] == arm and all(r[k] == row[k] for k in ('corpus', 'scenario', 'cache', 'sender'))]
            if same:
                rows.append({**row, 'speed': same[0]['geomean'] / row['geomean'],
                             'speed_text': f'{same[0]["geomean"] / row["geomean"]:.2f}× vs {against["experiment"]} {arm}'})
        return rows
    for row in effects:
        if all(matches(row.get(key), rule.get(key)) for key in FILTERS):
            speed = 1 / row['ratio']
            lo, hi = (1 / row['hi'], 1 / row['lo']) if row['lo'] and row['hi'] else (None, None)
            rows.append({**row, 'speed': speed, 'speed_lo': lo, 'speed_text': speed_text(speed, lo, hi)})
    return rows


def passes(rule, row):
    if 'verdict' in rule and not matches(row.get('verdict'), rule['verdict']):
        return False
    if 'speed_at_least' in rule and not row['speed'] >= rule['speed_at_least']:
        return False
    if 'speed_below' in rule and not row['speed'] < rule['speed_below']:
        return False
    if 'speed_lo_at_least' in rule and not (row.get('speed_lo') or 0) >= rule['speed_lo_at_least']:
        return False
    if 'gbps_at_least' in rule and not row.get('gbps', 0) >= rule['gbps_at_least']:
        return False
    if 'gbps_below' in rule and not row.get('gbps', float('inf')) < rule['gbps_below']:
        return False
    return True


def is_faster(row):
    """Faster by the lab's verdict, or, under its eight-block minimum, by a 95% interval wholly past delta."""
    if row['verdict'] == 'faster':
        return True
    return row['verdict'] == 'too few blocks' and row['hi'] is not None and row['hi'] < 1 / (1 + row['delta'])


def holds(when, effects, absolutes):
    """(whether the rule holds, the rows that decided it)."""
    evidence = []
    for rule in when if isinstance(when, list) else [when]:
        rows = picked(rule, effects, absolutes)
        good = [row for row in rows if passes(rule, row)]
        ok = bool(rows) and (len(good) == len(rows) if rule.get('all') else bool(good))
        evidence += good if ok else rows
        if not ok:
            return False, evidence
    return True, evidence


# -- promotion: confirm a screening's winner -----------------------------------

def toml_value(value):
    if isinstance(value, bool):
        return 'true' if value else 'false'
    if isinstance(value, (int, float)):
        return repr(value)
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, list):
        return '[' + ', '.join(toml_value(v) for v in value) + ']'
    if isinstance(value, dict):
        return '{ ' + ', '.join(f'{k} = {toml_value(v)}' for k, v in value.items()) + ' }'
    raise TreeError(f'cannot write {value!r} as TOML')


def promoted_spec(tree, name, node, parent_spec_path, effects):
    """Write a confirmatory spec for the parent's best faster arm, on the corpora where it was faster."""
    faster = [row for row in effects if is_faster(row) and matches(row['arm'], node.get('arm'))]
    if not faster:
        return None, 'no arm was faster, nothing to confirm'
    by_arm = {}
    for row in faster:
        by_arm.setdefault(row['arm'], []).append(row)
    best = max(by_arm, key=lambda arm: (len(by_arm[arm]), sum(-math.log(r['ratio']) for r in by_arm[arm])))
    parent = tomllib.loads(parent_spec_path.read_text())
    corpora = parent['matrix']['corpus'] if node.get('all_corpora') else sorted({row['corpus'] for row in by_arm[best]})
    control = parent['control']
    spec = {'id': node.get('id', f'{name}-confirm'), 'kind': 'confirmatory',
            'hypothesis': f'{best} is more than {int(parent.get("delta", 0.03) * 100)}% faster than {control} on {", ".join(corpora)} '
                          f'(from {parent["id"]}, confirmed with fresh blocks).',
            'primary': parent['primary'], 'delta': parent.get('delta', 0.03), 'blocks': node.get('blocks', 12),
            'control': control}
    for key in ('verify', 'cleanup'):
        if key in parent:
            spec[key] = parent[key]
    lines = [f'# Made by conduct.py for tree {tree["id"]}, node {name}: confirms {best} from {parent["id"]},',
             f'# faster there on {", ".join(corpora)}: ' + evidence_of(
                 [{**r, 'speed_text': speed_text(1 / r['ratio'])} for r in by_arm[best]]),
             *[f'{key} = {toml_value(value)}' for key, value in spec.items()], '']
    for arm in (control, best):
        lines.append(f'[arms.{arm}]')
        lines += [f'{key} = {toml_value(value)}' for key, value in parent['arms'][arm].items()]
        lines.append('')
    matrix = {**parent['matrix'], 'corpus': corpora}
    lines.append('[matrix]')
    lines += [f'{key} = {toml_value(value)}' for key, value in matrix.items()]
    path = EXPERIMENTS / 'generated' / f'{spec["id"]}.toml'
    path.parent.mkdir(exist_ok=True)
    path.write_text('\n'.join(lines) + '\n')
    plan.load_spec(path)  # the same checks as a hand-written spec
    return path, f'confirming {best} against {control} on {", ".join(corpora)}'


# -- one step ------------------------------------------------------------------

class Conductor:
    def __init__(self, config, emit):
        self.config, self.emit = config, emit

    def log(self, tree, kind, node, text, **extra):
        entry = {'utc': stamp(), 'tree': tree['id'], 'node': node, 'kind': kind, 'text': text, **extra}
        path = STATE / tree['id'] / 'decisions.jsonl'
        path.parent.mkdir(parents=True, exist_ok=True)
        with open(path, 'a') as stream:
            stream.write(json.dumps(entry) + '\n')
        self.emit(entry)

    def queue(self, tree, state, name, why):
        """Start a node: adopt its run, or plan and queue one (unless past the deadline)."""
        node, mine = tree['nodes'][name], node_state(state, name)
        if node.get('adopt') and not mine['runs']:
            mine.update(state='queued', runs=[node['adopt']])
            self.log(tree, 'adopted', name, f'{name}: following {node["adopt"]}')
            return
        if tree.get('deadline') and now() >= parse_time(tree['deadline']):
            mine['state'] = 'skipped'
            self.log(tree, 'skipped', name, f'{name}: not queued, past the tree\'s deadline {tree["deadline"]}')
            return
        if 'promote' in node:
            parent = tree['nodes'][node['promote']]
            parent_runs = node_state(state, node['promote'])['runs']
            effects, _ = rows_of([plan.find_plan(r)[0] for r in parent_runs], len(parent_runs))
            path, text = promoted_spec(tree, name, node, EXPERIMENTS / parent['spec'], effects)
            if path is None:
                mine['state'] = 'skipped'
                self.log(tree, 'skipped', name, f'{name}: {text}')
                return
            why = f'{why}; {text}'
        else:
            path = EXPERIMENTS / node['spec']
        queued = plan.enqueue(path, self.config, seed_for(tree, name, len(mine['runs'])), front=node.get('front', False))
        mine['state'], mine['spec'] = 'queued', str(path.relative_to(EXPERIMENTS))
        mine['runs'].append(queued['run_id'])
        samples = len(queued['blocks']) * len(queued['arms'])
        self.log(tree, 'queued', name, f'{name} queued on {queued["driver"]} ({samples} samples): {why}', run=queued['run_id'])

    def try_queue(self, tree, state, name, why):
        """Queue a node; if that fails (a host out of reach), mark it to be tried again next time."""
        try:
            self.queue(tree, state, name, why)
        except (TreeError, plan.SpecError, subprocess.CalledProcessError, SystemExit, OSError) as error:
            node_state(state, name).update(state='error', why=why, error=str(error)[:300])
            self.log(tree, 'warning', name, f'{name}: could not queue; will try again', detail=str(error)[:300])

    def continue_node(self, tree, state, name):
        """Queue the blocks a cut-short run did not finish, as a run of the same spec. False if none are missing."""
        node, mine = tree['nodes'][name], node_state(state, name)
        local, run_plan = plan.find_plan(mine['runs'][-1])
        done = {}
        for line in (local / 'blocks.jsonl').read_text().splitlines() if (local / 'blocks.jsonl').exists() else []:
            entry = json.loads(line)
            if entry.get('valid'):
                done.setdefault(entry['cell_id'], set()).add(entry['block'])
        spec_path = EXPERIMENTS / (mine.get('spec') or node['spec'])
        spec = tomllib.loads(spec_path.read_text())
        # Every cell needs the spec's blocks across the node's runs; count each cell's finished ones.
        finished = {cell['id']: 0 for cell in run_plan['cells']}
        for run_id in mine['runs']:
            run_local, _ = plan.find_plan(run_id)
            for line in (run_local / 'blocks.jsonl').read_text().splitlines() if (run_local / 'blocks.jsonl').exists() else []:
                entry = json.loads(line)
                if entry.get('valid') and entry['cell_id'] in finished:
                    finished[entry['cell_id']] += 1
        missing = spec['blocks'] - min(finished.values(), default=spec['blocks'])
        if missing <= 0:
            return False
        text = re.sub(r'(?m)^blocks = \d+$', f'blocks = {missing}', spec_path.read_text(), count=1)
        path = EXPERIMENTS / 'generated' / f'{spec["id"]}-continue-{len(mine.get("continued", [])) + 1}.toml'
        path.parent.mkdir(exist_ok=True)
        path.write_text(f'# Made by conduct.py: the {missing} blocks per cell that {mine["runs"][-1]} did not finish.\n' + text)
        plan.load_spec(path)
        queued = plan.enqueue(path, self.config, seed_for(tree, name, len(mine['runs'])), front=True)
        mine.setdefault('continued', []).append(queued['run_id'])
        mine['runs'].append(queued['run_id'])
        mine['state'] = 'queued'
        self.log(tree, 'queued', name, f'{name}: its run was cut short with {min(finished.values())} of {spec["blocks"]} blocks per cell; '
                 f'continuing with {missing} more', run=queued['run_id'])
        return True

    def decide(self, tree, state, name):
        node, mine = tree['nodes'][name], node_state(state, name)
        directories = [plan.find_plan(r)[0] for r in mine['runs']]
        # A continuation completes the same look at the data; only a node re-run by a branch is another look.
        looks = max(1, len(directories) - len(mine.get('continued', [])))
        effects, absolutes = rows_of(directories, looks)
        for index, branch in enumerate(node.get('branch', [])):
            targets = branch.get('next', [])
            if name in targets and len(mine['runs']) >= node.get('max_runs', 1):
                continue  # no more blocks for this node; the next rule decides
            if branch.get('otherwise'):
                ok, evidence = True, []
            else:
                ok, evidence = holds(branch['when'], effects, absolutes)
            if not ok:
                continue
            reason = (branch.get('note') or ('otherwise' if branch.get('otherwise') else 'rule held'))
            text = f'{name}: {reason}' + (f' ({evidence_of(evidence)})' if evidence else '')
            if branch.get('hold'):
                mine['state'] = 'held'
                self.log(tree, 'held', name, f'decision needed — {text}; would queue {", ".join(targets) or "nothing"}')
                return
            mine['state'], mine['decision'] = 'decided', {'utc': stamp(), 'text': text, 'next': targets, 'branch': index}
            self.log(tree, 'decision', name, f'{text} → {", ".join(targets) or "end of this branch"}', next=targets)
            for target in targets:
                if target != name and node_state(state, target)['state'] != 'waiting':
                    continue  # another branch already started it
                self.try_queue(tree, state, target, f'after {name}: {reason}')
            return
        mine['state'] = 'decided'
        if node.get('branch'):
            self.log(tree, 'decision', name, f'{name}: no rule held; end of this branch')
        else:
            mine['decision'] = {'utc': stamp(), 'text': f'{name}: done ({len(mine["runs"])} run{"s" if len(mine["runs"]) != 1 else ""})', 'next': []}
            self.log(tree, 'decision', name, mine['decision']['text'])

    def step(self, tree):
        state = load_state(tree)
        if not state['nodes']:
            for name in tree['start']:
                self.try_queue(tree, state, name, 'start of the tree')
            save_state(tree, state)
        for name, mine in list(state['nodes'].items()):
            if mine['state'] == 'error':
                mine['state'] = 'waiting'
                self.try_queue(tree, state, name, mine.get('why', 'retry'))
                save_state(tree, state)
        for name in list(state['nodes']):
            mine = state['nodes'][name]
            if mine['state'] != 'queued':
                continue
            run_state_now, _ = run_state(mine['runs'][-1])
            if run_state_now not in TERMINAL:
                continue
            if run_state_now in ('interrupted', 'stopped') and len(mine.get('continued', [])) < MAX_CONTINUATIONS:
                # Cut short (a runner that died, a reboot, an operator's stop), not failed: the blocks it
                # finished stand, and a continuation run makes up the rest before the node decides.
                if not self.continue_node(tree, state, name):
                    self.decide(tree, state, name)
            elif run_state_now != 'complete':
                mine['state'] = 'failed'
                self.log(tree, 'warning', name, f'{name}: run {mine["runs"][-1]} ended {run_state_now}; its branch stops here')
            else:
                self.decide(tree, state, name)
            save_state(tree, state)
        self.fill(tree, state)
        write_summary(tree, state)

    def fill(self, tree, state):
        """Before `until`, with nothing of the tree queued, queue its next fill node."""
        if not tree.get('fill') or not state['nodes'] or now() >= parse_time(tree['until']):
            return
        if any(mine['state'] in ('queued', 'error') for mine in state['nodes'].values()):
            return
        count = state.get('fills', 0)
        name = tree['fill'][count % len(tree['fill'])]
        state['fills'] = count + 1
        self.try_queue(tree, state, name, f'every branch has ended; filling until {tree["until"]} (fill {count + 1})')
        save_state(tree, state)


def write_summary(tree, state):
    lines = [f'# {tree["id"]}', '', tree.get('question', ''), '',
             f'Started {state["started_utc"]}' + (f'; nothing new is queued after {tree["deadline"]}' if tree.get('deadline') else '') + '.',
             '', '| Node | State | Runs | Decision |', '|---|---|---|---|']
    for name in tree['nodes']:
        mine = state['nodes'].get(name, {'state': 'waiting', 'runs': []})
        decision = (mine.get('decision') or {}).get('text', '').replace('|', '\\|')
        lines.append(f'| {name} | {mine["state"]} | {", ".join(r[:16] for r in mine["runs"]) or "—"} | {decision} |')
    path = STATE / tree['id'] / 'tree.md'
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text('\n'.join(lines) + '\n')
    write_view(tree, state)


def shorten(text, limit=60):
    text = ' '.join((text or '').split())
    return text if len(text) <= limit else text[:limit - 1].rsplit(' ', 1)[0] + '…'


DEFAULT_SAMPLE_S = 45.0
_pace = {}


def sample_seconds(link):
    """Seconds a sample takes on a link, from its most recent runs with samples (first to last sample)."""
    if link in _pace:
        return _pace[link]
    rates = []
    for plan_path in sorted((HERE.parent / 'results').glob('*/*/*/plan.json'), key=lambda p: p.parent.name, reverse=True):
        if len(rates) >= 3:
            break
        try:
            if link not in json.loads(plan_path.read_text()).get('links', {}):
                continue
            starts = [parse_time(json.loads(line)['utc_start']) for line in (plan_path.parent / 'samples.jsonl').read_text().splitlines() if line.strip()]
        except (OSError, ValueError, KeyError):
            continue
        if len(starts) > 10:
            rates.append((max(starts) - min(starts)).total_seconds() / (len(starts) - 1))
    if rates:
        _pace[link] = sorted(rates)[len(rates) // 2]
    else:
        # No runs on this link yet: the nearest one (mac-mars-hdd-2g5 -> mac-mars-hdd, lan-shm-neo -> lan).
        near = link.split('-shm')[0] if '-shm' in link else link.rsplit('-', 1)[0] if '-' in link else None
        _pace[link] = sample_seconds(near) if near and near != link else DEFAULT_SAMPLE_S
    return _pace[link]


def estimate_hours(spec_path, arms=None, blocks=None):
    """Hours a spec should take: its samples at its link's recent pace."""
    try:
        spec = tomllib.loads(pathlib.Path(spec_path).read_text())
    except (OSError, ValueError):
        return None
    cells = 1
    for key in ('corpus', 'scenario', 'direction', 'client', 'cache'):
        cells *= len(spec['matrix'].get(key, [None])) or 1
    samples = cells * (blocks or spec['blocks']) * (arms or len(spec['arms']))
    return round(samples * sample_seconds(spec['matrix']['link']) / 3600, 1)


def spec_summary(path):
    try:
        spec = tomllib.loads(pathlib.Path(path).read_text())
        return spec.get('id'), spec.get('hypothesis'), spec.get('kind')
    except (OSError, ValueError):
        return None, None, None


def view_of(tree, state):
    """The tree as the dashboard draws it: nodes, the edges between them, and the latest decisions.
    Only what is fit to publish: no host errors, no paths."""
    results = HERE.parent / 'results'
    nodes, edges = [], []
    for name, node in tree['nodes'].items():
        mine = state['nodes'].get(name, {'state': 'waiting', 'runs': []})
        spec_path = EXPERIMENTS / mine['spec'] if mine.get('spec') else EXPERIMENTS / node['spec'] if 'spec' in node else None
        experiment, hypothesis, kind = spec_summary(spec_path) if spec_path else (None, None, None)
        estimate = estimate_hours(spec_path) if spec_path else None
        if 'promote' in node and not experiment:
            experiment, kind = node.get('id', f'{name}-confirm'), 'confirmatory'
            hypothesis = f'Confirms the fastest arm of {node["promote"]} with {node.get("blocks", 12)} fresh blocks, if it had one.'
            parent = tree['nodes'][node['promote']]
            estimate = estimate_hours(EXPERIMENTS / parent['spec'], arms=2, blocks=node.get('blocks', 12)) if 'spec' in parent else None
        runs = []
        for run_id in mine['runs']:
            try:
                local, _ = plan.find_plan(run_id)
                runs.append({'id': run_id, 'key': str(local.relative_to(results)), 'state': (local_status(local) or {}).get('state')})
            except SystemExit:
                runs.append({'id': run_id, 'key': None, 'state': None})
        decision = mine.get('decision') or {}
        fill = name in tree.get('fill', [])
        nodes.append({'id': name, 'kind': 'fill' if fill else 'confirm' if 'promote' in node else 'experiment', 'experiment': experiment,
                      'question': node.get('question'), 'estimateHours': estimate,
                      'hypothesis': hypothesis, 'design': kind, 'state': 'waiting' if mine['state'] == 'error' else mine['state'],
                      'runs': runs, 'decision': decision.get('text'), 'decidedUtc': decision.get('utc'),
                      'start': name in tree['start'], 'promote': node.get('promote')})
        taken_next = set(decision.get('next', [])) if mine['state'] == 'decided' else None
        for index, branch in enumerate(node.get('branch', [])):
            label = branch.get('label') or shorten(branch.get('note') or ('otherwise' if branch.get('otherwise') else 'if the rule holds'))
            targets = branch.get('next', [])
            taken = None if taken_next is None else decision.get('branch') == index
            if not targets:
                end = f'{name}~end{index}'
                nodes.append({'id': end, 'kind': 'end', 'experiment': None, 'question': None, 'estimateHours': None,
                              'hypothesis': branch.get('note'), 'design': None,
                              'state': 'decided' if taken else 'waiting', 'runs': [], 'decision': None, 'decidedUtc': None,
                              'start': False, 'promote': None})
                targets = [end]
            for target in targets:
                if target == name:
                    continue
                edges.append({'from': name, 'to': target, 'label': label, 'taken': taken})
    decisions = []
    try:
        lines = (STATE / tree['id'] / 'decisions.jsonl').read_text().splitlines()
        for line in lines[-12:]:
            entry = json.loads(line)
            decisions.append({'utc': entry['utc'], 'node': entry.get('node'), 'kind': entry['kind'], 'text': entry['text']})
    except (OSError, ValueError):
        pass
    return {'id': tree['id'], 'question': tree.get('question'), 'start': tree['start'], 'startedUtc': state.get('started_utc'),
            'until': tree.get('until'), 'fills': state.get('fills', 0),
            'nodes': nodes, 'edges': edges, 'decisions': decisions[::-1]}


def write_view(tree, state):
    path = STATE / tree['id'] / 'view.json'
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(view_of(tree, state), indent=1) + '\n')
    temporary.replace(path)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--hosts', type=pathlib.Path, default=HERE / 'hosts.toml')
    parser.add_argument('command', choices=('run', 'status', 'check', 'export'))
    parser.add_argument('--json', action='store_true', help='print each decision as a JSON line')
    parser.add_argument('--tree', action='append', help='only these trees (file stems)')
    args = parser.parse_args(argv)
    files = [path for path in tree_files() if not args.tree or path.stem in args.tree]
    trees = [load_tree(path) for path in files]
    if args.command == 'check':
        print('\n'.join(f'{tree["id"]}: {len(tree["nodes"])} nodes, starts at {", ".join(tree["start"])}' for tree in trees))
        return
    if args.command == 'export':
        for tree in trees:
            write_view(tree, load_state(tree))
        return
    if args.command == 'status':
        for tree in trees:
            state = load_state(tree)
            print(f'{tree["id"]}:')
            for name in tree['nodes']:
                mine = state['nodes'].get(name, {'state': 'waiting', 'runs': []})
                print(f'  {name:12} {mine["state"]:8} {mine["runs"][-1] if mine["runs"] else ""}')
        return
    STATE.mkdir(parents=True, exist_ok=True)
    if (STATE / '.pause').exists():
        return  # trees paused (results/trees/.pause), e.g. while the lab is rewired
    with open(STATE / '.lock', 'w') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return  # another conductor is at work
        config = preflight.load(args.hosts)
        # `text` is fit to publish; `detail` (an error from a host) stays in decisions.jsonl and on this terminal.
        emit = (lambda entry: print(json.dumps({k: v for k, v in entry.items() if k != 'detail'}), flush=True)) if args.json \
            else (lambda entry: print(entry['text'] + (f' ({entry["detail"]})' if entry.get('detail') else ''), flush=True))
        conductor = Conductor(config, emit)
        for tree in trees:
            try:
                conductor.step(tree)
            except (TreeError, plan.SpecError, subprocess.CalledProcessError, SystemExit, OSError) as error:
                emit({'utc': stamp(), 'tree': tree['id'], 'kind': 'warning', 'node': None,
                      'text': 'could not advance this pass; will try again', 'detail': str(error)[:300]})


if __name__ == '__main__':
    main()
