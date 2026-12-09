import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { WebSocket } from 'ws';
import { adaptHyperfine } from '../adapters/hyperfine.mjs';
import { createCatalog } from '../adapters/catalog.mjs';
import { adaptExperiment, adaptRun, adaptState, adaptTelemetry, annotateRun, readSampleLog } from '../adapters/xs-lab/index.mjs';
import { pack, storageDocument, unpack } from '../schema/codec.mjs';
import { toCsv } from '../schema/csv.mjs';
import { validateEnvelope, validateMeasurement, validateRun, validateState } from '../schema/validate.mjs';
import { Hub } from '../relay/src/index.js';

const fixture = (v) => JSON.parse(readFileSync(new URL(`./fixtures/hyperfine-${v}.json`, import.meta.url), 'utf8'));
const imported = () => adaptHyperfine(fixture('v1'), { key: 'example/command/fixture', armNames: ['baseline', 'candidate'], controlArm: 'baseline' });
const native = (record = {}, plan = {}) => adaptRun({ key: 'lab/example/run', plan: { primary: 'durable_s', control: 'baseline', arms: [{ name: 'baseline' }], cells: [{ id: 'opaque-cell', corpus: 'example' }], ...plan }, records: [{ cell_id: 'opaque-cell', arm: 'baseline', valid: true, wall_s: 2, durable_s: 4, corpus_bytes: 1e9, corpus_files: 8, ...record }] });
const temp = (t) => { const dir = mkdtempSync(join(tmpdir(), 'dashboard-schema-')); t.after(() => rmSync(dir, { recursive: true, force: true })); return dir; };

test('incremental rates count selected files rather than the unchanged corpus', () => {
  const run = native({ update: { selected_bytes: 1e6, changed_files: 2 }, wire: { sender_tx_bytes: 1e5 } });
  const metrics = run.samples[0].metrics;
  assert.equal(metrics.bytes.value, 1e9);
  assert.equal(metrics.throughput.value, 0.002);
  assert.equal(metrics.fileRate.value, 0.5);
  assert.equal(metrics.wireRatio.value, 0.1);
  assert.equal(metrics.compressionRatio.value, null);
});

test('xs adapter distinguishes missing, partial and real zero CPU/memory readings', () => {
  assert.equal(native().samples[0].metrics.clientCpu.value, null);
  assert.match(native().samples[0].metrics.clientCpu.reason, /both collected/);
  assert.equal(native({ client: { user_seconds: 1 } }).samples[0].metrics.clientCpu.value, null);
  const run = native({ client: { user_seconds: 0, system_seconds: 0, max_rss_bytes: 0 } });
  assert.deepEqual(run.samples[0].metrics.clientCpu, { value: 0, reason: null });
  assert.equal(run.samples[0].metrics.clientMemory.value, 0);
});

test('derived rates use the declared primary time with no elapsed-time substitution', () => {
  assert.equal(native().samples[0].metrics.throughput.value, 2);
  const missing = native({ durable_s: undefined }).samples[0].metrics;
  assert.equal(missing.duration.value, 2);
  assert.equal(missing.settledDuration.value, null);
  assert.equal(missing.throughput.value, null);
  assert.ok(missing.throughput.reason);
  assert.equal(native({ durable_s: 0 }).samples[0].metrics.throughput.value, null);
  const unknown = native({}, { primary: 'new_measure' });
  assert.equal(unknown.metrics.new_measure.unit, null);
  assert.equal(unknown.samples[0].metrics.new_measure.value, null);
});

test('lab answer summaries do not substitute elapsed time for missing primary measurements', (t) => {
  const run = native({ durable_s: undefined });
  run.arms.push({ name: 'candidate', tool: null, parameters: {} });
  run.samples.push({ ...structuredClone(run.samples[0]), id: 'second', arm: 'candidate' });
  assert.equal(annotateRun(run, temp(t)).answer, null);
});

