// The xs lab boundary. Only this adapter knows the harness's plans, status files,
// column names, cell-id encoding, legacy counter conventions and analysis fields.
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { answerOf, readQuestions } from '../../server/answers.mjs';
import { definitions, derived, measured } from '../../schema/metrics.mjs';
import { validateEnvelope, validateExperiment, validateRun, validateRunIndex, validateState } from '../../schema/validate.mjs';

export const METRIC_IDS = {
  wall_s: 'duration', wall_seconds: 'duration', durable_s: 'settledDuration', sync_s: 'flushDuration',
  client_cpu_s: 'clientCpu', peer_cpu_s: 'peerCpu', client_rss: 'clientMemory', peer_rss: 'peerMemory',
  wire: 'wireRatio', gbps: 'throughput', network_mbps: 'networkRate', rx_mbps: 'receiveRate', tx_mbps: 'sendRate',
};
const metricId = (id) => (Object.hasOwn(METRIC_IDS, id) ? METRIC_IDS[id] : id) || 'unknownPrimary';
const SAMPLE_METRICS = ['duration', 'settledDuration', 'flushDuration', 'clientCpu', 'peerCpu', 'clientMemory', 'peerMemory',
  'bytes', 'files', 'throughput', 'fileRate', 'wireBytes', 'wireRatio', 'wireRate', 'compressionRatio', 'retransmits'];
