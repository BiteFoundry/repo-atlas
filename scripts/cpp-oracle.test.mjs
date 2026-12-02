import assert from 'node:assert/strict';
import test from 'node:test';
import { measure } from './cpp-oracle.mjs';

const edge = (from, to, kind = 'call', conf) => ({ from, to, kind, conf });
const pair = (from, to, direct) => ({ from, to, direct, sampleIrChain: [] });
const emptyScan = { pairs: [], vtableTargets: [], monoTargets: [] };

test('recall counts unique pairs independently in each class against all edge kinds', () => {
  const base = {
    functions: [{ id: 'a', file: 'src/main.cc', line: 12 }],
    edges: [edge('a', 'b', 'dyn'), edge('a', 'd', 'spawn')],
  };
  const report = measure(base, { ...emptyScan, pairs: [
    pair('a', 'b', true), pair('a', 'b', true), pair('a', 'b', false),
    pair('a', 'c', true), pair('a', 'd', false), pair('a', 'e', false),
  ] });
  assert.equal(report.directRecall.percent, 50);
  assert.equal(report.directRecall.topMissingByKind.call[0].to, 'c');
  assert.equal(report.directRecall.topMissing[0].fromLine, 12);
  assert.equal(report.monoRecall.matched, 2);
  assert.equal(report.monoRecall.total, 3);
  assert.deepEqual(report.monoRecall.topMissing.map(p => p.to), ['e']);
});

test('dyn upper bound excludes targets with either kind of IR evidence', () => {
  const base = { functions: [], edges: ['b', 'c', 'd'].map(to => edge('a', to, 'dyn')) };
  const report = measure(base, { ...emptyScan, vtableTargets: ['b'], monoTargets: ['c'] });
  assert.deepEqual(report.dynAudit, { total: 3, neitherDead: 1 });
  assert.equal(report.directRecall.percent, null);
  assert.equal(report.monoRecall.percent, null);
});

test('samples inferred calls and indirect kinds across all occupied strata deterministically', () => {
  const edges = [edge('call', 'a', 'call', 'inferred'), edge('direct', 'a'),
    edge('worker', 'a', 'spawn'), edge('chan', 'a', 'chan'), edge('one', 'a', 'dyn'),
    edge('one', 'a', 'call', 'inferred'), { ...edge('one', 'a', 'dyn'), via: 'other dispatch' }];
  for (const count of [2, 3, 6, 11]) {
    for (let i = 0; i < count; i++) edges.push(edge(`fanout-${count}`, String(i), 'dyn'));
  }
  const functions = [{ id: 'one', file: 'example.cpp', line: 16 }];
  const report = measure({ functions, edges }, emptyScan, 8);
  const reversed = measure({ functions, edges: [...edges].reverse() }, emptyScan, 8);
  assert.deepEqual(report.precisionSample, reversed.precisionSample);
  assert.equal(report.indirectPopulation, 26);
  assert.equal(report.precisionSample.length, 8);
  assert.deepEqual(Object.keys(report.precisionStrata), [
    'call/1', 'chan/1', 'dyn/1', 'dyn/11+', 'dyn/2', 'dyn/3..5', 'dyn/6..10', 'spawn/1',
  ]);
  assert.ok(Object.values(report.precisionStrata).every(s => s.sampled === 1));
  assert.equal(report.precisionSample.find(p => p.from === 'one').from_file, 'example.cpp:16');
  assert.equal(measure({ functions, edges }, emptyScan).precisionSample.length, 26);
});