test('wire counters fall back to the receiver; ambiguous legacy zero is never a measured zero', () => {
  assert.equal(native({ wire: { sender_tx_bytes: 0, receiver_rx_bytes: 100 } }).samples[0].metrics.wireBytes.value, 100);
  const ambiguous = native({ wire: { sender_tx_bytes: 0, receiver_rx_bytes: 0 } }).samples[0].metrics.wireBytes;
  assert.equal(ambiguous.value, null); assert.match(ambiguous.reason, /legacy zero/);
  assert.deepEqual(native({ wire: { available: true, sender_tx_bytes: 0 } }).samples[0].metrics.wireBytes, { value: 0, reason: null });
});

test('queued runs, opaque cells, validity and missing end times survive normalization', () => {
  const queued = adaptRun({ key: 'lab/queued/run', plan: { primary: 'wall_s', blocks: [], arms: [], cells: [] } });
  assert.equal(queued.sampleCount, 0); assert.equal(queued.started, null);
  const run = native({ valid: false, void_reason: 'checksum mismatch', utc_start: '2026-01-01T00:00:00Z' });
  assert.equal(run.voided, 1); assert.equal(run.samples[0].voidReason, 'checksum mismatch');
  assert.equal(run.cells[0].id, 'opaque-cell'); assert.deepEqual(run.cells[0].factors, { corpus: 'example' });
  assert.equal(run.ended, null); assert.equal(run.started, 1767225600);
});

test('active runs expose recorded settings and corpus before any samples finish', (t) => {
  const root = temp(t), directory = join(root, 'macneo', 'psample', 'starting');
  mkdirSync(directory, { recursive: true });
  writeFileSync(join(directory, 'plan.json'), JSON.stringify({ driver: 'mac', primary: 'wall_s', control: 'rsync',
    arms: [{ name: 'rsync', tool: 'rsync', flags: ['-aH'] }, { name: 'xs-z', tool: 'xs', flags: ['-aHz'] }],
    cells: [{ id: 'psample.fresh.mac-neo', corpus: 'real-psample', scenario: 'fresh', sender: 'mac', receiver: 'neo' }],
    corpora: { 'real-psample': { bytes: 21045458323, files: 711103 } }, blocks: [{}] }));
  const catalog = createCatalog(root);
  assert.equal(catalog.index().length, 0, 'unstarted empty plans stay out of the run list');
  const [index] = catalog.index(['starting']);
  assert.equal(index.sampleCount, 0);
  const detail = catalog.run(index.key);
  assert.deepEqual(detail.arms[1].parameters.flags, ['-aHz']);
  assert.equal(detail.cells[0].metrics.bytes.value, 21045458323);
  assert.equal(detail.cells[0].metrics.files.value, 711103);
  assert.deepEqual(detail.samples, []);
});

test('an incomplete writer tail is diagnosed; a malformed complete record is rejected', (t) => {
  const file = join(temp(t), 'samples.jsonl');
  writeFileSync(file, '{"sample":1}\n{"unfinished":');
  assert.deepEqual(readSampleLog(file).records, [{ sample: 1 }]); assert.equal(readSampleLog(file).diagnostics.length, 1);
  writeFileSync(file, '{"sample":1}\n{"unfinished":\n');
  assert.throws(() => readSampleLog(file), /:2: invalid sample JSON/);
});

test('validator rejects incompatible versions, false zero substitutes, non-finite values and broken references', () => {
  assert.throws(() => validateMeasurement({ value: null, reason: null }), /reason/);
  assert.throws(() => validateMeasurement({ value: NaN, reason: null }), /finite/);
  assert.throws(() => validateMeasurement({ value: 0, reason: 'missing' }), /null reason/);
  const cases = [
    [(r) => r.schemaVersion = 2, /schemaVersion/],
    [(r) => delete r.samples[0].metrics.duration, /missing metric/],
    [(r) => r.samples[0].metrics.mystery = { value: 0, reason: null }, /no definition/],
    [(r) => r.samples[0].cell = 'unknown', /unknown cell/],
    [(r) => r.samples[0].arm = 'unknown', /unknown arm/],
    [(r) => r.valid++, /counts/],
    [(r) => r.key = 'elsewhere/command/fixture', /matching/],
    [(r) => r.samples[1].id = r.samples[0].id, /duplicate sample/],
  ];
  for (const [mutate, pattern] of cases) { const run = imported(); mutate(run); assert.throws(() => validateRun(run), pattern); }
});