const FACTORS = ['corpus', 'scenario', 'sender', 'receiver', 'client', 'link', 'cache'];
const nullableText = (v) => typeof v === 'string' && v.trim() ? v : null;
const timestamp = (value) => {
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  const n = typeof value === 'string' ? Date.parse(value) / 1000 : NaN;
  return Number.isFinite(n) ? n : null;
};
const integer = (v) => Number.isInteger(v) && v >= 0 ? v : null;
const unique = (xs) => [...new Set(xs.filter((x) => typeof x === 'string' && x))];
const numeric = (value, reason = 'not collected') => measured(typeof value === 'number' && value >= 0 ? value : null, reason);
function cpu(side) {
  if (!side || !Number.isFinite(side.user_seconds) || !Number.isFinite(side.system_seconds)) return measured(null, 'CPU user and system time were not both collected');
  return numeric(side.user_seconds + side.system_seconds);
}
function memory(value) { return derived([numeric(value)], (v) => v / 2 ** 20); }
function wire(record) {
  const values = [record.wire?.sender_tx_bytes, record.wire?.receiver_rx_bytes];
  const positive = values.find((v) => typeof v === 'number' && v > 0 && Number.isFinite(v));
  if (positive !== undefined) return measured(positive);
  if (record.wire?.available === true && values.some((v) => v === 0)) return measured(0);
  return measured(null, values.some((v) => v === 0) ? 'legacy zero counters do not distinguish unavailable counters from measured zero' : 'interface byte counters were not collected');
}
function factors(record = {}, id = '') {
  const selected = Object.fromEntries(FACTORS.filter((k) => typeof record[k] === 'string' && record[k]).map((k) => [k, record[k]]));
  // Older live probes send only the encoded cell id, not the factor object.
  if (!Object.keys(selected).length && id) {
    const [corpus, scenario, direction, client, cache] = id.split('.');
    const [sender, receiver] = (direction || '').split('-');
    for (const [k, v] of Object.entries({ corpus, scenario, sender, receiver, client, cache })) if (v) selected[k] = v;
  }
  return selected;
}
function values(record, primary, slim = false) {
  const out = {
    duration: numeric(record.wall_s), settledDuration: numeric(record.durable_s), flushDuration: numeric(record.sync_s),
    clientCpu: slim ? numeric(record.client_cpu) : cpu(record.client), peerCpu: slim ? numeric(record.peer_cpu) : cpu(record.peer),
    clientMemory: memory(slim ? record.client_rss : record.client?.max_rss_bytes), peerMemory: memory(slim ? record.peer_rss : record.peer?.max_rss_bytes),
    bytes: numeric(slim ? record.bytes : record.corpus_bytes), files: numeric(record.corpus_files), wireBytes: wire(record),
    retransmits: record.wire?.available === true || (record.wire?.sender_tx_bytes > 0)
      ? numeric(record.wire?.sender_retransmits) : measured(null, 'sender TCP counter availability was not recorded'),
  };
  if (!Object.hasOwn(out, primary)) out[primary] = measured(null, 'declared primary metric is not recognized or was not recorded');
  const logicalBytes = record.update ? numeric(record.update.selected_bytes) : out.bytes;
  const logicalFiles = record.update ? numeric(record.update.changed_files) : out.files;
  out.throughput = derived([logicalBytes, out[primary]], (b, t) => t > 0 ? b * 8 / t / 1e9 : NaN, 'logical transfer size or a positive primary time is unavailable');
  out.fileRate = derived([logicalFiles, out[primary]], (n, t) => t > 0 ? n / t : NaN, 'changed-file count or a positive primary time is unavailable');
  out.wireRatio = derived([out.wireBytes, logicalBytes], (w, b) => b > 0 ? w / b : NaN, 'wire bytes or a positive logical transfer size is unavailable');
  out.compressionRatio = record.update ? measured(null, 'incremental reuse and compression cannot be separated from wire totals')
    : derived([out.bytes, out.wireBytes], (b, w) => w > 0 ? b / w : NaN, 'corpus bytes or positive wire bytes are unavailable');
  out.wireRate = derived([out.wireBytes, out.duration], (w, t) => t > 0 ? w * 8 / t / 1e9 : NaN, 'wire bytes or a positive elapsed time is unavailable');
  return out;
}
function sample(record, i, key, primary, slim = false) {
  const valid = record.valid === true;
  return { id: `${key}#${i}`, cell: record.cell_id || record.cell, arm: record.arm,
    block: integer(record.block), attempt: integer(record.attempt), position: integer(record.position),
    utc: timestamp(slim ? record.utc : record.utc_start), valid,
    voidReason: valid ? null : nullableText(record.void_reason || record.void) || 'sample was not marked valid',
    control: record.control === true, revision: nullableText(record.rev), metrics: values(record, primary, slim) };
}
function design(plan = {}) {
  return { primaryMetric: metricId(plan.primary), controlArm: nullableText(plan.control), delta: Number.isFinite(plan.delta) ? plan.delta : null,
    parameters: { kind: nullableText(plan.kind), blocks: Array.isArray(plan.blocks) ? plan.blocks.length : null, seed: Number.isFinite(plan.seed) ? plan.seed : null } };
}
function cell(id, raw, samples) {
  const records = samples.filter((s) => s.cell === id);
  const firstKnown = (key) => records.map((s) => s.metrics[key]).find((m) => m.value !== null) || measured(null, 'corpus metadata was not recorded');
  return { id, factors: factors(raw, id), metrics: { bytes: firstKnown('bytes'), files: firstKnown('files') } };
}
function factorIndex(cells) {
  const out = {};
  for (const c of cells) for (const [key, value] of Object.entries(c.factors)) (out[key] ??= new Set()).add(value);
  return Object.fromEntries(Object.entries(out).map(([key, values]) => [key, [...values].sort()]));
}
function readJson(file) {
  try { return JSON.parse(readFileSync(file, 'utf8')); }
  catch (error) { if (error.code === 'ENOENT') return null; throw new Error(`${file}: ${error.message}`); }
}
export function readSampleLog(file) {
  let content;
  try { content = readFileSync(file, 'utf8'); } catch (error) { if (error.code === 'ENOENT') return { records: [], diagnostics: [] }; throw error; }
  const lines = content.split('\n'), records = [], diagnostics = [];
  lines.forEach((line, i) => {
    if (!line.trim()) return;
    try { records.push(JSON.parse(line)); }
    catch (error) {
      if (i === lines.length - 1 && !content.endsWith('\n')) diagnostics.push('sample log ends with an incomplete record; waiting for the writer');
      else throw new Error(`${file}:${i + 1}: invalid sample JSON`);
    }
  });
  return { records, diagnostics };
}

