import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { WebSocket } from 'ws';
import { axisRange, axisTicks, mergeTelemetry, telemetryCharts, validateAxis } from '../schema/telemetry.mjs';
import { validateEnvelope, validateState, validateTelemetry } from '../schema/validate.mjs';
import { adaptState } from '../adapters/xs-lab/index.mjs';
import { adaptHostTelemetry, cpuBusy } from '../adapters/xs-lab/telemetry.mjs';
import { createHostTelemetry, telemetryTargets } from '../server/telemetry.mjs';
import { validateSite } from '../server/site.mjs';
import { relayTelemetry } from '../server/relay-telemetry.mjs';
import { adaptTelemetry } from '../adapters/xs-lab/index.mjs';
import { Hub } from '../relay/src/index.js';

const gauge = (utc = 0, value = 0) => ({ runner: 'worker', host: 'sensor', source: 'energy', label: 'Package sensor', staleAfter: 10,
  definitions: { packagePower: { label: 'Package power', unit: 'W', higherIsBetter: null, reason: 'workload activity is descriptive' } },
  charts: [{ metric: 'packagePower', series: ['packagePower'], axis: { mode: 'fixed', min: 0, max: 80 } }],
  linkRate: { value: null, reason: 'not a network metric' }, points: [{ utc, metrics: { packagePower: { value, reason: value === null ? 'sensor unavailable' : null } } }] });
const snapshot = (monotonic, cpu, sectors) => ({ monotonic, cpu_jiffies: [`cpu ${cpu.join(' ')}`], loadavg: [0], temp_millic: { cpu: 42000, package: 45000 }, memory: { Dirty: 0 }, disks: { sda: { write_sectors: sectors } } });
const a = () => snapshot(10, [10, 0, 10, 70, 10, 0, 0, 0], 100);
const b = () => snapshot(12, [20, 0, 20, 130, 30, 0, 0, 0], 4196);

test('fixed, stepped and auto axes handle quiet, negative, missing and out-of-step values', () => {
  assert.deepEqual(axisRange([999], { mode: 'fixed', min: 0, max: 100 }), [0, 100]);
  assert.deepEqual(axisRange([1200], { mode: 'stepped', steps: [1000, 2500, 5000] }), [0, 2500]);
  assert.equal(axisRange([6000], { mode: 'stepped', steps: [1000, 2500, 5000] })[1], 6300);
  assert.deepEqual(axisRange([9700], { mode: 'stepped', steps: [1000, 2500, 5000, 10000] }), [0, 10000]);
  assert.deepEqual(axisRange([null, 0], { mode: 'auto', min: 0 }), [0, 1]);
  assert.ok(axisRange([-12, -5], { mode: 'auto' })[0] < -12);
  assert.ok(axisRange([-12, -5], { mode: 'auto' })[1] >= 0);
  assert.throws(() => validateAxis({ mode: 'stepped', steps: [5, 2] }), /increasing/);
  assert.throws(() => validateAxis({ mode: 'fixed', min: 0, max: Infinity }), /finite/);
  assert.throws(() => validateAxis({ mode: 'log' }), /fixed, stepped or auto/);
});

test('stepped axes label quarter intervals below the selected ceiling', () => {
  const link = { mode: 'stepped', min: 0, steps: [1000, 2500, 5000, 10000] };
  assert.deepEqual(axisTicks(link, 0, 10000), [2500, 5000, 7500, 10000]);
  assert.deepEqual(axisTicks(link, 0, 5000), [1250, 2500, 3750, 5000]);
  assert.deepEqual(axisTicks(link, 0, 2500), [625, 1250, 1875, 2500]);
  assert.deepEqual(axisTicks(link, 0, 1000), [250, 500, 750, 1000]);
  assert.deepEqual(axisTicks({ mode: 'auto', min: 0 }, 0, 1), [0, 0.5, 1]);
});

test('an arbitrary adapter metric declares its own unit, traces, freshness and axis; old metadata stays supported', () => {
  const series = validateTelemetry(gauge());
  assert.equal(telemetryCharts(series)[0].metric, 'packagePower');
  const old = structuredClone(series); delete old.charts;
  assert.equal(telemetryCharts(old)[0].axis.mode, 'auto');
  const bad = structuredClone(series); bad.charts[0].series = ['unknown'];
  assert.throws(() => validateTelemetry(bad), /no definition/);
  const mixed = structuredClone(series); mixed.definitions.temp = { label: 'T', unit: '°C', higherIsBetter: false, reason: null }; mixed.charts[0].series.push('temp');
  assert.throws(() => validateTelemetry(mixed), /primary metric unit/);
  const duplicate = structuredClone(series); duplicate.charts.push(duplicate.charts[0]);
  assert.throws(() => validateTelemetry(duplicate), /duplicate chart/);
});