test('results retain ratio, uncertainty, verdict and unavailable counts without zeros', () => {
  const run = adaptExperiment({ group: 'lab', name: 'example', effects: [{ cell_id: 'opaque', arm: 'candidate', control: 'baseline', metric: 'wall_s', primary: true, ratio: 0.8, verdict: 'better' }], absolutes: [{ cell_id: 'opaque', arm: 'candidate', metric: 'wall_s' }] });
  assert.equal(run.comparisons[0].metric, 'duration'); assert.equal(run.comparisons[0].ratio.value, 0.8);
  assert.equal(run.comparisons[0].blocks, null); assert.equal(run.comparisons[0].interval.low.value, null);
  assert.ok(run.comparisons[0].interval.low.reason); assert.equal(run.absolutes[0].value.value, null);
});

test('live state has canonical progress/queues/events and explicit missing telemetry', () => {
  const raw = { started: 0, runners: { worker: { driver: 'worker', utc: 0, ok: true, snapshot: { runner: { alive: true, state: 'idle' } } } }, events: [{ utc: 0, kind: 'state', text: 'idle' }] };
  const state = adaptState(raw); validateState(state);
  assert.equal(state.runners.worker.queueCount.value, null); assert.ok(state.runners.worker.queueCount.reason);
  assert.equal(state.events[0].run, null);
  const series = adaptTelemetry('worker', 'link', [[0, 0, null], [1, 1e6, 2e6]], null);
  assert.equal(series.points[0].metrics.receiveRate.value, 0); assert.equal(series.points[0].metrics.sendRate.value, null);
  assert.equal(series.points[1].metrics.receiveRate.value, 1); assert.equal(series.definitions.receiveRate.unit, 'Mbps');
  validateEnvelope({ schemaVersion: 1, type: 'update', message: { type: 'telemetry', series } });
  delete series.points[0].metrics.sendRate;
  assert.throws(() => validateEnvelope({ schemaVersion: 1, type: 'update', message: { type: 'telemetry', series } }), /missing metric/);
});

test('Hyperfine v1 imports raw timings and exit validity without invented per-sample CPU, blocks or timestamps', () => {
  const run = imported();
  assert.equal(run.sampleCount, 4); assert.equal(run.valid, 3); assert.equal(run.voided, 1);
  assert.equal(run.cells.length, 1); assert.deepEqual(run.cells[0].factors, { size: 'small' });
  assert.equal(run.samples[0].metrics.duration.value, 1); assert.equal(run.samples[0].block, null); assert.equal(run.samples[0].utc, null);
  assert.equal(run.samples[0].metrics.clientCpu.value, null); assert.match(run.samples[0].metrics.clientCpu.reason, /aggregate/);
  assert.equal(run.configuration.aggregates.baseline.userCpuMean, 0.3);
  assert.ok(!JSON.stringify(run).includes('/home/')); assert.ok(!JSON.stringify(run).includes('--token'));
  const data = fixture('v1'); delete data.results[0].exit_codes;
  assert.equal(adaptHyperfine(data).samples[0].valid, false);
  assert.match(adaptHyperfine(data).samples[0].voidReason, /exit status/);
});

