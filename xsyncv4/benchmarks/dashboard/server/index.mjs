import { createAnalysis } from './analysis.mjs';
// The dashboard's server: runs collector.py, keeps the latest state of every
// runner and host, and pushes it to browsers over a WebSocket. Also serves
// analysed results from benchmarks/results and, after `npm run build`, the page.
// Listens on 127.0.0.1 only: it reads private hosts' state.
import { spawn } from 'node:child_process';
import { createHash, createHmac } from 'node:crypto';
import { homedir } from 'node:os';
import { createReadStream, existsSync, readdirSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createInterface } from 'node:readline';
import { dirname, extname, join, normalize, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { WebSocketServer } from 'ws';
import { runDetail, runsIndex } from './runs.mjs';
import { watchSite } from './site.mjs';
import { readQuestions } from './answers.mjs';
import { createBlockSummaries } from './block-summary.mjs';
import { createPlanner } from './planner.mjs';
import { createCardDescriptions } from './card-descriptions.mjs';
import { adaptExperiment, adaptPayload, adaptState } from '../adapters/xs-lab/index.mjs';
import { createCatalog } from '../adapters/catalog.mjs';
import { pack } from '../schema/codec.mjs';
import { relayTelemetry } from './relay-telemetry.mjs';
import { createHostTelemetry, telemetryTargets } from './telemetry.mjs';
import { mergeTelemetry } from '../schema/telemetry.mjs';
import { validateEnvelope, validateState } from '../schema/validate.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const DASHBOARD = resolve(HERE, '..');
const RESULTS = process.env.XSDASH_RESULTS || resolve(DASHBOARD, '..', 'results');
// The live tree specs the conductor loads. A tree whose spec is gone (retired) is shown below the
// active ones; results/trees keeps a retired tree's last view.json, so the feed still carries it.
const TREES = resolve(DASHBOARD, '..', 'experiments', 'trees');
const DIST = join(DASHBOARD, 'dist');
const PORT = Number(process.env.XSDASH_PORT || 8787);
const INTERVAL = process.env.XSDASH_INTERVAL || '5';
const collectorArgv = process.env.XSDASH_COLLECTOR_ARGV ? JSON.parse(process.env.XSDASH_COLLECTOR_ARGV)
  : ['python3', join(DASHBOARD, 'collector.py'), '--interval', INTERVAL];
if (!Array.isArray(collectorArgv) || !collectorArgv.length || collectorArgv.some((v) => typeof v !== 'string' || !v)) throw new Error('XSDASH_COLLECTOR_ARGV must be a nonempty JSON array of command arguments');

const state = { site: null, config: null, runners: {}, hosts: {}, results: [], runs: [], trees: [], events: [], speed: {}, link: {}, telemetry: {}, questions: {}, specs: {}, started: Date.now() / 1000 };
const SPEED_HISTORY = 90; // seconds of per-interface rates kept for the sparklines
const MAX_EVENTS = 200;
const catalog = createCatalog(RESULTS, process.env.XSDASH_RUNS_FILE);
let modelRuns = [];
function modelState() { return validateState({ ...adaptState({ ...state, runs: [] }), runs: modelRuns }); }
function modelPayload(payload) {
  if (payload.type === 'state') return { schemaVersion: 1, type: 'state', state: modelState() };
  if (payload.type === 'update' && payload.message.type === 'runs') return { schemaVersion: 1, type: 'update', message: { type: 'runs', runs: modelRuns } };
  return adaptPayload(payload, state);
}

function event(kind, driver, text, extra = {}) {
  const entry = { utc: Date.now() / 1000, kind, driver, text, ...extra };
  state.events.unshift(entry);
  state.events.length = Math.min(state.events.length, MAX_EVENTS);
  broadcast({ type: 'event', event: entry });
}

// Notice what changed between two snapshots of one runner, as events.
function compare(driver, before, after) {
  const was = before?.snapshot?.runner, now = after?.snapshot?.runner;
  if (before && before.ok !== after.ok) event(after.ok ? 'reachable' : 'unreachable', driver, after.ok ? 'reachable again' : `unreachable: ${after.error}`);
  if (!was || !now) return;
  if (was.state !== now.state && ['halted', 'paused', 'stopped', 'idle'].includes(now.state))
    event(now.state === 'halted' ? 'danger' : 'state', driver, `runner ${now.state}${now.detail ? `: ${now.detail}` : ''}`);
  const seen = new Set((was.recent || []).map((r) => r.run + r.finished_utc));
  for (const done of now.recent || []) {
    if (seen.has(done.run + done.finished_utc)) continue;
    const bad = done.state !== 'complete';
    event(bad ? 'warning' : 'finished', driver, `${done.run.slice(17)} ${done.state}${done.detail ? `: ${done.detail}` : ''}`, { run: done.run });
    collectSoon(driver);
  }
  if (now.current?.run && now.current.run !== was.current?.run) event('started', driver, `started ${now.current.run.slice(17)} (${now.current.lane})`, { run: now.current.run });
}

const hostTelemetry = createHostTelemetry((message) => apply(message));
function apply(message) {
  if (message.type === 'site') state.site = message.site;
  else if (message.type === 'config') {
    // The question each experiment asks rides with the config, which the relay keeps whole.
    message = { ...message, questions: readQuestions(RESULTS) };
    state.config = message;
  }
  else if (message.type === 'runner') {
    // The current experiment's plain-language question, for the card's "What is the question".
    const plan = message.snapshot?.current?.plan;
    if (plan?.experiment) plan.question = readQuestions(RESULTS)[plan.experiment] ?? null;
    // The latest finished block of the current run, with Claude's summary once it is written.
    blockSummaries.observe(message.driver, message);
    if (message.snapshot?.current) message.snapshot.current.block_result = blockSummaries.forRun(message.driver, message.snapshot.current.run);
    // The card's description, written by Claude when the run or the runner's state changes.
    cardDescriptions.observe(message.driver, message);
    const card = cardDescriptions.forDriver(message.driver);
    message.description = card?.text ?? null;
    message.description_by = card?.by ?? null;
    const before = state.runners[message.driver];
    state.runners[message.driver] = message;
    compare(message.driver, before, message);
    if (message.snapshot?.current?.run !== before?.snapshot?.current?.run) queueMicrotask(scanRuns);
  } else if (message.type === 'host') state.hosts[message.host] = message;
  else if (message.type === 'telemetry') {
    validateEnvelope({ schemaVersion: 1, type: 'update', message });
    const { runner, source } = message.series;
    const sources = Object.hasOwn(state.telemetry, runner) ? state.telemetry[runner] : (state.telemetry[runner] = {});
    const before = Object.hasOwn(sources, source) ? sources[source] : undefined;
    message = { ...message, series: mergeTelemetry(before, message.series) };
    sources[source] = message.series;
  }
  else if (message.type === 'speed') {
    const driver = (state.speed[message.driver] ??= {});
    const series = (driver[message.iface] ??= []);
    series.push([message.utc, message.rx_bps, message.tx_bps]);
    if (series.length > SPEED_HISTORY) series.splice(0, series.length - SPEED_HISTORY);
    if (message.link_mbps) (state.link[message.driver] ??= {})[message.iface] = message.link_mbps;
  }
  else if (message.type === 'results') {
    if (state.results.length && message.experiments.length > state.results.length)
      event('results', null, `${message.experiments.length - state.results.length} new analysed experiment(s)`);
    state.results = message.experiments;
  } else if (message.type === 'runs') state.runs = message.runs;
  else if (message.type === 'trees') state.trees = message.trees;
  broadcast({ type: 'update', message });
  if (message.type === 'runner' || message.type === 'host') {
    const host = message.type === 'runner' ? message.driver : message.host;
    const targets = state.config ? telemetryTargets(state.config, host) : message.type === 'runner' ? [host] : [];
    const snapshot = message.type === 'runner' ? message.snapshot?.health?.telemetry : message.telemetry;
    const declared = message.type === 'runner' ? Object.hasOwn(message.snapshot?.health || {}, 'telemetry') : Object.hasOwn(message, 'telemetry');
    for (const runner of targets) if (declared || hostTelemetry.known(runner, host)) hostTelemetry.observe(runner, host, snapshot ?? null, message.utc);
  }
}

// Past runs, from the run directories under benchmarks/results; rescanned each minute
// (unchanged files are not read again).
let runsSeen = '';
function scanRuns() {
  let runs;
  let canonical;
  try {
    const active = Object.values(state.runners).map((r) => r.snapshot?.current?.run).filter(Boolean);
    canonical = catalog.index(active);
    runs = process.env.XSDASH_RUNS_FILE ? [] : runsIndex(RESULTS);
  } catch (error) { console.error(`runs: ${error.message}`); return; }
  const seen = canonical.map((r) => `${r.key}:${r.stamp}`).join('|');
  if (seen === runsSeen) return;
  runsSeen = seen;
  modelRuns = canonical;
  apply({ type: 'runs', utc: Date.now() / 1000, runs });
}

// Latest-block results: numbers at once, Claude's sentences when they arrive (then the card is
// sent again). Kept in experiment-results.md at the repository root.
const blockSummaries = createBlockSummaries({
  markdownFile: resolve(DASHBOARD, '..', '..', 'experiment-results.md'),
  stateFile: join(RESULTS, 'block-results.json'),
  questionOf: (experiment) => readQuestions(RESULTS)[experiment] ?? null,
  onChange: (driver) => { if (state.runners[driver]) apply(state.runners[driver]); },
});

// What each runner card says under its title: the facts Claude writes it from. Only public names
// (the site's labels for hosts and links, and its plain machine notes), never addresses or paths.
function cardFacts(driver, raw) {
  const site = state.site || {}, config = state.config || {}, snap = raw.snapshot || {};
  const current = snap.current, plan = current?.plan || {};
  const runnerState = !raw.ok ? 'unreachable' : !snap.runner ? 'no runner' : snap.runner.paused ? 'paused' : current ? 'running' : 'idle';
  const link = plan.link || (config.drivers?.[driver] || []).find((l) => config.links?.[l]) || null;
  const physical = (id) => config.hosts?.[id]?.telemetry_host || id;
  const machines = [...new Set((config.links?.[link]?.hosts || [driver]).map(physical))]
    .map((id) => ({ name: site.hosts?.[id] || id, about: site.machines?.[id] || null }));
  const node = (state.trees || []).flatMap((t) => t.nodes.map((n) => ({ tree: t, n }))).find(({ n }) => n.runs?.some((r) => r.id === current?.run));
  return { state: runnerState, link: link ? (site.links?.[link] || link) : null, linkMedium: config.links?.[link]?.medium || null, machines,
    experiment: current ? { id: plan.experiment || null, hypothesis: plan.hypothesis || null, question: plan.question || node?.n.question || null,
      tree: node ? { question: node.tree.question, node: node.n.id } : null } : null };
}
const cardDescriptions = createCardDescriptions({
  stateFile: join(RESULTS, 'card-descriptions.json'),
  context: cardFacts,
  onChange: (driver) => { if (state.runners[driver]) apply(state.runners[driver]); },
});

// A finished run's samples are copied back (plan.py collect) a little after it ends, so the Runs
// view, report pages and the cards' "Last experiment" answer have it without a manual collect.
// The runner is reached the way the collector last reached it: directly, or through a jump host.
const LAB = resolve(DASHBOARD, '..', 'lab');
const collecting = new Map();
function labEnv(driver) {
  const routes = driver ? [state.runners[driver]?.route || ''] : Object.values(state.runners).map((r) => r.route || '');
  const via = routes.find((route) => route.startsWith('via '))?.slice(4) || '';
  const names = Object.values(state.config?.hosts || {}).map((host) => host.name).filter(Boolean);
  return { ...process.env, ...(via && names.length ? { XSBENCH_JUMP: `${via}:${names.join(',')}` } : {}) };
}
function collectSoon(driver) {
  if (collecting.has(driver)) return;
  collecting.set(driver, setTimeout(() => {
    const child = spawn('python3', [join(LAB, 'plan.py'), 'collect', '--driver', driver], { env: labEnv(driver), stdio: 'ignore' });
    const done = () => { collecting.delete(driver); scanRuns(); conductSoon(); };
    child.on('exit', done);
    child.on('error', done);
  }, 20_000));
}

// Decision trees (lab/conduct.py, experiments/trees/): after each collect and every five minutes, the
// conductor reads finished tree runs, applies the tree's rules and queues what they choose. Each
// decision it prints (one JSON object a line, text only; host errors stay in its own log) is an event.
let conducting = false;
function conductSoon() {
  if (conducting) return;
  conducting = true;
  const child = spawn('python3', [join(LAB, 'conduct.py'), 'run', '--json'], { env: labEnv(), stdio: ['ignore', 'pipe', 'ignore'] });
  let pending = '';
  child.stdout.on('data', (chunk) => {
    pending += chunk;
    for (let at = pending.indexOf('\n'); at >= 0; at = pending.indexOf('\n')) {
      const line = pending.slice(0, at);
      pending = pending.slice(at + 1);
      try {
        const entry = JSON.parse(line);
        if (typeof entry.text === 'string') event(entry.kind === 'warning' ? 'warning' : 'decision', null, `${entry.tree}: ${entry.text}`, entry.run ? { run: entry.run } : {});
      } catch { /* not a decision line */ }
    }
  });
  const done = () => { conducting = false; };
  child.on('exit', done);
  child.on('error', done);
}
setInterval(conductSoon, 5 * 60_000);

// The trees as conduct.py last exported them (results/trees/TREE/view.json), sent when one changes.
let treesSeen = '';
function scanTrees() {
  const trees = [];
  try {
    for (const name of readdirSync(join(RESULTS, 'trees'), { withFileTypes: true })) {
      if (!name.isDirectory()) continue;
      try {
        const tree = JSON.parse(readFileSync(join(RESULTS, 'trees', name.name, 'view.json'), 'utf8'));
        tree.active = existsSync(join(TREES, `${name.name}.toml`)); // retired trees have gone to experiments/trees/retired
        trees.push(tree);
      } catch { /* not exported yet */ }
    }
  } catch { return; }
  trees.sort((a, b) => String(a.id).localeCompare(String(b.id)));
  const seen = JSON.stringify(trees);
  if (seen === treesSeen) return;
  treesSeen = seen;
  apply({ type: 'trees', trees });
}
setInterval(scanTrees, 15_000);
setTimeout(scanTrees, 2_000);

// questions.toml and the experiment specs are re-read with each scan; a change updates the state
// (specs and questions ride in the model, so a fresh connection shows an experiment's plan).
let questionsSeen = '';
function refreshQuestions() {
  const questions = readQuestions(RESULTS);
  const specs = readSpecs();
  state.questions = questions;
  state.specs = specs;
  const text = JSON.stringify([questions, specs]);
  if (text === questionsSeen) return;
  questionsSeen = text;
  if (state.config) apply({ ...state.config, type: 'config' });
}

// The experiment specs (benchmarks/experiments/*.toml): each one's question and how it measures.
// Read with a small TOML subset parser (the specs use strings, numbers, booleans and arrays of
// strings under [arms.*] and [matrix]), cached by mtime so a change is picked up within a scan.
let specsCache = { stamp: '', map: {} };
function readSpecs() {
  const dir = resolve(DASHBOARD, '..', 'experiments');
  let files;
  try { files = readdirSync(dir).filter((f) => f.endsWith('.toml')).sort(); } catch { return specsCache.map; }
  const stamp = files.map((f) => `${f}:${statSync(join(dir, f)).mtimeMs}`).join('|');
  if (stamp === specsCache.stamp) return specsCache.map;
  const map = {};
  for (const file of files) {
    try { const spec = parseSpec(readFileSync(join(dir, file), 'utf8')); if (spec.id) map[spec.id] = spec; } catch { /* a spec that will not parse is skipped */ }
  }
  specsCache = { stamp, map };
  return map;
}

function stripComment(line) {
  let out = '', quote = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (c === '"' && line[i - 1] !== '\\') quote = !quote;
    if (c === '#' && !quote) break;
    out += c;
  }
  return out;
}

