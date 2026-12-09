import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { briefSourceKey, experimentBrief } from '../src/experiment-brief.ts';

const spec = { id: 'repeat', kind: 'screening', primary: 'wall_s', hypothesis: 'Test repeat syncs.', delta: .05, blocks: 4, control: 'rsync',
  arms: [{name:'rsync',tool:'rsync',flags:['-aH']},{name:'xs',tool:'xs',flags:['-aH'],rev:'abc'}],
  matrix:{link:'direct',corpus:['real-psample'],scenario:['noop'],direction:['mac>mars'],client:['sender'],cache:['warm']} };
const question = 'Which tool checks unchanged files faster?';

test('cached explanations survive object key order but expire when the experiment changes', () => {
  const key = briefSourceKey(spec, question);
  const reordered = Object.fromEntries(Object.entries(spec).reverse());
  assert.equal(briefSourceKey(reordered, question), key);
  assert.notEqual(briefSourceKey({...spec, blocks:8}, question), key);
  assert.notEqual(briefSourceKey({...spec, arms:[...spec.arms,{name:'compressed',tool:'xs',flags:['-az']}]}, question), key);
  assert.notEqual(briefSourceKey(spec, 'A different question?'), key);
  const saved = {sourceKey:key,model:'claude-sonnet-5-5',title:'Checking unchanged files',summary:'A comparison.',why:'Repeat backups.',method:'Measure elapsed time.'};
  assert.equal(experimentBrief(spec, question, saved), saved);
  assert.notEqual(experimentBrief({...spec, blocks:8}, question, saved).model, saved.model);
});

test('new and question-only experiments have explanations without invented results', () => {
  const brief = experimentBrief(spec, question);
  assert.equal(brief.summary, question);
  assert.match(brief.why, /Repeat backups/);
  assert.match(brief.method, /total elapsed time/);
  assert.equal(brief.model, '');
  assert.equal(experimentBrief(undefined, question).summary, question);
  assert.match(experimentBrief({...spec, primary:'durable_s'}, question).method, /durably written/);
});

test('authored brief cache has bounded text and Sonnet 5.5 provenance', () => {
  const briefs = JSON.parse(readFileSync(new URL('../src/content/experiment-briefs.json', import.meta.url), 'utf8'));
  assert.ok(Object.keys(briefs).length > 0);
  for (const brief of Object.values(briefs)) {
    assert.match(brief.model, /^claude-sonnet-5-5(?:-|$)/);
    assert.match(brief.sourceKey, /^[0-9a-f]{8}$/);
    for (const key of ['title','summary','why','method']) {
      assert.equal(typeof brief[key], 'string');
      assert.ok(brief[key].length > 0 && brief[key].length <= 1200);
    }
  }
});