test('Hyperfine v2 converts units, preserves zero and admits unknown metric metadata explicitly', () => {
  const run = adaptHyperfine(fixture('v2'));
  assert.equal(run.design.controlArm, null); assert.equal(run.samples[0].metrics.clientCpu.value, 0);
  assert.equal(run.samples[0].metrics.clientMemory.value, 1); assert.equal(run.samples[1].metrics.clientMemory.value, null);
  assert.equal(run.metrics['hyperfine.experimental_counter'].unit, 'ticks');
  assert.equal(run.metrics['hyperfine.experimental_counter'].higherIsBetter, null); assert.ok(run.metrics['hyperfine.experimental_counter'].reason);
  assert.equal(run.samples[1].metrics['hyperfine.experimental_counter'].value, null);
});

test('Hyperfine rejects unsupported formats, summary-only data, wrong units and ambiguous public identities', () => {
  assert.throws(() => adaptHyperfine({ schema_version: 3 }), /unsupported version/);
  assert.throws(() => adaptHyperfine({ results: [{ mean: 1 }] }), /raw timing samples/);
  assert.throws(() => adaptHyperfine(fixture('v1'), { armNames: ['same', 'same'] }), /unique/);
  const v2 = fixture('v2'); v2.results[0].measurements[0].time_wall_clock.unit = 'millisecond';
  assert.throws(() => adaptHyperfine(v2), /expected seconds/);
});

test('generic exports retain every metric, unit, factor and missing-value reason', () => {
  const run = imported(), csv = toCsv(run);
  assert.match(csv, /factor.size/); assert.match(csv, /duration \(s\),duration.reason/); assert.match(csv, /clientCpu \(CPU s\),clientCpu.reason/);
  assert.match(csv, /aggregate CPU means/); assert.match(csv, /command exited 1/);
  assert.equal(csv.trim().split('\n').length, 5);
});

test('canonical catalog refreshes changed measurements even if sample count and source stamp are unchanged', (t) => {
  const dir = temp(t), file = join(dir, 'import.json'), run = imported();
  writeFileSync(file, JSON.stringify(run)); const catalog = createCatalog(dir, file), before = catalog.index()[0];
  run.samples[0].metrics.duration.value = 9; writeFileSync(file, JSON.stringify(run)); const after = catalog.index()[0];
  assert.notEqual(before.stamp, after.stamp); assert.equal(catalog.run(run.key).samples[0].metrics.duration.value, 9);
});

test('relay storage compression round trips null reasons and rejects unknown encodings', async () => {
  const run = imported(), stored = await pack(run);
  assert.deepEqual(await unpack(stored), run);
  const binary = storageDocument(stored);
  assert.ok(binary.data instanceof Uint8Array);
  assert.deepEqual(await unpack(structuredClone(binary)), run);
  await assert.rejects(unpack({ ...stored, schemaVersion: 2 }), /encoding/);
  await assert.rejects(unpack({ ...stored, data: 'bad-gzip' }));
});

function hubFixture() {
  const stored = new Map(), legacy = [], canonical = [];
  const ctx = { blockConcurrencyWhile: (f) => f(), storage: { get: async (k) => stored.get(k), put: async (k, v) => stored.set(k, structuredClone(v)), setAlarm: async () => {} },
    getWebSockets: () => [{ send: (v) => legacy.push(JSON.parse(v)) }, { deserializeAttachment: () => ({ canonical: true }), send: (v) => canonical.push(JSON.parse(v)) }] };
  return { ctx, stored, legacy, canonical, hub: new Hub(ctx, {}) };
}

