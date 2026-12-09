import assert from 'node:assert/strict';
import { test } from 'node:test';
import { idleSummary, timeWindow, transferWindow } from '../src/network.ts';

test('elapsed-time axis is fixed, with the live right edge just inside it', () => {
  const axis = timeWindow(100, 100);
  assert.deepEqual(axis.range, [-90, 1]);
  assert.deepEqual(axis.ticks, [-90, -60, -30, 0]);
  assert.deepEqual(axis.labels, ['1.5 min ago', '1 min ago', '30 s ago', 'now']);
  assert.ok(axis.range[1] > axis.ticks.at(-1));
  assert.equal(axis.reference, 100);
  // The axis does not move as the data end advances; only the reference does.
  const later = timeWindow(101, 101);
  assert.deepEqual(later.ticks, axis.ticks);
  assert.deepEqual(later.labels, axis.labels);
  assert.equal(later.reference, 101);
});

test('a retained transfer ages left along a fixed axis instead of dragging it right', () => {
  const axis = timeWindow(100, 145, 60);
  assert.deepEqual(axis.ticks, [-60, 0]);
  assert.deepEqual(axis.labels, ['1 min ago', 'now']);
  assert.ok(axis.ticks.every(tick => tick >= axis.range[0] && tick <= axis.range[1]));
  // Its end sits 45 s left of the right edge, and further left as the reference advances, while
  // the ticks stay exactly where they were.
  assert.equal(100 - axis.reference, -45);
  const later = timeWindow(100, 160, 60);
  assert.deepEqual(later.ticks, axis.ticks);
  assert.equal(100 - later.reference, -60);
});

const point = (utc, value) => ({ utc, metrics: { networkRate: { value, reason: value === null ? 'missing' : null } } });

test('cut the idle tail and keep the transfer after it leaves the live window', () => {
  const points = [point(1, 0.2), point(2, 400), point(3, 600), point(4, 0.2)];
  const window = transferWindow(points, 'networkRate');
  assert.equal(window.at(-1).utc, 3);
  assert.deepEqual(transferWindow([point(100, 0.2)], 'networkRate', window), window);
  const summary = idleSummary(window.map(p => p.metrics.networkRate.value), 0.2, 'Mbps', 100, window.map(p => p.utc));
  assert.equal(summary.value, 500);
  assert.match(summary.caption, /97 s ago/);
});

test('a new transfer replaces the retained window and active traffic stays live', () => {
  const old = [point(1, 400)];
  assert.deepEqual(transferWindow([point(100, 800)], 'networkRate', old), [point(100, 800)]);
  assert.equal(idleSummary([400], 400, 'Mbps', 1, [1]), null);
});

test('idle without a recorded transfer shows no misleading speed; gauges retain real low values', () => {
  assert.deepEqual(transferWindow([point(1, 0.2), point(2, null)], 'networkRate'), []);
  assert.equal(idleSummary([0.2], 0.2, 'Mbps', 1, [1]).value, null);
  assert.equal(idleSummary([0.2], 0.2, 'W', 1, [1]), null);
  assert.equal(idleSummary([400], null, 'Mbps', 100, [1]), null);
});