function tomlValue(text) {
  if (text.startsWith('[')) { const inner = text.slice(1, text.lastIndexOf(']')).trim(); return inner ? inner.split(',').map((part) => tomlValue(part.trim())) : []; }
  if (text.startsWith('"')) { try { return JSON.parse(text); } catch { return text.replace(/^"|"$/g, ''); } }
  if (text === 'true') return true;
  if (text === 'false') return false;
  const n = Number(text);
  return Number.isNaN(n) ? text : n;
}

function parseSpec(text) {
  const doc = {};
  let table = doc;
  for (const raw of text.split('\n')) {
    const line = stripComment(raw).trim();
    if (!line) continue;
    const header = line.match(/^\[([^\]]+)\]/);
    if (header) { table = doc; for (const key of header[1].split('.')) table = (table[key.trim()] ??= {}); continue; }
    const pair = line.match(/^([A-Za-z0-9_.-]+)\s*=\s*(.+)$/);
    if (pair) table[pair[1]] = tomlValue(pair[2].trim());
  }
  const m = doc.matrix || {};
  return { id: doc.id ?? null, kind: doc.kind ?? null, hypothesis: doc.hypothesis ?? null, primary: doc.primary ?? null,
    delta: typeof doc.delta === 'number' ? doc.delta : null, blocks: typeof doc.blocks === 'number' ? doc.blocks : null, control: doc.control ?? null,
    arms: Object.entries(doc.arms || {}).map(([name, arm]) => ({ name, tool: arm.tool ?? null, flags: arm.flags || [], rev: arm.rev ?? null })),
    matrix: { link: m.link ?? null, corpus: m.corpus || [], scenario: m.scenario || [], direction: m.direction || [], client: m.client || [], cache: m.cache || [] } };
}