test('relay separates legacy and canonical feeds, serves compressed documents and restores schema state', async () => {
  const { hub, ctx, legacy, canonical } = hubFixture(); await hub.ready;
  const model = adaptState({ started: 0 });
  const response = await hub.ingest(JSON.stringify({ messages: [{ type: 'state', state: { ...hub.state, model } }, { type: 'run-model', key: imported().key, detail: await pack(imported()) }] }));
  assert.equal(response.headers.get('x-dashboard-schema'), '1');
  assert.equal(legacy[0].schemaVersion, undefined); validateEnvelope(canonical[0]);
  const series = adaptTelemetry('worker', 'link', [[0, 0, null]], null);
  await hub.ingest(JSON.stringify({ messages: [{ type: 'update', message: { type: 'speed', driver: 'worker', iface: 'link', utc: 0, rx_bps: 0, tx_bps: null }, model: { schemaVersion: 1, type: 'update', message: { type: 'telemetry', series } } }] }));
  assert.equal(canonical.at(-1).message.type, 'telemetry'); assert.equal(legacy.at(-1).message.type, 'speed');
  const detail = await hub.fetch(new Request(`https://hub/api/v1/run?key=${imported().key}`));
  assert.deepEqual(await detail.json(), imported());
  await hub.alarm(); const restored = new Hub(ctx, {}); await restored.ready;
  validateState(restored.state.model); assert.equal(restored.state.model.telemetry.worker.link.points[0].metrics.sendRate.value, null);
});

test('relay rejects invalid batches before changing state or writing documents', async () => {
  const { hub, stored } = hubFixture(); await hub.ready;
  const before = structuredClone(hub.state);
  const good = { type: 'run-model', key: imported().key, detail: await pack(imported()) };
  for (const bad of [{ ...good, key: 'wrong/command/fixture' }, { ...good, detail: { schemaVersion: 2 } }]) {
    const response = await hub.ingest(JSON.stringify({ messages: [{ type: 'state', state: { ...hub.state, started: 123 } }, good, bad] }));
    assert.equal(response.status, 400); assert.deepEqual(hub.state, before); assert.equal(stored.size, 0);
  }
});

test('versioned HTTP/WebSocket API serves a second adapter through the same server; legacy routes stay compatible', { timeout: 15000 }, async (t) => {
  const dir = temp(t), file = join(dir, 'import.json'), run = imported(); writeFileSync(file, JSON.stringify(run));
  const server = spawn(process.execPath, ['server/index.mjs'], { cwd: new URL('..', import.meta.url), env: { ...process.env, XSDASH_PORT: '0', XSDASH_RESULTS: dir, XSDASH_RUNS_FILE: file, XSDASH_SITE_FILE: new URL('../examples/site.atlas.json', import.meta.url).pathname, XSDASH_RELAY_FILE: join(dir, 'no-relay') }, stdio: ['ignore', 'pipe', 'pipe'] });
  let errors = ''; server.stderr.on('data', (s) => errors += s);
  t.after(async () => { server.kill(); if (server.exitCode === null) await once(server, 'exit'); });
  const port = await new Promise((resolve, reject) => { let out = ''; server.stdout.on('data', (s) => { out += s; const match = out.match(/127\.0\.0\.1:(\d+)/); if (match) resolve(match[1]); }); server.once('exit', () => reject(new Error(errors))); });
  const socket = new WebSocket(`ws://127.0.0.1:${port}/ws/v1`); t.after(() => socket.terminate());
  let current;
  const indexed = new Promise((resolve, reject) => { socket.on('message', (data) => { try { const m = validateEnvelope(JSON.parse(String(data))); if (m.type === 'state') current = m.state; else if (m.type === 'update' && m.message.type === 'runs') { current.runs = m.message.runs; resolve(); } } catch (e) { reject(e); } }); });
  await indexed; validateState(current); assert.equal(current.runs[0].key, run.key);
  const base = `http://127.0.0.1:${port}`;
  validateState(await (await fetch(`${base}/api/v1/state`)).json());
  const detail = validateRun(await (await fetch(`${base}/api/v1/run?key=${run.key}`)).json());
  assert.equal(detail.samples[0].metrics.duration.value, 1);
  assert.equal((await (await fetch(`${base}/api/state`)).json()).schemaVersion, undefined);
  assert.equal((await fetch(`${base}/api/v1/run?key=../../outside`)).status, 404);
  assert.equal(errors, '');
});