test('live defaults and axis/unit overrides can be configured for a metric unknown to page source', () => {
  const site = JSON.parse(readFileSync(new URL('../examples/site.atlas.json', import.meta.url), 'utf8'));
  site.metrics.packagePower = { label: 'Power draw', unit: 'mW', scale: 1000, axis: { mode: 'stepped', steps: [10, 40, 80] } };
  site.views.find((v) => v.id === 'live').metric = 'packagePower';
  assert.equal(validateSite(site).views.find((v) => v.id === 'live').metric, 'packagePower');
});

test('CPU uses deltas excluding idle and iowait, preserves measured zero and rejects resets', () => {
  assert.equal(cpuBusy(b(), a()).value, 20);
  assert.equal(cpuBusy(a(), undefined).value, null);
  assert.equal(cpuBusy(a(), b()).value, null);
  assert.equal(cpuBusy(a(), a()).value, null);
  const idle = a(); idle.cpu_jiffies = ['cpu 10 0 10 170 10 0 0 0'];
  assert.equal(cpuBusy(idle, a()).value, 0);
});

test('host adapter converts sensor units and per-device sector deltas without inventing readings', () => {
  const [host, disk] = adaptHostTelemetry('runner', 'receiver', b(), a(), 100);
  assert.equal(host.host, 'receiver'); assert.equal(host.points[0].metrics.temperature.value, 45);
  assert.equal(host.points[0].metrics.dirtyBytes.value, 0); assert.equal(host.points[0].metrics.load.value, 0);
  assert.equal(disk.points[0].metrics.diskWriteRate.value, 1);
  assert.equal(host.charts.find((c) => c.metric === 'cpuBusy').axis.max, 100);
  const unsupported = adaptHostTelemetry('runner', 'mac', { loadavg: [1] }, null, 100)[0];
  assert.equal(unsupported.points[0].metrics.cpuBusy.value, null); assert.match(unsupported.points[0].metrics.cpuBusy.reason, /unavailable/);
  assert.equal(adaptHostTelemetry('runner', 'host', a(), b(), 100)[1].points[0].metrics.diskWriteRate.value, null);
});

test('unreachable hosts mark readings unavailable; reconnect waits for fresh counter baselines', () => {
  const messages = [], collector = createHostTelemetry((m) => messages.push(m));
  collector.observe('runner', 'host', a(), 10); collector.observe('runner', 'host', b(), 12);
  assert.equal(messages.at(-2).series.points[0].metrics.cpuBusy.value, 20);
  collector.observe('runner', 'host', null, 13);
  assert.equal(messages.at(-1).series.points[0].metrics.diskWriteRate.value, null);
  collector.observe('runner', 'host', b(), 14);
  assert.equal(messages.at(-2).series.points[0].metrics.cpuBusy.value, null);
});

test('history merges corrections, orders samples, keeps ninety seconds and resets on unit changes', () => {
  let series = gauge(0, 5);
  for (const utc of [20, 10, 90, 100]) series = mergeTelemetry(series, gauge(utc, utc));
  assert.deepEqual(series.points.map((p) => p.utc), [20, 90, 100]);
  series = mergeTelemetry(series, gauge(100, null));
  assert.equal(series.points.at(-1).metrics.packagePower.value, null);
  assert.equal(series.points.length, 3);
  const changed = gauge(101, 20); changed.definitions.packagePower.unit = 'mW';
  assert.equal(mergeTelemetry(series, changed).points.length, 1);
});

test('snapshot and relay reconnect preserve arbitrary chart metadata, zeros, gaps and histories', async () => {
  const model = adaptState({ started: 0, telemetry: { worker: { energy: mergeTelemetry(gauge(0, 0), gauge(5, null)) } } }); validateState(model);
  const stored = new Map(), canonical = [], ctx = { blockConcurrencyWhile: (fn) => fn(), storage: { get: async (k) => stored.get(k), put: async (k, v) => stored.set(k, structuredClone(v)), setAlarm: async () => {} }, getWebSockets: () => [{ deserializeAttachment: () => ({ canonical: true }), send: (v) => canonical.push(JSON.parse(v)) }] };
  const hub = new Hub(ctx, {}); await hub.ready;
  await hub.ingest(JSON.stringify({ messages: [{ type: 'state', state: { ...hub.state, model } }] }));
  const series = mergeTelemetry(model.telemetry.worker.energy, gauge(6, 8));
  const message = { type: 'telemetry', series };
  assert.equal((await hub.ingest(JSON.stringify({ messages: [{ type: 'update', message, model: { schemaVersion: 1, type: 'update', message } }] }))).status, 200);
  validateEnvelope(canonical.at(-1)); await hub.alarm();
  const restored = new Hub(ctx, {}); await restored.ready;
  const actual = await (await restored.fetch(new Request('https://hub/api/v1/state'))).json();
  assert.deepEqual(actual.telemetry.worker.energy, series);
});

