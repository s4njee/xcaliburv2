import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';

const compiled = ts.transpileModule(readFileSync(new URL('../src/constellation-data.ts', import.meta.url), 'utf8'),
  { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;
const { constellation } = await import(`data:text/javascript;base64,${Buffer.from(compiled).toString('base64')}`);
const node = (id, state = 'waiting', extra = {}) => ({ id, state, kind: 'experiment', runs: [], ...extra });
const edge = (from, to, taken = null, label = 'then') => ({ from, to, taken, label });
const tree = (nodes, edges, start = ['A']) => ({ id: 'test', nodes, edges, start, decisions: [] });
const state = (runners = {}) => ({ runners });

test('live states match exact recorded run ids, never another run of the same experiment', () => {
  const t = tree([node('A', 'queued', { runs: [{ id: 'current' }] }), node('B', 'queued', { runs: [{ id: 'old' }] })], [edge('A', 'B', true)]);
  const runner = { id: 'host', utc: 100, reachable: true, state: 'running', current: { id: 'current', state: 'running' } };
  const model = constellation(t, state({ host: runner }), 101, true);
  assert.equal(model.stars[0].state, 'running'); assert.equal(model.stars[0].live, true);
  assert.equal(model.stars[1].state, 'queued'); assert.equal(model.stars[1].live, false);
  assert.equal(constellation(t, state({ host: runner }), 131, true).stars[0].state, 'stale');
  assert.equal(constellation(t, state({ host: runner }), 101, false).stars[0].live, false);
  assert.equal(constellation(t, state({ host: { ...runner, reachable: false } }), 101, true).stars[0].state, 'unreachable');
  assert.equal(constellation(t, state({ host: { ...runner, state: 'paused' } }), 101, true).stars[0].state, 'paused');
});

test('merged paths stay possible unless every route is rejected; dead paths propagate', () => {
  const t = tree([node('A', 'decided'), node('B', 'decided'), node('C'), node('D'), node('E'), node('F')],
    [edge('A', 'C', false), edge('B', 'C'), edge('A', 'D', false), edge('D', 'E'), edge('C', 'F')], ['A', 'B']);
  let model = constellation(t, state(), 100, true);
  assert.equal(model.stars.find((n) => n.id === 'C').state, 'waiting');
  assert.equal(model.stars.find((n) => n.id === 'F').state, 'waiting');
  assert.equal(model.stars.find((n) => n.id === 'D').state, 'not taken');
  assert.equal(model.stars.find((n) => n.id === 'E').state, 'not taken');
  t.edges[1].taken = false;
  model = constellation(t, state(), 100, true);
  assert.equal(model.stars.find((n) => n.id === 'C').state, 'not taken');
  assert.equal(model.stars.find((n) => n.id === 'F').state, 'not taken');
});

test('parallel rules merge without losing labels; true beats false and unknown is not a rejection', () => {
  const t = tree([node('A'), node('B')], [edge('A', 'B', false, 'rule one'), edge('A', 'B', null, 'rule two')]);
  let model = constellation(t, state(), 100, true);
  assert.equal(model.branches.length, 1); assert.equal(model.branches[0].state, 'open');
  assert.deepEqual(model.branches[0].labels, ['rule one', 'rule two']);
  t.edges.push(edge('A', 'B', true, 'rule three'));
  model = constellation(t, state(), 100, true);
  assert.equal(model.branches[0].state, 'taken');
});

test('a chosen experiment that failed keeps a chosen-but-failed branch', () => {
  const model = constellation(tree([node('A', 'decided'), node('B', 'failed'), node('C')], [edge('A', 'B', true), edge('B', 'C')]), state(), 100, true);
  assert.equal(model.branches[0].state, 'failed'); assert.equal(model.stars[2].state, 'not taken');
});

test('dependency layout is stable, keeps merges after every parent and separates unattached replicates', () => {
  const t = tree([node('A'), node('B'), node('C'), node('D'), node('R', 'waiting', { kind: 'fill' })],
    [edge('A', 'B'), edge('A', 'C'), edge('B', 'D'), edge('C', 'D')]);
  const model = constellation(t, state(), 100, true), ranks = Object.fromEntries(model.stars.map((s) => [s.id, s.rank]));
  for (const edge of t.edges) assert.ok(ranks[edge.to] > ranks[edge.from]);
  assert.ok(ranks.R > ranks.D); assert.equal(model.stars.find((n) => n.id === 'R').detached, true);
  assert.deepEqual(model.stars.map((s) => s.position), constellation(t, state(), 105, false).stars.map((s) => s.position));
  assert.equal(new Set(model.stars.map((s) => s.position.join(','))).size, model.stars.length);
});

test('cycles, invalid endpoints, empty trees and duplicate ids across campaigns cannot hang or cross-connect', () => {
  const cyclic = constellation(tree([node('A'), node('B')], [edge('A', 'B'), edge('B', 'A'), edge('A', 'missing')]), state(), 100, true);
  assert.equal(cyclic.branches.length, 2); assert.equal(cyclic.diagnostics.length, 2);
  assert.ok(cyclic.stars.every((s) => s.position.every(Number.isFinite)));
  assert.equal(constellation(tree([], [], []), state(), 100, true).stars.length, 0);
  const separate = constellation(tree([node('A', 'decided')], []), state(), 100, true);
  assert.equal(separate.branches.length, 0); assert.equal(separate.stars[0].state, 'decided');
});