export function adaptRun({ key, plan = {}, status = {}, records = [], metadata = {}, stamp = 'imported', diagnostics = [] }) {
  const [group, experiment, run] = key.split('/');
  const d = design(plan), metrics = definitions(unique([...SAMPLE_METRICS, d.primaryMetric]));
  const samples = records.map((r, i) => sample(r, i, key, d.primaryMetric));
  const armMap = new Map((plan.arms || []).map((a) => [a.name, { name: a.name, tool: nullableText(a.tool), parameters: { flags: Array.isArray(a.flags) ? a.flags.filter((v) => typeof v === 'string') : [] } }]));
  const cellMap = new Map((plan.cells || []).map((c) => [c.id, c]));
  for (const r of records) {
    if (!armMap.has(r.arm)) armMap.set(r.arm, { name: r.arm, tool: nullableText(r.tool), parameters: { flags: Array.isArray(r.flags) ? r.flags.filter((v) => typeof v === 'string') : [] } });
    if (!cellMap.has(r.cell_id)) cellMap.set(r.cell_id, r.cell || {});
  }
  if (d.controlArm && !armMap.has(d.controlArm)) armMap.set(d.controlArm, { name: d.controlArm, tool: null, parameters: {} });
  const cells = [...cellMap].map(([id, raw]) => {
    const result = cell(id, raw, samples), corpus = plan.corpora?.[raw.corpus];
    // The pinned corpus is known before the first sample has completed.
    if (result.metrics.bytes.value === null && corpus?.bytes != null) result.metrics.bytes = numeric(corpus.bytes);
    if (result.metrics.files.value === null && corpus?.files != null) result.metrics.files = numeric(corpus.files);
    return result;
  });
  const utcs = samples.map((s) => s.utc).filter((v) => v !== null);
  const links = unique(cells.map((c) => c.factors.link));
  const floors = links.map((id) => plan.links?.[id]?.min_speed_mbps).filter((v) => Number.isFinite(v) && v > 0);
  const valid = samples.filter((s) => s.valid).length;
  const result = { schemaVersion: 1, key, group, experiment, run, kind: nullableText(plan.kind), hypothesis: nullableText(plan.hypothesis),
    design: d, driver: nullableText(plan.driver), hosts: unique([...Object.keys(plan.hosts || {}), ...cells.flatMap((c) => [c.factors.sender, c.factors.receiver])]),
    links, linkRate: measured(floors.length ? Math.max(...floors) : null, 'minimum link speed was not recorded'),
    started: timestamp(metadata.started_utc) ?? (utcs.length ? Math.min(...utcs) : null),
    ended: timestamp(metadata.ended_utc) ?? (['complete', 'stopped', 'failed'].includes(status.state) ? timestamp(status.utc) : null),
    sampleCount: samples.length, valid, voided: samples.length - valid,
    planned: integer(status.samples_planned) ?? (Array.isArray(plan.blocks) && Array.isArray(plan.arms) ? plan.blocks.length * plan.arms.length : null),
    state: nullableText(status.state), arms: [...armMap.values()], cells, factors: factorIndex(cells), stamp: String(stamp),
    metrics, samples, configuration: { revisions: unique(records.map((r) => r.rev)), parameters: { specDigest: nullableText(metadata.spec_sha256 || records[0]?.spec_sha256) } }, diagnostics };
  return validateRun(result);
}
export function readRun(directory, key) {
  const meta = readJson(join(directory, 'run.json')) || {};
  const plan = readJson(join(directory, 'plan.json')) || meta.plan || {};
  const status = readJson(join(directory, 'status.json')) || {};
  const { records, diagnostics } = readSampleLog(join(directory, 'samples.jsonl'));
  const files = ['samples.jsonl', 'plan.json', 'status.json', 'run.json'];
  const stamp = files.map((name) => { try { const s = statSync(join(directory, name)); return `${s.mtimeMs}:${s.size}`; } catch { return '-'; } }).join(':');
  return adaptRun({ key, plan, status, records, metadata: meta, diagnostics, stamp });
}

