import assert from 'node:assert/strict';
import { test } from 'node:test';
import { describeFlags, experimentContext } from '../src/experiment-context.ts';

const m = value => ({ value, reason: value === null ? 'not recorded' : null });
const cell = (id, corpus, bytes, files) => ({ id, factors: {corpus, scenario:'fresh'}, metrics:{bytes:m(bytes),files:m(files)} });

test('flag explanations distinguish archive, hard-link preservation, compression and level', () => {
  assert.match(describeFlags(['-aH']), /preserves hard links/);
  assert.doesNotMatch(describeFlags(['-aH']), /compresses/);
  assert.match(describeFlags(['-aHz']), /compresses transferred data/);
  assert.match(describeFlags(['-az','--compress-level=1']), /compression level 1/);
});

test('settings come from the exact arm options and corpus sizes are not doubled for two directions', () => {
  const current={experiment:'example',cells:[cell('old','old-corpus',99,1)]};
  const run={arms:[{name:'xs-z',tool:'xs',parameters:{flags:['-aH']}},{name:'baseline',tool:'rsync',parameters:{flags:['-a']}}],
    cells:[cell('push','projects',1000,20),cell('pull','projects',1000,20)]};
  const info=experimentContext(current,run);
  assert.deepEqual(info.arms[0].flags,['-aH']);
  assert.doesNotMatch(info.arms[0].description,/compresses/);
  assert.deepEqual(info.corpora,[{name:'projects',description:null,bytes:1000,files:20}]);
});

test('missing run settings remain missing, and an unmeasured corpus has no invented counts', () => {
  const info=experimentContext({experiment:'N1g-compress-cost',cells:[cell('pending','large-mixed',null,null)]});
  assert.deepEqual(info.arms,[]);
  assert.equal(info.corpora[0].bytes,null);
  assert.equal(info.corpora[0].files,null);
  assert.match(info.importance,/CPU/);
});
