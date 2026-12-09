import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolvedCount, resolvedQuestions } from '../src/resolved.ts';

const m = (value) => ({ value, reason: value === null ? 'not recorded' : null });

// The page passes the site's link names in; the generator itself stays free of presentation.
const NAME = (id) => ({ 'mac-mars-10g': 'Mac ↔ mars (10 GbE, X540)' })[id] ?? id;
const resolve = (state) => resolvedQuestions(state, NAME);

const run = (over = {}) => ({
  schemaVersion: 1, key: `macmars/${over.experiment ?? 'MA1-x'}/${over.run ?? '20260101T000000Z-MA1-x'}`,
  group: 'macmars', experiment: 'MA1-x', run: '20260101T000000Z-MA1-x', kind: 'screening',
  hypothesis: 'xs copies the tree faster than rsync', question: null,
  answer: 'xs was faster than rsync in both cells, at 2.00× the speed.',
  design: { primaryMetric: 'duration', controlArm: 'rsync', delta: 0.05, parameters: {} },
  driver: 'mac', hosts: [], links: ['mac-mars-10g'], linkRate: m(10000),
  started: 100, ended: 200, sampleCount: 8, valid: 8, voided: 0, planned: 8, state: 'complete',
  arms: ['rsync', 'xs'], factors: { corpus: ['real-psample'] }, cells: 2, stamp: '1',
  ...over,
});

const analysis = (over = {}) => ({
  group: 'macmars', experiment: 'MA1-x', kind: 'screening', metric: 'duration', comparisons: 2,
  verdicts: { faster: 2 }, cells: 2, arms: ['rsync', 'xs'], runs: 1, lastRun: '20260101T000000Z-MA1-x', mtime: 200,
  ...over,
});

const spec = (arms, over = {}) => ({
  id: 'MA1-x', kind: 'screening', hypothesis: null, primary: 'wall_s', delta: 0.05, blocks: 4, control: 'rsync', arms,
  matrix: { link: 'mac-mars-10g', corpus: ['real-psample'], scenario: ['noop'], direction: ['mac>mars'], client: ['initiator'], cache: ['warm'] },
  ...over,
});

const shipped = [
  { name: 'rsync', tool: 'rsync', flags: ['-aH'] },
  { name: 'xs', tool: 'xs', flags: ['-aH'] },
];

const state = (runs, results = [], specs = {}) => ({
  schemaVersion: 1, site: null, runners: {}, hosts: {}, results, runs, events: [], telemetry: {}, started: 0, trees: [], specs,
});

test('a finished run becomes one entry, the most recent first', () => {
  const entries = resolve(state([
    run({ experiment: 'older', ended: 100 }),
    run({ experiment: 'newer', ended: 900 }),
  ]));
  assert.deepEqual(entries.map((e) => e.experiment), ['newer', 'older']);
  assert.equal(resolvedCount(state([run({ experiment: 'older', ended: 100 }), run({ experiment: 'newer', ended: 900 })])), 2);
});

test('only finished runs with an answer resolve a question', () => {
  const entries = resolve(state([
    run({ experiment: 'still-running', state: 'running' }),
    run({ experiment: 'stopped-early', state: 'stopped' }),
    run({ experiment: 'no-samples', answer: null }),
    run({ experiment: 'answered' }),
  ]));
  assert.deepEqual(entries.map((e) => e.experiment), ['answered']);
});

test('the latest finished run speaks for an experiment, and the count is kept', () => {
  const entries = resolve(state([
    run({ experiment: 'MA1-x', run: '20260101T000000Z-MA1-x', ended: 100 }),
    run({ experiment: 'MA1-x', run: '20260202T000000Z-MA1-x', ended: 500, answer: 'xs was faster than rsync in both cells, at 3.00× the speed.' }),
  ]));
  assert.equal(entries.length, 1);
  assert.equal(entries[0].runs, 2);
  assert.match(entries[0].sentences[0], /latest of 2 finished runs/);
  assert.match(entries[0].sentences[1], /3\.00×/);
});