// Preserve the lab's question/answer copy while feeding the summary helper only
// normalized primary readings: absent durable time cannot fall back to wall time.
export function annotateRun(run, root) {
  run.question = readQuestions(root)[run.experiment] ?? null;
  const cells = new Map(run.cells.map((c, i) => [c.id, i])), arms = new Map(run.arms.map((a, i) => [a.name, i]));
  const columns = { cell: run.samples.map((s) => cells.get(s.cell)), arm: run.samples.map((s) => arms.get(s.arm)),
    valid: run.samples.map((s) => s.valid), [run.design.primaryMetric]: run.samples.map((s) => s.metrics[run.design.primaryMetric].value) };
  run.answer = answerOf({ columns, primary: run.design.primaryMetric, control: run.design.controlArm,
    delta: run.design.delta, cells: run.cells.map((c) => c.factors), arms: run.arms, valid: run.valid }, run.state);
  return run;
}

export function summarize(run) {
  const { metrics, samples, configuration, diagnostics, ...index } = run;
  return validateRunIndex({ ...index, arms: run.arms.map((a) => a.name), cells: run.cells.length });
}
export function adaptIndex(raw) {
  return validateRunIndex({ schemaVersion: 1, key: raw.key, group: raw.group, experiment: raw.experiment, run: raw.run,
    kind: nullableText(raw.kind), hypothesis: nullableText(raw.hypothesis), question: nullableText(raw.question), answer: nullableText(raw.answer),
    design: design(raw), driver: nullableText(raw.driver), hosts: [],
    links: raw.links || [], linkRate: measured(raw.link_mbps, 'minimum link speed was not recorded'),
    started: timestamp(raw.started), ended: raw.state === 'running' ? null : timestamp(raw.ended),
    sampleCount: raw.samples, valid: raw.valid, voided: raw.voided, planned: integer(raw.planned), state: nullableText(raw.state),
    arms: raw.arms || [], factors: { corpus: (raw.corpora || []).filter((v) => typeof v === 'string') }, cells: raw.cells, stamp: String(raw.stamp || raw.samples) });
}
export function adaptExperiment(raw) {
  const effects = raw.effects || [], absolutes = raw.absolutes || [];
  const ids = unique([...effects, ...absolutes].map((e) => metricId(e.metric)));
  const cells = new Map();
  for (const e of [...effects, ...absolutes]) if (!cells.has(e.cell_id)) cells.set(e.cell_id, { id: e.cell_id, factors: factors(e, e.cell_id), metrics: {} });
  const uncertainty = (low, high) => ({ low: measured(low, 'interval was not calculated'), high: measured(high, 'interval was not calculated') });
  return validateExperiment({ schemaVersion: 1, group: raw.group, name: raw.name, metrics: definitions(ids), cells: [...cells.values()],
    comparisons: effects.map((e) => ({ cell: e.cell_id, arm: e.arm, control: e.control, metric: metricId(e.metric), primary: e.primary === true,
      blocks: integer(e.n_blocks), ratio: measured(e.ratio, 'comparison could not be estimated'), interval: uncertainty(e.lo, e.hi),
      verdict: e.verdict, kind: nullableText(e.kind) })),
    absolutes: absolutes.map((a) => ({ cell: a.cell_id, arm: a.arm, metric: metricId(a.metric), blocks: integer(a.n_blocks),
      value: measured(a.geomean, 'absolute value could not be estimated'), interval: uncertainty(a.lo, a.hi) })), report: nullableText(raw.report) });
}
function experimentIndex(raw) {
  const { last_run, ...rest } = raw;
  return { ...rest, metric: metricId(raw.metric), kind: raw.kind || 'analysis', lastRun: nullableText(last_run) };
}
export function adaptHost(raw, id = raw.host, utc = raw.utc ?? Date.now() / 1000) {
  const data = raw.health || raw;
  return { id, utc, reachable: raw.ok !== false, definitions: definitions(['load', 'cpuCount', 'diskFree', 'diskTotal']), metrics: {
    load: numeric(data.load?.[0]), cpuCount: numeric(data.cpus), diskFree: numeric(data.disk_free), diskTotal: numeric(data.disk_total),
  } };
}
export function adaptRunner(raw) {
  const snapshot = raw.snapshot, r = snapshot?.runner, current = snapshot?.current;
  const state = !raw.ok ? 'unreachable' : !r ? 'uninitialized' : !r.alive ? 'stopped' : r.paused ? 'paused' : r.state || 'unknown';
  let job = null;
  if (current) {
    const plan = current.plan || {}, d = design(plan), source = current.status || {};
    const samples = (current.samples || []).map((s, i) => sample(s, i, current.run, d.primaryMetric, true));
    const cellIds = unique([...samples.map((s) => s.cell), ...(current.progress || []).map((p) => p.cell)]);
    const comparisons = (current.progress || []).flatMap((c) => Object.entries(c.arms).filter(([, v]) => v.ratio !== null).map(([arm, v]) => ({
      cell: c.cell, arm, control: d.controlArm || 'unknown control', metric: d.primaryMetric, primary: true, blocks: integer(v.pairs),
      ratio: measured(v.ratio, 'no matched blocks'), interval: { low: measured(null, 'live interval was not calculated'), high: measured(null, 'live interval was not calculated') }, verdict: 'screening', kind: nullableText(plan.kind),
    })));
    job = { id: current.run, experiment: plan.experiment || current.run, kind: plan.kind || 'run', lane: current.lane || 'queue',
      hypothesis: nullableText(plan.hypothesis), question: nullableText(plan.question), link: nullableText(plan.link),
      latestBlock: current.block_result ? { cell: String(current.block_result.cell), block: integer(current.block_result.block),
        numbers: String(current.block_result.numbers), summary: nullableText(current.block_result.summary), by: nullableText(current.block_result.by),
        arms: (current.block_result.arms || []).map((a) => ({ arm: String(a.arm), control: !!a.control, valid: !!a.valid, speed: Number.isFinite(a.speed) ? a.speed : null })),
        soFar: (current.block_result.soFar || []).filter((s) => Number.isFinite(s.speed)).map((s) => ({ arm: String(s.arm), speed: s.speed, blocks: integer(s.blocks) ?? 0 })),
        utc: Number.isFinite(current.block_result.utc) ? current.block_result.utc : null } : null, started: timestamp(current.started_utc), state: source.state || 'unknown', detail: nullableText(source.detail), design: d,
      progress: { done: numeric(source.samples_done, 'runner has not reported sample progress'), planned: numeric(source.samples_planned ?? plan.samples, 'planned sample count is unknown'), valid: numeric(current.valid), voided: numeric(current.voided) },
      metrics: definitions(unique([...SAMPLE_METRICS, d.primaryMetric])), cells: cellIds.map((id) => cell(id, current.samples?.find((s) => s.cell === id)?.factors || {}, samples)), samples, comparisons };
  }
  return { id: raw.driver, utc: raw.utc, links: raw.links || [], reachable: raw.ok === true, state, detail: nullableText(raw.error || r?.detail),
    description: nullableText(raw.description), descriptionBy: nullableText(raw.description_by),
    host: snapshot?.health ? adaptHost(snapshot, raw.driver, raw.utc) : null, current: job,
    queue: (snapshot?.backlog?.pending || []).map((q) => ({ id: q.run, experiment: q.experiment || q.run, kind: q.kind || 'run', lane: 'queue', samples: numeric(q.samples), hours: Array.isArray(q.hours) ? q.hours : null })),
    queueCount: numeric(snapshot?.backlog?.pending_count ?? r?.queue_pending), standingCount: numeric(snapshot?.standing?.pending_count ?? r?.standing_pending),
    recent: (r?.recent || []).map((v) => ({ id: v.run, state: v.state, detail: nullableText(v.detail), ended: timestamp(v.finished_utc) })),
    budgets: unique([...Object.keys(r?.write_budget || {}), ...Object.keys(r?.written_24h || {})]).map((host) => ({ host, used: numeric(r?.written_24h?.[host]), allowance: numeric(r?.write_budget?.[host], 'no allowance was reported') })) };
}
export function adaptEvent(raw) { return { utc: raw.utc, kind: raw.kind, driver: nullableText(raw.driver), text: raw.text, run: nullableText(raw.run) }; }
export function adaptTelemetry(runner, source, series, linkRate) {
  const axis = { mode: 'stepped', min: 0, steps: [1000, 2500, 5000, 10000, 25000, 40000, 100000] };
  if (source === 'disk') {
    // A local link's two drives: rx is what the destination drive wrote, tx what the source drive read.
    return { runner, source, label: 'disk', staleAfter: 5, definitions: definitions(['diskRate', 'diskWriteRate', 'diskReadRate']),
      charts: [{ metric: 'diskRate', series: ['diskWriteRate', 'diskReadRate'], axis }], linkRate: measured(null, 'not a network measurement'),
      points: series.map(([utc, rx, tx]) => ({ utc, metrics: { diskRate: derived([numeric(rx), numeric(tx)], (a, b) => Math.max(a, b) / 1e6),
        diskWriteRate: derived([numeric(rx)], (v) => v / 1e6), diskReadRate: derived([numeric(tx)], (v) => v / 1e6) } })) };
  }
  return { runner, source, label: source, staleAfter: 5, definitions: definitions(['networkRate', 'receiveRate', 'sendRate']),
    charts: [{ metric: 'networkRate', series: ['receiveRate', 'sendRate'], axis }, { metric: 'receiveRate', series: ['receiveRate'], axis }, { metric: 'sendRate', series: ['sendRate'], axis }], linkRate: measured(linkRate, 'negotiated link speed is unknown'),
    points: series.map(([utc, rx, tx]) => ({ utc, metrics: { networkRate: derived([numeric(rx), numeric(tx)], (a, b) => Math.max(a, b) / 1e6), receiveRate: derived([numeric(rx)], (v) => v / 1e6), sendRate: derived([numeric(tx)], (v) => v / 1e6) } })) };
}
function mergeSources(extra, network) {
  const result = { ...network };
  for (const [runner, sources] of Object.entries(extra)) result[runner] = { ...result[runner], ...sources };
  return result;
}
// A decision tree as conduct.py exports it (results/trees/TREE/view.json), with times in seconds.
export function adaptTree(raw) {
  return { id: String(raw.id), active: !!raw.active, question: nullableText(raw.question), start: unique(raw.start || []), startedUtc: timestamp(raw.startedUtc),
    until: timestamp(raw.until), fills: integer(raw.fills) ?? 0,
    nodes: (raw.nodes || []).map((n) => ({ id: String(n.id), kind: ['experiment', 'confirm', 'fill', 'end'].includes(n.kind) ? n.kind : 'experiment',
      experiment: nullableText(n.experiment), hypothesis: nullableText(n.hypothesis), question: nullableText(n.question),
      estimateHours: typeof n.estimateHours === 'number' && Number.isFinite(n.estimateHours) && n.estimateHours >= 0 ? n.estimateHours : null, design: nullableText(n.design), state: nullableText(n.state) || 'waiting',
      runs: (n.runs || []).filter((r) => nullableText(r?.id)).map((r) => ({ id: r.id, key: nullableText(r.key), state: nullableText(r.state) })),
      decision: nullableText(n.decision), decidedUtc: timestamp(n.decidedUtc), start: !!n.start, promote: nullableText(n.promote) })),
    edges: (raw.edges || []).map((e) => ({ from: String(e.from), to: String(e.to), label: nullableText(e.label) || 'next', taken: typeof e.taken === 'boolean' ? e.taken : null })),
    decisions: (raw.decisions || []).filter((d) => nullableText(d?.text) && timestamp(d.utc) !== null)
      .map((d) => ({ utc: timestamp(d.utc), node: nullableText(d.node), kind: nullableText(d.kind) || 'decision', text: d.text })) };
}
export function adaptState(raw) {
  return validateState({ schemaVersion: 1, site: raw.site || null,
    runners: Object.fromEntries(Object.entries(raw.runners || {}).map(([id, r]) => [id, adaptRunner(r)])),
    hosts: Object.fromEntries(Object.entries(raw.hosts || {}).map(([id, h]) => [id, adaptHost(h)])),
    results: (raw.results || []).map(experimentIndex), runs: (raw.runs || []).map(adaptIndex), events: (raw.events || []).map(adaptEvent),
    trees: (raw.trees || []).map(adaptTree),
    telemetry: mergeSources(raw.telemetry || {}, Object.fromEntries(Object.entries(raw.speed || {}).map(([runner, sources]) => [runner, Object.fromEntries(Object.entries(sources).map(([source, points]) => [source, adaptTelemetry(runner, source, points, raw.link?.[runner]?.[source])]))]))), started: raw.started,
    questions: raw.questions || {}, specs: raw.specs || {} });
}
export function adaptPayload(payload, rawState) {
  if (payload.type === 'state') return validateEnvelope({ schemaVersion: 1, type: 'state', state: adaptState(payload.state) });
  if (payload.type === 'event') return validateEnvelope({ schemaVersion: 1, type: 'event', event: adaptEvent(payload.event) });
  const m = payload.message;
  let message;
  if (m.type === 'config') return null; // Collector connection details are not part of the page's schema.
  if (m.type === 'site') message = { type: 'site', site: m.site };
  else if (m.type === 'runner') message = { type: 'runner', runner: adaptRunner(m) };
  else if (m.type === 'host') message = { type: 'host', host: adaptHost(m) };
  else if (m.type === 'runs') message = { type: 'runs', runs: m.runs.map(adaptIndex) };
  else if (m.type === 'results') message = { type: 'results', experiments: m.experiments.map(experimentIndex) };
  else if (m.type === 'telemetry') message = { type: 'telemetry', series: m.series };
  else if (m.type === 'trees') message = { type: 'trees', trees: m.trees.map(adaptTree) };
  else if (m.type === 'speed') message = { type: 'telemetry', series: adaptTelemetry(m.driver, m.iface, rawState.speed[m.driver][m.iface], rawState.link?.[m.driver]?.[m.iface]) };
  else return null;
  return validateEnvelope({ schemaVersion: 1, type: 'update', message });
}