test('custom collector streams arbitrary series through server HTTP, WebSocket and reconnect snapshots', { timeout: 12000 }, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'dashboard-live-metric-')); const script = join(dir, 'collector.mjs');
  mkdirSync(join(dir, 'results'));
  const message = { type: 'telemetry', series: gauge(Date.now() / 1000, 0) };
  const runner = { type: 'runner', driver: 'worker', utc: Date.now() / 1000, ok: true, links: [], snapshot: { runner: { alive: true, state: 'idle' } } };
  writeFileSync(script, `for (const m of ${JSON.stringify([runner, message])}) console.log(JSON.stringify(m)); setInterval(()=>{},1000);`);
  const server = spawn(process.execPath, ['server/index.mjs'], { cwd: new URL('..', import.meta.url), env: { ...process.env, XSDASH_PORT: '0', XSDASH_RESULTS: join(dir, 'results'), XSDASH_COLLECTOR_ARGV: JSON.stringify([process.execPath, script]), XSDASH_RELAY_FILE: join(dir, 'no-relay') }, stdio: ['ignore', 'pipe', 'pipe'] });
  let errors = ''; server.stderr.on('data', (s) => errors += s);
  t.after(async () => { server.kill(); if (server.exitCode === null) await once(server, 'exit'); rmSync(dir, { recursive: true, force: true }); });
  const port = await new Promise((resolve, reject) => { let out = ''; server.stdout.on('data', (s) => { out += s; const m = out.match(/127\.0\.0\.1:(\d+)/); if (m) resolve(m[1]); }); server.once('exit', () => reject(new Error(errors))); });
  const socket = new WebSocket(`ws://127.0.0.1:${port}/ws/v1`); t.after(() => socket.terminate());
  await new Promise((resolve, reject) => { socket.on('message', (d) => { try { const m = validateEnvelope(JSON.parse(String(d))); if (m.type === 'state' && m.state.telemetry.worker?.energy || m.type === 'update' && m.message.type === 'telemetry') resolve(); } catch (e) { reject(e); } }); });
  const state = validateState(await (await fetch(`http://127.0.0.1:${port}/api/v1/state`)).json());
  assert.equal(state.telemetry.worker.energy.points[0].metrics.packagePower.value, 0);
  assert.deepEqual(Object.keys(state.telemetry.worker), ['energy']); // A custom adapter does not acquire XS-only host metrics.
  const reconnect = new WebSocket(`ws://127.0.0.1:${port}/ws/v1`); t.after(() => reconnect.terminate());
  const [data] = await once(reconnect, 'message'); const restored = validateEnvelope(JSON.parse(String(data)));
  assert.deepEqual(restored.state.telemetry.worker.energy.charts, gauge().charts);
  assert.equal(errors, '');
});

test('generic metrics wait for the Worker capability while legacy network clients keep receiving valid state', () => {
  const power = gauge(), network = adaptTelemetry('worker', 'eth0', [[0, 0, 0]], 1000);
  const model = adaptState({ started: 0, telemetry: { worker: { power, eth0: network } } });
  const messages = [{ type: 'state', state: { model, telemetry: model.telemetry } }, { type: 'update', message: { type: 'telemetry', series: power } }];
  const old = relayTelemetry(messages, false);
  assert.equal(old.length, 1); assert.deepEqual(Object.keys(old[0].state.model.telemetry.worker), ['eth0']);
  validateState(old[0].state.model); assert.equal(messages[0].state.model.telemetry.worker.power, power);
  assert.equal(relayTelemetry(messages, true), messages);
});

test('one physical host supplies peer metrics to linked runners without alias duplicates', () => {
  const config = { drivers: { a: ['lan'], b: ['other'] }, links: { lan: { hosts: ['a', 'peer-ssd'] }, other: { hosts: ['b', 'peer'] } }, hosts: { 'peer-ssd': { telemetry_host: 'peer' }, peer: { telemetry_host: 'peer' } } };
  assert.deepEqual(telemetryTargets(config, 'peer'), ['a', 'b']);
  assert.deepEqual(telemetryTargets(config, 'peer-ssd'), []);
  assert.deepEqual(telemetryTargets(config, 'a'), ['a']);
});
