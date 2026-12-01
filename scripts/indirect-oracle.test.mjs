import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { measure } from './indirect-oracle.mjs';

const functions = ids => ids.map((id, index) => ({ id, file: 'src/lib.rs', line: index + 1 }));
const pair = (from, to, kind = 'dyn', via) => ({ from, to, kind, via });

test('audits every dyn edge, detects callback/spawn overlap, and compares mono pairs to all edges', () => {
  const edges = [pair('a', 'v'), pair('a', 'm'), pair('a', 'd'), pair('a', 'ambiguous'),
    pair('b', 'absent'), pair('b', 'm', 'call', 'callback iterator'), pair('v', 'd', 'spawn')];
  const ir = { pairs: [pair('a', 'm'), pair('b', 'm'), pair('m', 'd'), pair('v', 'd')],
    vtableTargets: ['v'], monoTargets: ['v', 'm'], unresolvedTargets: ['ambiguous'],
    parseMs: 12, contractMs: 2, irBytes: 123, indirectSsaCalls: 4, ambiguousDebugMap: 1 };
  const r = measure({ functions: functions(['a', 'b', 'v', 'm', 'd', 'ambiguous']), edges }, ir);
  const { fanout, ...totals } = r.dynAudit;
  assert.deepEqual(totals, { total: 5, inVtable: 1, monoOnly: 1, neitherDead: 1, unresolvedTarget: 2 });
  assert.deepEqual(fanout['3-5'], { callers: 1, total: 4, inVtable: 1, monoOnly: 1,
    neitherDead: 1, unresolvedTarget: 1 });
  assert.equal(fanout['1'].unresolvedTarget, 1);
  assert.deepEqual(r.monoRecall, { matched: 3, total: 4, percent: 75, missing: 1,
    topMissing: [pair('m', 'd')] });
  for (const audit of [r.callbackAudit, r.spawnAudit]) {
    assert.deepEqual(audit, { total: 1, matched: 1, percent: 100 });
  }
  assert.equal(r.indirectSsaCalls, 4);
  assert.ok(r.precisionSample.some(row => row.from === 'b' && row.to === 'm'
    && row.from_file === 'src/lib.rs:2' && row.to_file === 'src/lib.rs:4'
    && row.via === 'callback iterator' && row.ir_status === 'monoPair'));
});

test('samples 80 distinct pairs with stable SHA-256 ordering and per-stratum quotas', () => {
  const edges = [];
  const strata = { '1': 10, '2': 15, '3-5': 20, '6-10': 15, '11+': 10, callback: 5, spawn: 5 };
  for (const size of [1, 2, 3, 6, 11]) {
    for (let caller = 0; caller < 24; caller++) {
      for (let to = 0; to < size; to++) edges.push(pair('caller' + size + '/' + caller, 'to' + to));
    }
  }
  for (let i = 0; i < 10; i++) {
    edges.push(pair('callback' + i, 'cb', 'call', 'callback f'), pair('spawn' + i, 'task', 'spawn'));
  }
  edges.push(edges[0], edges[0]);
  const base = { edges, functions: functions([...new Set(edges.flatMap(e => [e.from, e.to]))]) };
  const ir = { pairs: [] };
  const first = measure(base, ir).precisionSample;
  assert.equal(first.length, 80);
  assert.equal(new Set(first.map(e => JSON.stringify([e.from, e.to]))).size, 80);
  assert.deepEqual(first, measure({ ...base, edges: edges.toReversed() }, ir).precisionSample);
  for (const [bucket, quota] of Object.entries(strata)) {
    const selected = first.filter(row => row.bucket === bucket);
    assert.equal(selected.length, quota);
    const hashes = selected.map(({ from, to }) => createHash('sha256')
      .update(JSON.stringify([from, to])).digest('hex'));
    assert.deepEqual(hashes, hashes.toSorted());
  }
});
