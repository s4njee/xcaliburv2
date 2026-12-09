import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';
import { validateSite, loadSite } from '../server/site.mjs';

const compiled = ts.transpileModule(readFileSync(new URL('../src/threejs-data.ts', import.meta.url), 'utf8'),
  { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;
const { activeCell, liveReading, labModel, speedColor } = await import(`data:text/javascript;base64,${Buffer.from(compiled).toString('base64')}`);
const m = (value) => ({ value, reason: value === null ? 'Sensor unavailable' : null });
const host = (id) => ({ id, utc: 100, reachable: true, metrics: {}, definitions: {} });
const cell = (id, sender, receiver) => ({ id, factors: { sender, receiver, corpus: 'test' }, metrics: {} });
const a = cell('a', 'client', 'server-pool'), b = cell('b', 'server-pool', 'client');
const series = (runner, source, values, host) => ({ runner, source, host, staleAfter: 5,
  definitions: Object.fromEntries(Object.keys(values).map((k) => [k, { label: k, unit: k === 'diskWriteRate' ? 'MiB/s' : 'Mbps' }])),
  linkRate: m(10000), points: [{ utc: 100, metrics: Object.fromEntries(Object.entries(values).map(([k, v]) => [k, m(v)])) }] });
function fixture() {
  return { schemaVersion: 1, site: null, hosts: { client: host('client'), server: host('server'), 'server-pool': host('server-pool') },
    runners: { client: { id: 'client', utc: 100, state: 'running', reachable: true, host: host('client'),
      current: { id: 'job', state: 'running', detail: 'a block 0 attempt 0 xs', cells: [a, b], samples: [{ cell: 'b' }], progress: {}, comparisons: [] } } },
    telemetry: { client: { nic: series('client', 'nic', { networkRate: 8000, sendRate: 8000, receiveRate: 10 }),
      sensors: series('client', 'host:server', { cpuBusy: 40, temperature: null, dirtyBytes: 262144 }, 'server'),
      disk: series('client', 'disk:server:sda', { diskWriteRate: 200 }, 'server') } },
    runs: [], results: [], events: [], started: 0 };
}

test('speed colors normalize to each link capacity, clamp saturation and preserve missing readings', () => {
  assert.equal(speedColor(0, 1000), '#ef6579');
  assert.equal(speedColor(500, 1000), '#f4ad65');
  assert.equal(speedColor(1000, 1000), '#35df83');
  assert.equal(speedColor(944, 1000), speedColor(9440, 10000));
  assert.notEqual(speedColor(944, 1000), speedColor(944, 10000));
  assert.equal(speedColor(10500, 10000), '#35df83');
  assert.equal(speedColor(null, 1000), '#64748b');
  assert.equal(speedColor(500, null), '#64748b');
  assert.equal(speedColor(500, 0), '#64748b');
});

test('threejs is an enabled, metric-free configurable navbar view', () => {
  const config = loadSite(new URL('../site.json', import.meta.url).pathname);
  assert.deepEqual(config.views.find((v) => v.id === 'threejs'), { id: 'threejs', label: 'threejs' });
  const standalone = structuredClone(config); delete standalone.report;
  standalone.views = [{ id: 'threejs', label: 'threejs' }];
  assert.equal(validateSite(standalone).views[0].id, 'threejs');
});

test('direction follows the current cell and reverses receive/send relative to the observed host', () => {
  const state = fixture();
  let model = labModel(state, 101, true);
  assert.equal(model.links[0].forward.value, 8000);
  assert.equal(model.links[0].reverse.value, 10);
  assert.equal(model.links[0].arm, 'xs');
  state.runners.client.current.detail = 'b block 0 attempt 1 xs-best';
  model = labModel(state, 101, true);
  assert.equal(model.links[0].forward.value, 10);
  assert.equal(model.links[0].reverse.value, 8000);
  assert.equal(model.links[0].sender, 'server-pool');
});

test('previous samples never invent an active transfer; paused, unreachable and stale runners stop flow', () => {
  for (const edit of [
    (s) => s.runners.client.current.detail = 'verifying the corpus',
    (s) => s.runners.client.state = 'paused',
    (s) => s.runners.client.reachable = false,
    (s) => s.runners.client.utc = 1,
  ]) {
    const state = fixture(); edit(state);
    const link = labModel(state, 101, true).links[0];
    assert.equal(link.active, false); assert.equal(link.forward.value, null); assert.equal(link.reverse.value, null);
  }
  assert.equal(activeCell({ cells: [a, b], detail: 'a-extra block 0 attempt 0 xs' }), null);
});

test('stale readings and disconnection retain missing values instead of animating the last burst', () => {
  const state = fixture();
  assert.equal(liveReading(state.telemetry.client.nic, 'sendRate', 106).value, null);
  let model = labModel(state, 106, true);
  assert.equal(model.links[0].traffic.value, null); assert.equal(model.links[0].forward.value, null);
  model = labModel(state, 101, false);
  assert.equal(model.links[0].active, false);
  assert.equal(model.links[0].traffic.value, null);
  assert.equal(model.hosts.find((h) => h.id === 'server').disks[0].reading.value, null);
  state.telemetry.client.nic.points[0].metrics.sendRate = m(0);
  assert.equal(labModel(state, 101, true).links[0].forward.value, 0);
});

test('storage aliases share physical host sensors; unavailable sensors stay missing and repeated device sources are deduplicated', () => {
  const state = fixture();
  state.telemetry.other = { duplicate: structuredClone(state.telemetry.client.disk) };
  let model = labModel(state, 101, true);
  assert.equal(model.physical['server-pool'], 'server');
  const server = model.hosts.find((h) => h.id === 'server');
  assert.deepEqual(server.endpoints, ['server', 'server-pool']);
  assert.equal(server.cpu.value, 40); assert.equal(server.temperature.value, null);
  assert.equal(server.disks.length, 1);
  state.telemetry.client.separate = series('client', 'host:server-pool', { cpuBusy: 5 }, 'server-pool');
  model = labModel(state, 101, true);
  assert.equal(model.physical['server-pool'], 'server-pool');
});

test('an interface on an unrelated driver cannot invent traffic direction', () => {
  const state = fixture();
  state.telemetry.client.nic.host = 'observer';
  const link = labModel(state, 101, true).links[0];
  assert.equal(link.forward.value, null); assert.equal(link.reverse.value, null);
  assert.equal(link.traffic.value, 8000);
});
