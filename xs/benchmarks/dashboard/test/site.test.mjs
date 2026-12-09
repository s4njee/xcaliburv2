import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import ts from 'typescript';
import { WebSocket } from 'ws';
import { loadSite, validateSite, watchSite } from '../server/site.mjs';
import { Hub } from '../relay/src/index.js';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
// Use the project's compiler so tests also run on Node versions without native TS loading.
const compiled = ts.transpileModule(readFileSync(join(ROOT, 'src/site.ts'), 'utf8'),
  { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;
const { armColor, directionColor, directionLabel, hostName, linkName, metricConfig, runnerOrder, setSite, viewMetric }
  = await import(`data:text/javascript;base64,${Buffer.from(compiled).toString('base64')}`);
const example = () => JSON.parse(readFileSync(join(ROOT, 'examples/site.atlas.json'), 'utf8'));

test('both site files load; report copy is sent without its local file path', () => {
  const current = loadSite(join(ROOT, 'site.json'));
  assert.ok(current.report.content.includes('tengig-spread'));
  assert.equal(current.report.contentFile, undefined);
  assert.equal(loadSite(join(ROOT, 'examples/site.atlas.json')).title, 'Atlas build lab');
});

test('configuration changes names, ordering, metric defaults and colours without lab defaults', () => {
  const config = example(); setSite(config);
  assert.ok(runnerOrder('build-b') < runnerOrder('build-a'));
  assert.ok(runnerOrder('build-a') < runnerOrder('unlisted'));
  assert.equal(hostName('build-a'), 'Nightly worker');
  assert.equal(hostName('unlisted'), 'unlisted');
  assert.equal(hostName('constructor'), 'constructor');
  assert.equal(linkName('ci'), 'Build network');
  assert.equal(directionLabel('build-a-build-b'), 'Nightly worker→Release worker');
  assert.equal(viewMetric('runs'), 'duration');
  assert.deepEqual(metricConfig('duration', {}), { label: 'Elapsed time', unit: 'ms', scale: 1000 });
  assert.equal(armColor('candidate'), '#2dd4bf');
  assert.equal(armColor('unlisted', 0, true), config.colors.control);
  assert.equal(directionColor('tx'), '#f59e0b');
});

test('reject unsupported views, metrics, units, colours and duplicate runners with field-specific errors', () => {
  const bad = [
    [(s) => s.version = 2, /version/],
    [(s) => s.runners.push(s.runners[0]), /duplicate runner/],
    [(s) => s.views = [], /at least one view/],
    [(s) => s.views.push({ id: 'unknown', label: 'Unknown' }), /unknown view/],
    [(s) => s.views[0].metric = 'unknown', /unsupported metric/],
    [(s) => s.metrics.duration.axis = { mode: 'fixed', min: 10, max: 5 }, /metrics.duration.axis/],
    [(s) => s.metrics.duration.scale = 0, /metrics.duration.scale/],
    [(s) => s.metrics.duration.unit = '', /metrics.duration.unit/],
    [(s) => s.colors.palette = [], /colors.palette/],
    [(s) => s.colors.arms.candidate = 'red; display:none', /colors.arms.candidate/],
    [(s) => s.brand.text = null, /brand.text/],
  ];
  for (const [edit, error] of bad) { const s = example(); edit(s); assert.throws(() => validateSite(s), error); }
});

test('report content cannot escape its configuration directory through traversal or symlinks', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'dashboard-site-path-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const site = JSON.parse(readFileSync(join(ROOT, 'site.json'), 'utf8'));
  symlinkSync(join(ROOT, 'content/tengig.html'), join(dir, 'outside.html'));
  site.report.contentFile = 'outside.html';
  writeFileSync(join(dir, 'site.json'), JSON.stringify(site));
  assert.throws(() => loadSite(join(dir, 'site.json')), /within the configuration directory/);
  site.report.contentFile = join(ROOT, 'content/tengig.html');
  writeFileSync(join(dir, 'site.json'), JSON.stringify(site));
  assert.throws(() => loadSite(join(dir, 'site.json')), /relative .html/);
  mkdirSync(join(dir, 'nested'));
  writeFileSync(join(dir, 'copy.html'), readFileSync(join(ROOT, 'content/tengig.html')));
  site.report.contentFile = '../copy.html';
  writeFileSync(join(dir, 'nested/site.json'), JSON.stringify(site));
  assert.throws(() => loadSite(join(dir, 'nested/site.json')), /within the configuration directory/);
});

test('report copy reloads without editing JSON; a broken report retains the last valid configuration', { timeout: 5000 }, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'dashboard-site-copy-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const config = JSON.parse(readFileSync(join(ROOT, 'site.json'), 'utf8'));
  const content = readFileSync(join(ROOT, 'content/tengig.html'), 'utf8');
  config.report.contentFile = 'copy.html';
  writeFileSync(join(dir, 'site.json'), JSON.stringify(config));
  writeFileSync(join(dir, 'copy.html'), content);
  const published = [], errors = [];
  let copied, rejected;
  const updated = new Promise((resolve) => copied = resolve), invalid = new Promise((resolve) => rejected = resolve);
  const stop = watchSite(join(dir, 'site.json'), (site) => { published.push(site); if (published.length === 2) copied(); },
    { interval: 20, onError: (error) => { errors.push(error); rejected(); } });
  t.after(stop);
  writeFileSync(join(dir, 'copy.html'), content + '<p>Updated report copy</p>');
  await updated;
  assert.equal(published.length, 2);
  assert.match(published[1].report.content, /Updated report copy/);
  writeFileSync(join(dir, 'copy.html'), '<p>Missing chart mounts</p>');
  await invalid;
  assert.equal(published.length, 2);
  assert.match(errors[0], /missing report mount/);
});

