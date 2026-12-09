import { validateAxis } from './telemetry.mjs';
export class SchemaError extends Error {
  constructor(path, message) { super(`${path}: ${message}`); this.name = 'SchemaError'; }
}
const fail = (path, message) => { throw new SchemaError(path, message); };
function object(v, p) { if (!v || typeof v !== 'object' || Array.isArray(v)) fail(p, 'expected an object'); }
function text(v, p, nullable = false) { if (nullable && v === null) return; if (typeof v !== 'string' || !v.trim()) fail(p, 'expected non-empty text'); }
function number(v, p, nullable = false) { if (nullable && v === null) return; if (typeof v !== 'number' || !Number.isFinite(v)) fail(p, 'expected a finite number'); }
function count(v, p, nullable = false) { if (nullable && v === null) return; number(v, p); if (!Number.isInteger(v) || v < 0) fail(p, 'expected a non-negative integer'); }
function bool(v, p, nullable = false) { if (nullable && v === null) return; if (typeof v !== 'boolean') fail(p, 'expected a boolean'); }
function array(v, p, check) { if (!Array.isArray(v)) fail(p, 'expected an array'); v.forEach((value, i) => check(value, `${p}[${i}]`)); }
function dictionary(v, p, check) { object(v, p); for (const [key, value] of Object.entries(v)) { text(key, p); check(value, `${p}.${key}`); } }
function json(v, p, depth = 0) {
  if (depth > 30) fail(p, 'metadata is too deeply nested');
  if (v === null || typeof v === 'string' || typeof v === 'boolean') return;
  if (typeof v === 'number') return number(v, p);
  if (Array.isArray(v)) return array(v, p, (x, path) => json(x, path, depth + 1));
  dictionary(v, p, (x, path) => json(x, path, depth + 1));
}
function version(v, p) { object(v, p); if (v.schemaVersion !== 1) fail(`${p}.schemaVersion`, 'supported version is 1'); }
export function validateMeasurement(v, p = 'measurement') {
  object(v, p); number(v.value, `${p}.value`, true);
  if (v.value === null) text(v.reason, `${p}.reason`);
  else if (v.reason !== null) fail(`${p}.reason`, 'a recorded value must have a null reason');
  return v;
}
function metricDefinitions(v, p) {
  dictionary(v, p, (d, path) => {
    object(d, path); text(d.label, `${path}.label`); text(d.unit, `${path}.unit`, true); bool(d.higherIsBetter, `${path}.higherIsBetter`, true);
    if (d.unit === null || d.higherIsBetter === null) text(d.reason, `${path}.reason`);
    else if (d.reason !== null) fail(`${path}.reason`, 'known metric metadata must have a null reason');
  });
}
function measurements(v, p, defs, complete = false) {
  dictionary(v, p, validateMeasurement);
  if (defs) {
    for (const id of Object.keys(v)) if (!Object.hasOwn(defs, id)) fail(`${p}.${id}`, 'metric has no definition');
    if (complete) for (const id of Object.keys(defs)) if (!Object.hasOwn(v, id)) fail(`${p}.${id}`, 'missing metric; use null with a reason');
  }
}
function cell(v, p, defs) { object(v, p); text(v.id, `${p}.id`); dictionary(v.factors, `${p}.factors`, text); measurements(v.metrics, `${p}.metrics`, defs); }
function sample(v, p, defs) {
  object(v, p);
  for (const k of ['id', 'cell', 'arm']) text(v[k], `${p}.${k}`);
  for (const k of ['block', 'attempt', 'position']) count(v[k], `${p}.${k}`, true);
  number(v.utc, `${p}.utc`, true); bool(v.valid, `${p}.valid`); bool(v.control, `${p}.control`);
  text(v.revision, `${p}.revision`, true);
  if (v.valid) { if (v.voidReason !== null) fail(`${p}.voidReason`, 'valid samples cannot have a void reason'); }
  else text(v.voidReason, `${p}.voidReason`);
  measurements(v.metrics, `${p}.metrics`, defs);
  for (const id of Object.keys(defs)) if (!Object.hasOwn(v.metrics, id)) fail(`${p}.metrics.${id}`, 'missing metric; use null with a reason');
}
function design(v, p) {
  object(v, p); text(v.primaryMetric, `${p}.primaryMetric`); text(v.controlArm, `${p}.controlArm`, true); number(v.delta, `${p}.delta`, true);
  if (v.delta !== null && v.delta < 0) fail(`${p}.delta`, 'must not be negative');
  object(v.parameters, `${p}.parameters`); json(v.parameters, `${p}.parameters`);
}
function summary(v, p, detail = false) {
  version(v, p);
  for (const k of ['key', 'group', 'experiment', 'run', 'stamp']) text(v[k], `${p}.${k}`);
  if (!/^[A-Za-z0-9_-]+\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(v.key) || v.key !== `${v.group}/${v.experiment}/${v.run}`) fail(`${p}.key`, 'expected matching group/experiment/run identifiers');
  for (const k of ['kind', 'hypothesis', 'driver', 'state']) text(v[k], `${p}.${k}`, true);
  for (const k of ['question', 'answer']) if (v[k] !== undefined) text(v[k], `${p}.${k}`, true);
  design(v.design, `${p}.design`); array(v.hosts, `${p}.hosts`, text); array(v.links, `${p}.links`, text);
  validateMeasurement(v.linkRate, `${p}.linkRate`);
  for (const k of ['started', 'ended']) number(v[k], `${p}.${k}`, true);
  for (const k of ['sampleCount', 'valid', 'voided']) count(v[k], `${p}.${k}`);
  count(v.planned, `${p}.planned`, true);
  if (v.valid + v.voided !== v.sampleCount) fail(p, 'valid and voided counts must add up to sampleCount');
  dictionary(v.factors, `${p}.factors`, (a, path) => array(a, path, text));
  if (!detail) { array(v.arms, `${p}.arms`, text); count(v.cells, `${p}.cells`); }
}
export function validateRunIndex(v, p = 'run') { summary(v, p); return v; }
export function validateRun(v, p = 'run') {
  summary(v, p, true); metricDefinitions(v.metrics, `${p}.metrics`);
  if (!Object.hasOwn(v.metrics, v.design.primaryMetric)) fail(`${p}.design.primaryMetric`, 'metric has no definition');
  array(v.arms, `${p}.arms`, (arm, path) => { object(arm, path); text(arm.name, `${path}.name`); text(arm.tool, `${path}.tool`, true); object(arm.parameters, `${path}.parameters`); json(arm.parameters, `${path}.parameters`); });
  array(v.cells, `${p}.cells`, (c, path) => cell(c, path, v.metrics));
  const arms = new Set(v.arms.map((a) => a.name)), cells = new Set(v.cells.map((c) => c.id)), ids = new Set();
  if (arms.size !== v.arms.length || cells.size !== v.cells.length) fail(p, 'arm and cell identities must be unique');
  if (v.design.controlArm !== null && !arms.has(v.design.controlArm)) fail(`${p}.design.controlArm`, 'unknown control arm');
  array(v.samples, `${p}.samples`, (s, path) => {
    sample(s, path, v.metrics);
    if (!arms.has(s.arm)) fail(`${path}.arm`, 'unknown arm');
    if (!cells.has(s.cell)) fail(`${path}.cell`, 'unknown cell');
    if (ids.has(s.id)) fail(`${path}.id`, 'duplicate sample'); ids.add(s.id);
  });
  if (v.samples.length !== v.sampleCount || v.samples.filter((s) => s.valid).length !== v.valid) fail(p, 'sample counts disagree with samples');
  object(v.configuration, `${p}.configuration`); json(v.configuration, `${p}.configuration`);
  array(v.diagnostics, `${p}.diagnostics`, text);
  return v;
}
function interval(v, p) { object(v, p); validateMeasurement(v.low, `${p}.low`); validateMeasurement(v.high, `${p}.high`); if (v.low.value !== null && v.high.value !== null && v.low.value > v.high.value) fail(p, 'low must not exceed high'); }
function comparison(v, p) {
  object(v, p); for (const k of ['cell', 'arm', 'control', 'metric', 'verdict']) text(v[k], `${p}.${k}`);
  bool(v.primary, `${p}.primary`); count(v.blocks, `${p}.blocks`, true); text(v.kind, `${p}.kind`, true);
  validateMeasurement(v.ratio, `${p}.ratio`); interval(v.interval, `${p}.interval`);
}
export function validateExperiment(v, p = 'experiment') {
  version(v, p); text(v.group, `${p}.group`); text(v.name, `${p}.name`); text(v.report, `${p}.report`, true);
  metricDefinitions(v.metrics, `${p}.metrics`); array(v.cells, `${p}.cells`, (c, path) => cell(c, path, v.metrics));
  const cells = new Set(v.cells.map((c) => c.id));
  const reference = (c, path) => { if (!cells.has(c.cell)) fail(`${path}.cell`, 'unknown cell'); if (!Object.hasOwn(v.metrics, c.metric)) fail(`${path}.metric`, 'metric has no definition'); };
  array(v.comparisons, `${p}.comparisons`, (c, path) => { comparison(c, path); reference(c, path); });
  array(v.absolutes, `${p}.absolutes`, (a, path) => { object(a, path); for (const k of ['cell', 'arm', 'metric']) text(a[k], `${path}.${k}`); count(a.blocks, `${path}.blocks`, true); validateMeasurement(a.value, `${path}.value`); interval(a.interval, `${path}.interval`); reference(a, path); });
  return v;
}
function host(v, p) { object(v, p); text(v.id, `${p}.id`); number(v.utc, `${p}.utc`); bool(v.reachable, `${p}.reachable`); metricDefinitions(v.definitions, `${p}.definitions`); measurements(v.metrics, `${p}.metrics`, v.definitions, true); }
function runner(v, p) {
  object(v, p); text(v.id, `${p}.id`); number(v.utc, `${p}.utc`); bool(v.reachable, `${p}.reachable`); text(v.state, `${p}.state`); text(v.detail, `${p}.detail`, true); array(v.links, `${p}.links`, text);
  for (const k of ['description', 'descriptionBy']) if (v[k] !== undefined) text(v[k], `${p}.${k}`, true);
  if (v.host !== null) host(v.host, `${p}.host`);
  validateMeasurement(v.queueCount, `${p}.queueCount`); validateMeasurement(v.standingCount, `${p}.standingCount`);
  array(v.queue, `${p}.queue`, (q, path) => { object(q, path); for (const k of ['id', 'experiment', 'kind', 'lane']) text(q[k], `${path}.${k}`); validateMeasurement(q.samples, `${path}.samples`); if (q.hours !== null) { array(q.hours, `${path}.hours`, number); if (q.hours.length !== 2) fail(`${path}.hours`, 'expected a pair'); } });
  array(v.recent, `${p}.recent`, (r, path) => { object(r, path); text(r.id, `${path}.id`); text(r.state, `${path}.state`); text(r.detail, `${path}.detail`, true); number(r.ended, `${path}.ended`, true); });
  array(v.budgets, `${p}.budgets`, (b, path) => { object(b, path); text(b.host, `${path}.host`); validateMeasurement(b.used, `${path}.used`); validateMeasurement(b.allowance, `${path}.allowance`); });
  if (v.current !== null) {
    const c = v.current, path = `${p}.current`; object(c, path);
    for (const k of ['id', 'experiment', 'kind', 'lane', 'state']) text(c[k], `${path}.${k}`);
    for (const k of ['hypothesis', 'link', 'detail']) text(c[k], `${path}.${k}`, true);
    if (c.question !== undefined) text(c.question, `${path}.question`, true);
    number(c.started, `${path}.started`, true); design(c.design, `${path}.design`); object(c.progress, `${path}.progress`);
    for (const k of ['done', 'planned', 'valid', 'voided']) validateMeasurement(c.progress[k], `${path}.progress.${k}`);
    metricDefinitions(c.metrics, `${path}.metrics`); array(c.cells, `${path}.cells`, (x, at) => cell(x, at, c.metrics));
    array(c.samples, `${path}.samples`, (s, at) => sample(s, at, c.metrics)); array(c.comparisons, `${path}.comparisons`, comparison);
  }
}
function experimentIndex(v, p) {
  object(v, p); for (const k of ['group', 'experiment', 'kind', 'metric']) text(v[k], `${p}.${k}`);
  for (const k of ['comparisons', 'cells', 'runs']) count(v[k], `${p}.${k}`);
  dictionary(v.verdicts, `${p}.verdicts`, count); array(v.arms, `${p}.arms`, text); text(v.lastRun, `${p}.lastRun`, true); number(v.mtime, `${p}.mtime`);
}
function event(v, p) { object(v, p); number(v.utc, `${p}.utc`); for (const k of ['kind', 'text']) text(v[k], `${p}.${k}`); for (const k of ['driver', 'run']) text(v[k], `${p}.${k}`, true); }
export function validateTelemetry(v, p = 'telemetry') {
  object(v, p); text(v.runner, `${p}.runner`); text(v.source, `${p}.source`); metricDefinitions(v.definitions, `${p}.definitions`); validateMeasurement(v.linkRate, `${p}.linkRate`);
  for (const key of ['host', 'label']) if (v[key] !== undefined) text(v[key], `${p}.${key}`);
  if (v.staleAfter !== undefined) { number(v.staleAfter, `${p}.staleAfter`); if (v.staleAfter <= 0) fail(`${p}.staleAfter`, 'must be positive'); }
  if (v.charts !== undefined) {
    const seen = new Set();
    array(v.charts, `${p}.charts`, (chart, path) => {
      object(chart, path); text(chart.metric, `${path}.metric`);
      if (!Object.hasOwn(v.definitions, chart.metric)) fail(`${path}.metric`, 'metric has no definition');
      if (seen.has(chart.metric)) fail(`${path}.metric`, 'duplicate chart'); seen.add(chart.metric);
      validateAxis(chart.axis, `${path}.axis`);
      array(chart.series, `${path}.series`, (id, at) => { text(id, at); if (!Object.hasOwn(v.definitions, id)) fail(at, 'metric has no definition');
        if (v.definitions[id].unit !== v.definitions[chart.metric].unit) fail(at, 'chart series must use the primary metric unit'); });
      if (!chart.series.length || new Set(chart.series).size !== chart.series.length) fail(`${path}.series`, 'expected unique series');
    });
  }
  array(v.points, `${p}.points`, (point, at) => { object(point, at); number(point.utc, `${at}.utc`); measurements(point.metrics, `${at}.metrics`, v.definitions, true); });
  return v;
}
const TREE_NODE_KINDS = ['experiment', 'confirm', 'fill', 'end'];
export function validateTree(v, p = 'tree') {
  object(v, p); text(v.id, `${p}.id`); text(v.question, `${p}.question`, true); array(v.start, `${p}.start`, text); number(v.startedUtc, `${p}.startedUtc`, true);
  if (v.active !== undefined) bool(v.active, `${p}.active`);
  if (v.until !== undefined) number(v.until, `${p}.until`, true); if (v.fills !== undefined) count(v.fills, `${p}.fills`);
  array(v.nodes, `${p}.nodes`, (n, path) => {
    object(n, path); text(n.id, `${path}.id`); if (!TREE_NODE_KINDS.includes(n.kind)) fail(`${path}.kind`, 'expected experiment, confirm, fill or end');
    for (const k of ['experiment', 'hypothesis', 'design', 'decision', 'promote']) text(n[k], `${path}.${k}`, true);
    if (n.question !== undefined) text(n.question, `${path}.question`, true);
    if (n.estimateHours !== undefined) number(n.estimateHours, `${path}.estimateHours`, true);
    text(n.state, `${path}.state`); number(n.decidedUtc, `${path}.decidedUtc`, true); bool(n.start, `${path}.start`);
    array(n.runs, `${path}.runs`, (r, rp) => { object(r, rp); text(r.id, `${rp}.id`); text(r.key, `${rp}.key`, true); text(r.state, `${rp}.state`, true); });
  });
  const ids = new Set(v.nodes.map((n) => n.id));
  array(v.edges, `${p}.edges`, (e, path) => {
    object(e, path); text(e.label, `${path}.label`); bool(e.taken, `${path}.taken`, true);
    for (const k of ['from', 'to']) { text(e[k], `${path}.${k}`); if (!ids.has(e[k])) fail(`${path}.${k}`, 'names no node of this tree'); }
  });
  array(v.decisions, `${p}.decisions`, (d, path) => { object(d, path); number(d.utc, `${path}.utc`); text(d.node, `${path}.node`, true); text(d.kind, `${path}.kind`); text(d.text, `${path}.text`); });
  return v;
}
export function validateState(v, p = 'state') {
  version(v, p); if (v.site !== null) { object(v.site, `${p}.site`); if (v.site.version !== 1) fail(`${p}.site.version`, 'supported site version is 1'); }
  dictionary(v.runners, `${p}.runners`, runner); dictionary(v.hosts, `${p}.hosts`, host);
  array(v.results, `${p}.results`, experimentIndex); array(v.runs, `${p}.runs`, validateRunIndex); array(v.events, `${p}.events`, event);
  dictionary(v.telemetry, `${p}.telemetry`, (sources, path) => dictionary(sources, path, validateTelemetry)); number(v.started, `${p}.started`);
  if (v.trees !== undefined) array(v.trees, `${p}.trees`, validateTree);
  if (v.questions !== undefined) dictionary(v.questions, `${p}.questions`, (value, path) => text(value, path, true));
  if (v.specs !== undefined) dictionary(v.specs, `${p}.specs`, (spec, path) => { object(spec, path); text(spec.id, `${path}.id`); });
  return v;
}
export function validateEnvelope(v, p = 'message') {
  version(v, p);
  if (v.type === 'state') validateState(v.state, `${p}.state`);
  else if (v.type === 'event') event(v.event, `${p}.event`);
  else if (v.type === 'update') {
    const m = v.message, path = `${p}.message`; object(m, path);
    if (m.type === 'runner') runner(m.runner, `${path}.runner`);
    else if (m.type === 'host') host(m.host, `${path}.host`);
    else if (m.type === 'runs') array(m.runs, `${path}.runs`, validateRunIndex);
    else if (m.type === 'results') array(m.experiments, `${path}.experiments`, experimentIndex);
    else if (m.type === 'telemetry') validateTelemetry(m.series, `${path}.series`);
    else if (m.type === 'trees') array(m.trees, `${path}.trees`, validateTree);
    else if (m.type === 'site') { object(m.site, `${path}.site`); if (m.site.version !== 1) fail(`${path}.site.version`, 'supported site version is 1'); }
    else fail(`${path}.type`, 'unknown update');
  } else fail(`${p}.type`, 'unknown message');
  return v;
}