let collector;
function startCollector() {
  collector = spawn(collectorArgv[0], collectorArgv.slice(1), { stdio: ['ignore', 'pipe', 'inherit'] });
  createInterface({ input: collector.stdout }).on('line', (line) => {
    try { apply(JSON.parse(line)); } catch (error) { console.error('bad collector line', error.message); }
  });
  collector.on('exit', (code) => {
    console.error(`collector exited ${code}; restarting in 5 s`);
    event('danger', null, `collector exited ${code}; restarting`);
    setTimeout(startCollector, 5000);
  });
}

// --- WebSocket --------------------------------------------------------------
const sockets = new Set();
function broadcast(payload) {
  let model;
  try { model = modelPayload(payload); } catch (error) { console.error(`schema: ${error.message}`); }
  const text = JSON.stringify(payload), canonical = model && JSON.stringify(model);
  for (const socket of sockets) if (socket.readyState === 1) {
    if (!socket.canonical) socket.send(text);
    else if (canonical) socket.send(canonical);
  }
  relay?.queue(model ? { ...payload, model } : payload);
}

// --- the relay: push-only copy of everything to dashboard.mk7s.dev -------------------
// Configured by ~/.config/xsdash/relay.json, {"url": "https://dashboard.mk7s.dev", "secret": "..."},
// kept outside the repository. Nothing on the relay can call back into this machine.
// What leaves this machine is scrubbed first: no usernames or home paths, no addresses,
// no SSH routes or error text, no process ids or host roots. Numbers and names stay.
const DROP = new Set(['route', 'root', 'pid', 'runner_path']);
function scrubText(text) {
  return text
    .replace(/\/(?:Users|home)\/[^/\s"'`]+/g, '~')
    .replace(/\b[\w.+-]+@[\w.-]+\b/g, '[host]')
    .replace(/\b\d{1,3}(?:\.\d{1,3}){3}\b/g, '[address]')
    .replace(/\bfe80:[0-9a-f:%\w]*/gi, '[address]');
}
function scrub(value, key) {
  if (typeof value === 'string') {
    if (key === 'error') return 'unreachable';
    if (key === 'runner' && /[/\\]/.test(value)) return undefined;
    return scrubText(value);
  }
  if (Array.isArray(value)) return value.map((item) => scrub(item));
  if (value && typeof value === 'object') {
    const out = {};
    for (const [k, v] of Object.entries(value)) {
      if (DROP.has(k)) continue;
      const cleaned = scrub(v, k);
      if (cleaned !== undefined) out[k] = cleaned;
    }
    return out;
  }
  return value;
}

const RELAY_FILE = process.env.XSDASH_RELAY_FILE || join(homedir(), '.config', 'xsdash', 'relay.json');
const relay = (() => {
  let settings;
  try { settings = JSON.parse(readFileSync(RELAY_FILE, 'utf8')); } catch { return null; }
  if (!settings.url || !settings.secret) return null;
  const endpoint = new URL('/ingest', settings.url).toString();
  let pending = [], failures = 0, lastFull = 0, supportsLiveMetrics = false, supportsAnalysisArchive = false;
  // Restored from the ledger (below) so a restart does not push every document again.
  const savedLedger = readMaybe(join(RESULTS, 'relay-pushed.json')) || {};
  // With no ledger (a new controller), what exists now is taken as already on the relay, which has
  // stored it on earlier days: only documents that change from here on are sent.
  let baseline = !existsSync(join(RESULTS, 'relay-pushed.json'));
  const pushed = new Map(Object.entries(savedLedger.pushed || {})); // experiment key -> mtime pushed
  const pushedModels = new Map(Object.entries(savedLedger.pushedModels || {}));
  async function post(messages) {
    messages = relayTelemetry(messages, supportsLiveMetrics);
    if (!messages.length) return false;
    const body = JSON.stringify({ sent: Date.now(), messages: scrub(messages) });
    const stamp = String(Date.now());
    const signature = createHmac('sha256', settings.secret).update(`${stamp}.${body}`).digest('hex');
    // A push that hangs is abandoned after half a minute rather than held, with its body, forever.
    const response = await fetch(endpoint, { method: 'POST', body, signal: AbortSignal.timeout(30_000), headers: { 'content-type': 'application/json', 'x-timestamp': stamp, 'x-signature': signature } });
    if (!response.ok) throw new Error(`${response.status} ${await response.text()}`.slice(0, 200));
    supportsLiveMetrics = response.headers.get('x-dashboard-live-metrics') === '1';
    supportsAnalysisArchive = response.headers.get('x-dashboard-analysis-archive') === '1';
    // A relay that restarted (a deploy, an eviction) asks for a full snapshot rather than waiting five minutes.
    if (response.headers.get('x-dashboard-needs-snapshot') === '1') lastFull = 0;
    // The relay could not store a document (its daily write quota): leave it unrecorded and try again later.
    if (response.headers.get('x-dashboard-unsaved') === '1') throw new Error('the relay could not store it (storage quota)');
    return response.headers.get('x-dashboard-schema') === '1';
  }
  let flushing = false;
  async function flush() {
    // One push at a time: while one is pending, updates wait for the next tick instead of
    // stacking up full snapshots in memory behind a slow or failing relay.
    if (flushing) return;
    flushing = true;
    try { await flushOnce(); } finally { flushing = false; }
  }
  async function flushOnce() {
    const now = Date.now();
    let messages = pending;
    pending = [];
    // A full snapshot every five minutes, and after any failure, so a fresh relay catches up.
    // After two refusals in a row the snapshot goes without the decision trees, so a relay still
    // running an older schema (a Durable Object outlives a deploy until it is idle) keeps the
    // rest of the site live; they return with the next accepted push.
    const bare = failures >= 2;
    if (bare) messages = messages.filter((m) => m.type !== 'trees');
    if (now - lastFull > 300_000 || failures) {
      let model;
      try { model = modelState(); } catch (error) { console.error(`schema snapshot: ${error.message}`); }
      if (bare && failures === 2) console.error('relay: sending without the decision trees until a push is accepted');
      const trimmed = bare ? { trees: undefined } : {};
      messages = [{ type: 'state', state: { ...state, ...trimmed, ...(model ? { model: { ...model, ...trimmed } } : {}) } }, ...messages.filter((m) => m.type === 'event')];
    }
    if (!messages.length) return;
    try {
      await post(messages);
      if (messages[0].type === 'state') lastFull = now;
      if (failures) console.log('relay: pushing again');
      if (failures >= 2) treesSeen = ''; // send the trees again now the relay accepts pushes
      failures = 0;
    } catch (error) {
      if (!failures++) console.error(`relay: push failed (${error.message}); retrying with a full snapshot`);
    }
  }
  // What the relay already holds, kept on disk: the relay stores every document it is sent, and its
  // storage writes are a daily quota, so a restart of this server must not send everything again.
  const ledgerFile = join(RESULTS, 'relay-pushed.json');
  const restore = (name) => new Map(Object.entries(savedLedger[name] || {}));
  let ledgerDirty = false;
  function remember(map, key, value) { map.set(key, value); ledgerDirty = true; }
  function saveLedger() {
    if (!ledgerDirty) return;
    ledgerDirty = false;
    const out = { pushed: Object.fromEntries(pushed), pushedModels: Object.fromEntries(pushedModels), pushedRuns: Object.fromEntries(pushedRuns),
      pushedRunModels: Object.fromEntries(pushedRunModels), pushedAnalysis: Object.fromEntries(pushedAnalysis), runPushedAt: Object.fromEntries(runPushedAt) };
    try { writeFileSync(`${ledgerFile}.tmp`, JSON.stringify(out)); renameSync(`${ledgerFile}.tmp`, ledgerFile); } catch (error) { console.error(`relay ledger: ${error.message}`); }
  }
  async function pushResults() {
    let acceptsModels = true;
    if (baseline) {
      if (!state.results.length || !state.runs.length) return;  // wait for the first scan
      for (const entry of state.results) { remember(pushed, `${entry.group}/${entry.experiment}`, entry.mtime); remember(pushedModels, `${entry.group}/${entry.experiment}`, entry.mtime); }
      for (const entry of state.runs) { remember(pushedRuns, entry.key, entry.stamp); remember(runPushedAt, entry.key, Date.now()); }
      for (const entry of modelRuns) remember(pushedRunModels, entry.key, entry.stamp);
      for (const report of analysis.documents()) remember(pushedAnalysis, report.id, createHash('sha256').update(JSON.stringify(report)).digest('hex'));
      baseline = false;
      saveLedger();
      console.log('relay: no ledger; took the current documents as already pushed');
      return;
    }
    for (const entry of state.results) {
      const key = `${entry.group}/${entry.experiment}`;
      if (pushed.get(key) === entry.mtime && (!acceptsModels || pushedModels.get(key) === entry.mtime)) continue;
      const detail = experiment(entry.group, entry.experiment);
      if (!detail) continue;
      const trimmed = { ...detail, summary: null,
        effects: detail.effects.map(({ cell_id, corpus, scenario, sender, receiver, arm, control, metric, primary, n_blocks, ratio, lo, hi, p, p_holm, verdict, kind }) =>
          ({ cell_id, corpus, scenario, sender, receiver, arm, control, metric, primary, n_blocks, ratio, lo, hi, p, p_holm, verdict, kind })),
        absolutes: detail.absolutes };
      try {
        if (pushed.get(key) !== entry.mtime) { await post([{ type: 'experiment', key, detail: trimmed }]); remember(pushed, key, entry.mtime); }
        if (acceptsModels && pushedModels.get(key) !== entry.mtime) {
          acceptsModels = await post([{ type: 'experiment-model', key, detail: await pack(scrub(adaptExperiment(detail))) }]);
          if (acceptsModels) remember(pushedModels, key, entry.mtime);
        }
      }
      catch (error) { console.error(`relay: could not push ${key}: ${error.message}`); saveLedger(); return; }
    }
    saveLedger();
  }
  // Batch live updates twice as often: 57,600 scheduled pushes per day when data keeps arriving.
  setInterval(flush, 1500);
  // Each past run's samples, once per change, for the Runs view.
  const pushedRuns = restore('pushedRuns');
  const pushedRunModels = restore('pushedRunModels');
  // A run still taking samples changes every few minutes; its page is refreshed at most every half hour,
  // and it gets its final version within half an hour of finishing.
  const runPushedAt = restore('runPushedAt');
  const RUN_REFRESH_MS = 30 * 60_000;
  const recent = (key) => pushedRuns.has(key) && Date.now() - (runPushedAt.get(key) || 0) < RUN_REFRESH_MS;
  async function pushRuns() {
    if (baseline) return;
    for (const entry of state.runs) {
      if (pushedRuns.get(entry.key) === entry.stamp || recent(entry.key)) continue;
      const detail = runDetail(RESULTS, entry.key);
      if (!detail) continue;
      try { await post([{ type: 'run', key: entry.key, detail }]); remember(pushedRuns, entry.key, entry.stamp); remember(runPushedAt, entry.key, Date.now()); }
      catch (error) { console.error(`relay: could not push run ${entry.key}: ${error.message}`); saveLedger(); return; }
    }
    for (const entry of modelRuns) {
      if (pushedRunModels.get(entry.key) === entry.stamp || (pushedRunModels.has(entry.key) && recent(entry.key))) continue;
      try {
        const detail = catalog.run(entry.key);
        if (!detail) continue;
        if (await post([{ type: 'run-model', key: entry.key, detail: await pack(scrub(detail)) }])) remember(pushedRunModels, entry.key, entry.stamp);
        else { saveLedger(); return; }
      } catch (error) { console.error(`relay: could not push schema run ${entry.key}: ${error.message}`); saveLedger(); return; }
    }
    saveLedger();
  }
  const pushedAnalysis = restore('pushedAnalysis');
  async function pushAnalysisArchive() {
    if (baseline) return;
    for (const report of analysis.documents()) {
      const stamp = createHash('sha256').update(JSON.stringify(report)).digest('hex');
      if (pushedAnalysis.get(report.id) === stamp) continue;
      try {
        await post([{ type: 'analysis-report', key: report.id, detail: await pack(report) }]);
        if (!supportsAnalysisArchive) return; // retry when the Durable Object has upgraded
        remember(pushedAnalysis, report.id, stamp);
      } catch (error) { console.error(`analysis archive: ${error.message}`); saveLedger(); return; }
    }
    saveLedger();
  }
  setTimeout(pushAnalysisArchive, 5000);
  setInterval(pushAnalysisArchive, 60000);
  setInterval(pushResults, 60_000);
  setTimeout(pushResults, 10_000);
  setInterval(pushRuns, 60_000);
  setTimeout(pushRuns, 15_000);
  console.log(`relay: pushing to ${endpoint}`);
  return { queue(payload) { if (pending.length < 2000) pending.push(payload); } };
})();

// --- HTTP: results and the built page --------------------------------------
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.json': 'application/json',
  '.woff2': 'font/woff2', '.png': 'image/png', '.map': 'application/json' };

function readMaybe(path) {
  try { return JSON.parse(readFileSync(path, 'utf8')); } catch { return null; }
}

function experiment(group, name) {
  if (!/^[A-Za-z0-9_-]+$/.test(group) || !/^[A-Za-z0-9_.-]+$/.test(name)) return null;
  const directory = join(RESULTS, group, name);
  if (!existsSync(join(directory, 'analysis'))) return null;
  let report = null;
  try { report = readFileSync(join(directory, 'report.md'), 'utf8'); } catch {}
  return {
    group, name,
    effects: readMaybe(join(directory, 'analysis', 'effects.json')) || [],
    absolutes: readMaybe(join(directory, 'analysis', 'absolutes.json')) || [],
    summary: readMaybe(join(directory, 'analysis', 'summary.json')),
    report,
  };
}

const analysis = createAnalysis({ results: RESULTS,
  developmentFile: process.env.XSDASH_DEVELOPMENT_FILE || resolve(DASHBOARD, '..', '..', 'development.md'),
  beforeGenerate: async () => {
    // Include partially completed experiments, not just runs already collected on exit.
    await Promise.all(Object.keys(state.runners).map(driver => new Promise((resolve, reject) => {
      const child = spawn('python3', [join(LAB, 'plan.py'), 'collect', '--driver', driver], { env: labEnv(driver), stdio: 'ignore', timeout: 120000 });
      child.on('error', reject);
      child.on('exit', code => code === 0 ? resolve() : reject(new Error('Analysis evidence collection failed')));
    })));
  }, onChange(value) { state.analysis = value; relay?.queue({ type: 'analysis', detail: value }); } });
state.analysis = analysis.state();

// Every six hours Claude chooses the next six hours of experiments; planner.py's gate decides what is queued.
const planner = createPlanner({ results: RESULTS, lab: LAB, env: () => labEnv(), event: (kind, driver, text) => event(kind, driver, text) });

const server = createServer((request, response) => {
  const url = new URL(request.url, 'http://localhost');
  if (url.pathname.startsWith('/api/v1/')) {
    try {
      if (url.pathname === '/api/v1/state') return send(response, 200, modelState());
      if (url.pathname === '/api/v1/run') { const run = catalog.run(url.searchParams.get('key')); return send(response, run ? 200 : 404, run || { error: 'no such run' }); }
      if (url.pathname === '/api/v1/experiment') {
        const raw = experiment(url.searchParams.get('group') || '', url.searchParams.get('name') || '');
        return send(response, raw ? 200 : 404, raw ? adaptExperiment(raw) : { error: 'no such analysed experiment' });
      }
      return send(response, 404, { error: 'no such schema endpoint' });
    } catch (error) { console.error(`schema API: ${error.message}`); return send(response, 422, { error: 'source data failed schema validation; inspect the lab server log' }); }
  }
  if (url.pathname === '/api/analysis') {
    const id = url.searchParams.get('window');
    const value = id ? analysis.document(id) : analysis.state();
    return send(response, value ? 200 : 404, value || { error: 'No analysis for this window.' });
  }
  if (url.pathname === '/api/state') return send(response, 200, state);
  if (url.pathname === '/api/run') {
    const found = runDetail(RESULTS, url.searchParams.get('key'));
    return send(response, found ? 200 : 404, found || { error: 'no such run' });
  }
  if (url.pathname === '/api/experiment') {
    const found = experiment(url.searchParams.get('group') || '', url.searchParams.get('name') || '');
    return send(response, found ? 200 : 404, found || { error: 'no such analysed experiment' });
  }
  // The built page, if there is one; `npm run dev` serves it from Vite instead.
  const relative = normalize(decodeURIComponent(url.pathname)).replace(/^(\.\.[/\\])+/, '');
  let file = join(DIST, relative === '/' ? 'index.html' : relative);
  if (!file.startsWith(DIST) || !existsSync(file) || statSync(file).isDirectory()) file = join(DIST, 'index.html');
  if (!existsSync(file)) return send(response, 404, { error: 'not built: run `npm run build`, or use `npm run dev`' });
  response.writeHead(200, { 'content-type': TYPES[extname(file)] || 'application/octet-stream' });
  createReadStream(file).pipe(response);
});

function send(response, code, body) {
  response.writeHead(code, { 'content-type': 'application/json', 'cache-control': 'no-store' });
  response.end(JSON.stringify(body));
}

const wss = new WebSocketServer({ server, verifyClient: ({ req }) => ['/ws', '/ws/v1'].includes(new URL(req.url, 'http://localhost').pathname) });
wss.on('connection', (socket, request) => {
  socket.canonical = new URL(request.url, 'http://localhost').pathname === '/ws/v1';
  sockets.add(socket);
  try { socket.send(JSON.stringify(socket.canonical ? { schemaVersion: 1, type: 'state', state: modelState() } : { type: 'state', state })); }
  catch (error) { console.error(`schema socket: ${error.message}`); socket.close(1011, 'source data failed schema validation'); }
  socket.on('close', () => sockets.delete(socket));
});

const stopSite = watchSite(process.env.XSDASH_SITE_FILE || join(DASHBOARD, 'site.json'),
  (site) => apply({ type: 'site', site }));
server.listen(PORT, '127.0.0.1', () => {
  console.log(`benchmark dashboard server on http://127.0.0.1:${server.address().port}`);
  if (!process.env.XSDASH_NO_COLLECTOR && !process.env.XSDASH_RUNS_FILE) startCollector();
  if (!process.env.XSDASH_NO_COLLECTOR && !process.env.XSDASH_RUNS_FILE) {
    setTimeout(() => void analysis.tick(), 15000);
    setInterval(() => void analysis.tick(), 60000);
  }
  setTimeout(scanRuns, 2000);
  setInterval(scanRuns, 60_000);
  setInterval(refreshQuestions, 60_000);
  refreshQuestions();   // load questions and specs at startup, not only on the first interval
});
process.on('SIGINT', () => { stopSite(); collector?.kill(); process.exit(0); });
process.on('SIGTERM', () => { stopSite(); collector?.kill(); process.exit(0); });