// Includes queued plans with no samples, and older single-file benchmark archives.
export function* runSources(root) {
  function* walk(directory, parts = []) {
    for (const item of readdirSync(directory, { withFileTypes: true })) {
      if (item.isDirectory()) yield* walk(join(directory, item.name), [...parts, item.name]);
      else if (['plan.json', 'samples.jsonl'].includes(item.name) && parts.length === 3) yield { kind: 'directory', key: parts.join('/'), path: directory };
      else if (parts.length === 0 && item.name.endsWith('.json')) {
        const data = readJson(join(directory, item.name));
        if (Array.isArray(data?.records)) yield { kind: 'archive', key: `archive/${item.name.slice(0, -5)}/${item.name.slice(0, -5)}`, path: join(directory, item.name) };
      }
    }
  }
  const seen = new Set();
  for (const source of walk(root)) if (!seen.has(source.key)) { seen.add(source.key); yield source; }
}
export function readArchive(file, key) {
  const raw = readJson(file), timed = raw.records.filter((r) => !r.warmup && (r.run ?? 0) >= 0);
  const ids = (r) => String(r.case || r.scenario || 'benchmark');
  const records = timed.map((r) => ({ arm: String(r.tool || 'command'), tool: nullableText(r.tool), cell_id: ids(r),
    cell: { corpus: ids(r), scenario: String(r.scenario || r.case || 'benchmark'), cache: raw.cache || 'unspecified' },
    block: integer(r.run), attempt: null, position: null, valid: r.verified === true && r.returncode === 0,
    void_reason: r.returncode ? 'command failed' : r.verified !== true ? 'verification was not recorded' : null,
    utc_start: raw.utc, wall_s: r.wall_seconds, client: r,
    corpus_files: null, corpus_bytes: null, rev: null, flags: [] }));
  const names = unique(records.map((r) => r.arm));
  return adaptRun({ key, records, plan: { primary: 'wall_s', kind: 'archive', control: names.includes('rsync') ? 'rsync' : null },
    status: { state: raw.complete === true ? 'complete' : 'recorded', utc: raw.utc }, stamp: String(statSync(file).mtimeMs),
    diagnostics: raw.records.length !== timed.length ? [`${raw.records.length - timed.length} warmup records excluded from timed samples`] : [] });
}