test('the sentences cover the setup, the answer, the verdicts, the limits and the change', () => {
  const [entry] = resolve(state([run()], [analysis()], { 'MA1-x': spec(shipped) }));
  assert.equal(entry.sentences.length, 5);
  assert.match(entry.sentences[0], /screening experiment on Mac ↔ mars \(10 GbE, X540\) with 2 arms against the rsync control/);
  assert.match(entry.sentences[0], /8 of 8 planned samples came out valid/);
  assert.match(entry.sentences[1], /^Its own samples say: xs was faster/);
  assert.match(entry.sentences[2], /^The analysis records 2 comparisons, all faster\.$/);
  assert.match(entry.sentences[3], /Every comparison had its planned blocks/);
  assert.match(entry.sentences[4], /^Development change considered for xsync: none from this run — it measured the settings it ships with \(-aH\) on warm no-op copies of real-psample, and the shipped settings came out ahead\.$/);
});

test('an unanalysed experiment says so and proposes no change', () => {
  const [entry] = resolve(state([run()], [], { 'MA1-x': spec(shipped) }));
  assert.equal(entry.sentences.length, 4);
  assert.match(entry.sentences[2], /analysis has not been written/);
  assert.match(entry.sentences[3], /^Development change considered for xsync: none from this run/);
  assert.match(entry.sentences[3], /it has not been analysed yet/);
});

test('a setting the experiment tried as a new default is the change under consideration', () => {
  const arms = [...shipped, { name: 'xs-best', tool: 'xs', flags: ['-aH', '--no-atomic'] }];
  const [entry] = resolve(state([run()], [analysis()], { 'MA1-x': spec(arms) }));
  assert.match(entry.sentences[4], /^Development change considered for xsync: whether --no-atomic should become the default for warm no-op copies of real-psample — the comparisons favour it\.$/);
});

test('several trial settings are listed together, and mixed evidence is not overclaimed', () => {
  const arms = [
    { name: 'rsync', tool: 'rsync', flags: ['-aH'] },
    { name: 'xs', tool: 'xs', flags: ['-aH'] },
    { name: 'xs-best', tool: 'xs', flags: ['-aH', '--no-atomic'] },
    { name: 'xs-O', tool: 'xs', flags: ['-aH', '-O'] },
  ];
  const [entry] = resolve(state([run()], [analysis({ verdicts: { faster: 1, slower: 1 } })], { 'MA1-x': spec(arms) }));
  assert.match(entry.sentences[4], /which of --no-atomic and -O should become the default/);
  assert.match(entry.sentences[4], /the comparisons are mixed/);
});

test('compression is recognised as the setting on trial', () => {
  const arms = [
    { name: 'xs', tool: 'xs', flags: ['-a'] },
    { name: 'xs-z', tool: 'xs', flags: ['-az'] },
    { name: 'rsync', tool: 'rsync', flags: ['-a'] },
  ];
  const [entry] = resolve(state([run()], [analysis({ verdicts: { slower: 2 } })], { 'MA1-x': spec(arms, { matrix: { link: 'lan', corpus: ['large-text'], scenario: ['fresh'], direction: ['neo>freya'], client: ['initiator'], cache: ['warm'] } }) }));
  assert.match(entry.sentences[4], /whether -az should become the default for fresh copies of large-text/);
  assert.match(entry.sentences[4], /the comparisons argue against it/);
});

test('voided samples and short cells are reported as estimates, not results', () => {
  const [entry] = resolve(state([run({ voided: 3, planned: 32, valid: 29 })], [analysis({ verdicts: { faster: 1, 'too few blocks': 1 } })], { 'MA1-x': spec(shipped) }));
  assert.match(entry.sentences[2], /^The analysis records 2 comparisons: 1 faster and 1 with too few blocks\.$/);
  assert.match(entry.sentences[3], /3 samples were voided and 1 comparisons still lack their planned blocks/);
  assert.match(entry.sentences[4], /the shipped settings came out ahead/);
});

test('a run with no conclusive comparison settles nothing', () => {
  const [entry] = resolve(state([run()], [analysis({ verdicts: { 'too few blocks': 4 } })], { 'MA1-x': spec(shipped) }));
  assert.match(entry.sentences[4], /the comparisons do not settle it yet/);
});

test('an experiment with neither a written question nor a hypothesis is not a resolved question', () => {
  assert.deepEqual(resolve(state([run({ question: null, hypothesis: null })])), []);
  assert.equal(resolvedCount(state([run({ question: null, hypothesis: null })])), 0);
});
