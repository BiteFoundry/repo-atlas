// Checks the viewer's engine (viewer/dist/engine.js with the WebAssembly engine, built by
// scripts/build-viewer.sh) against the golden files, which the Rust engine writes
// (cargo run -p atlas-engine --example golden). Also checks scripts/lib/hash.mjs against fixtures/hash.
// usage: node scripts/golden.mjs --check [--engine <script>]
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';
import { normalizeRust, bodyHash } from './lib/hash.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
if (!process.argv.includes('--check')) {
  console.error('정답 파일은 Rust 엔진이 씀: cargo run -p atlas-engine --example golden\n이 스크립트는 확인만 함: node scripts/golden.mjs --check');
  process.exit(2);
}
const check = true;
const ei = process.argv.indexOf('--engine');
const enginePath = ei > 0 ? process.argv[ei + 1] : join(root, 'viewer/dist/engine.js');
vm.runInThisContext(readFileSync(enginePath, 'utf8'), { filename: enginePath });
const ENG = globalThis.AtlasEngine;
if (typeof ENG.init === 'function') await ENG.init(readFileSync(join(dirname(enginePath), 'atlas.wasm')));
const json = v => JSON.stringify(v, null, 1) + '\n';

const edgeKey = (from, e) => from + '>' + e.to + ':' + e.k;
function snapshotOut(snap, sha) {
  const fns = Object.keys(snap.F);
  const shortest = {}, kinship = {};
  for (const c of snap.CMDS) {
    const sp = ENG.shortest(snap, c.id);
    shortest[c.id] = fns.filter(id => sp.has(id)).map(id => { const b = sp.get(id); return [id, b.d, b.ind, b.prev]; });
  }
  for (const id of fns) kinship[id] = ENG.kinship(snap, id).map(k => [k.c.id, k.d, k.ind, k.via]);
  return { commit: sha, functions: fns, edges: Object.entries(snap.E).flatMap(([a, es]) => es.map(e => edgeKey(a, e))),
    commands: snap.CMDS.map(c => c.id), shortest, kinship };
}
function diffOut(A, D) {
  const ids = s => Object.keys(D.st).filter(id => D.st[id] === s);
  const ue = Object.entries(D.U.E).flatMap(([a, es]) => es.map(e => [a, e]));
  return {
    base: A.commits[D.bi].sha, head: A.commits[D.hi].sha,
    functions: { added: ids('add'), modified: ids('mod'), removed: ids('del') },
    edges: { added: ue.filter(([, e]) => e.d === 'add').map(([a, e]) => edgeKey(a, e)), removed: ue.filter(([, e]) => e.d === 'del').map(([a, e]) => edgeKey(a, e)) },
    commandsAdded: D.cmdNew,
    files: D.files,
    impact: D.impact.map(x => Object.assign({ command: x.c.id, kind: x.kind, d: x.d, ind: x.ind, via: x.via, path: x.ids, edgeKinds: x.edges.map(e => e.k) }, x.group ? { group: x.group.id } : {})),
    tests: D.tests.map(t => ({ name: t.name, reason: t.reason })),
    skipped: D.skipped.map(t => t.name),
    rules: D.rules.map(r => ({ id: r.id, level: r.level, hit: r.hit, evidence: r.evidence })),
    verdict: D.verdict,
  };
}

const problems = [];
const emit = (path, value) => {
  const text = json(value);
  if (!existsSync(path) || readFileSync(path, 'utf8') !== text) problems.push('다름: ' + path.slice(root.length + 1));
};

for (const name of readdirSync(join(root, 'fixtures'))) {
  const dataPath = join(root, 'fixtures', name, 'atlas-data.json');
  if (!existsSync(dataPath)) continue;
  const DATA = JSON.parse(readFileSync(dataPath, 'utf8'));
  const A = ENG.load(DATA), out = join(root, 'fixtures', name, 'golden');
  emit(join(out, 'snapshots.json'), A.commits.map((c, i) => snapshotOut(A.snapshot(i), c.sha)));
  const diffs = [];
  for (let bi = 0; bi < A.commits.length; bi++) for (let hi = bi + 1; hi < A.commits.length; hi++) diffs.push(diffOut(A, A.diff(bi, hi)));
  emit(join(out, 'diffs.json'), diffs);
  const qp = join(root, 'fixtures', name, 'queries.json');
  const queries = ((DATA.ui && DATA.ui.samples) || []).concat(existsSync(qp) ? JSON.parse(readFileSync(qp, 'utf8')).queries : []);
  const last = A.snapshot(A.commits.length - 1);
  emit(join(out, 'search.json'), queries.map(q => ({ q, tokens: ENG.tokens(q), results: ENG.search(last, q).map(r => [r.f.id, r.s]) })));
  console.log(name + ': 스냅샷 ' + A.commits.length + ', 비교 ' + diffs.length + ', 검색 ' + queries.length);
}

if (check) {
  const { cases } = JSON.parse(readFileSync(join(root, 'fixtures/hash/cases.json'), 'utf8'));
  const groups = {};
  for (const c of cases) {
    const got = normalizeRust(c.code);
    if (got !== c.normalized) problems.push('hash ' + c.name + ': ' + JSON.stringify(got));
    for (const g of [c.sameGroup && 'same:' + c.sameGroup, c.differGroup && 'differ:' + c.differGroup].filter(Boolean)) (groups[g] = groups[g] || []).push(bodyHash(c.code));
  }
  for (const [g, hs] of Object.entries(groups)) {
    const n = new Set(hs).size;
    if (g.startsWith('same:') ? n !== 1 : n !== hs.length) problems.push('hash group ' + g);
  }
  console.log('hash ' + cases.length);
}
for (const p of problems) console.error('FAIL ' + p);
if (check) console.log(problems.length ? 'FAIL (' + problems.length + ')' : 'PASS');
process.exit(problems.length ? 1 : 0);
