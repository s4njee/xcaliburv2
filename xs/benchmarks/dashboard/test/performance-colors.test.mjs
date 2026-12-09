import { test } from 'node:test';
import assert from 'node:assert/strict';
import { comparisonColor, FASTER_BLUE, SLOWER_RED } from '../src/performance-colors.ts';

test('speed and throughput use blue above the control, red below it', () => {
  assert.equal(comparisonColor(1.4, 1, true, 'grey'), FASTER_BLUE);
  assert.equal(comparisonColor(0.7, 1, true, 'grey'), SLOWER_RED);
});

test('duration uses blue below the control, red above it', () => {
  assert.equal(comparisonColor(40, 60, false, 'grey'), FASTER_BLUE);
  assert.equal(comparisonColor(90, 60, false, 'grey'), SLOWER_RED);
});

test('the control and missing comparisons remain neutral', () => {
  assert.equal(comparisonColor(1, 1, true, 'grey'), 'grey');
  assert.equal(comparisonColor(2, undefined, true, 'grey'), 'grey');
  assert.equal(comparisonColor(NaN, 1, true, 'grey'), 'grey');
});