function messages(socket) {
  const queued = [], readers = [];
  socket.on('message', (data) => {
    const value = JSON.parse(String(data));
    if (readers.length) readers.shift()(value); else queued.push(value);
  });
  return () => queued.length ? Promise.resolve(queued.shift()) : new Promise((resolve) => readers.push(resolve));
}
async function nextSite(next) {
  for (;;) { const value = await next(); if (value.type === 'update' && value.message.type === 'site') return value.message.site; }
}

test('server reloads site JSON over WebSocket, retains good state after invalid edits, and serves it to reconnecting clients', { timeout: 20000 }, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'dashboard-site-live-'));
  const file = join(dir, 'site.json'), config = example();
  writeFileSync(file, JSON.stringify(config));
  const server = spawn(process.execPath, ['server/index.mjs'], { cwd: ROOT,
    env: { ...process.env, XSDASH_PORT: '0', XSDASH_SITE_FILE: file, XSDASH_NO_COLLECTOR: '1', XSDASH_RESULTS: dir, XSDASH_RELAY_FILE: join(dir, 'no-relay.json') },
    stdio: ['ignore', 'pipe', 'pipe'] });
  let errors = '', output = '';
  server.stderr.on('data', (chunk) => errors += chunk);
  t.after(async () => { server.kill(); if (server.exitCode === null) await once(server, 'exit'); rmSync(dir, { recursive: true, force: true }); });
  const port = await new Promise((resolve, reject) => {
    server.stdout.on('data', (chunk) => { output += chunk; const match = output.match(/127\.0\.0\.1:(\d+)/); if (match) resolve(Number(match[1])); });
    server.once('exit', (code) => reject(new Error(`server exited ${code}: ${errors}`)));
  });
  const socket = new WebSocket(`ws://127.0.0.1:${port}/ws`), next = messages(socket);
  t.after(() => socket.terminate());
  assert.equal((await next()).state.site.title, config.title);
  config.title = 'Renamed live'; config.links.ci = 'Renamed link'; config.runners.reverse();
  writeFileSync(file, JSON.stringify(config));
  const changed = await nextSite(next);
  assert.equal(changed.links.ci, 'Renamed link');
  assert.equal(changed.runners[0].id, 'build-a');
  writeFileSync(file, '{invalid json');
  await new Promise((resolve) => setTimeout(resolve, 2400));
  assert.match(errors, /keeping the previous configuration/);
  assert.equal((await (await fetch(`http://127.0.0.1:${port}/api/state`)).json()).site.title, 'Renamed live');
  config.title = 'Recovered'; writeFileSync(file, JSON.stringify(config));
  assert.equal((await nextSite(next)).title, 'Recovered');
  const reconnect = new WebSocket(`ws://127.0.0.1:${port}/ws`), reconnected = messages(reconnect);
  t.after(() => reconnect.terminate());
  assert.equal((await reconnected()).state.site.title, 'Recovered');
});

test('relay persists configuration updates and restores them after Hub recreation', async () => {
  const values = new Map(), outgoing = [];
  const storage = { get: async (k) => values.get(k), put: async (k, v) => values.set(k, structuredClone(v)), setAlarm: async () => {} };
  const ctx = { storage, blockConcurrencyWhile: (f) => f(), getWebSockets: () => [{ send: (v) => outgoing.push(JSON.parse(v)) }] };
  const hub = new Hub(ctx, {}); await hub.ready;
  const first = example();
  await hub.ingest(JSON.stringify({ messages: [{ type: 'state', state: { ...hub.state, site: first } }] }));
  const changed = { ...first, title: 'Hot reload on relay' };
  await hub.ingest(JSON.stringify({ messages: [{ type: 'update', message: { type: 'site', site: changed } }] }));
  assert.equal(outgoing.at(-1).message.site.title, changed.title);
  await hub.alarm();
  const restored = new Hub(ctx, {}); await restored.ready;
  assert.equal(restored.state.site.title, changed.title);
  assert.deepEqual(restored.state.site.runners, changed.runners);
});
