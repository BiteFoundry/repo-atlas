// Golden files: what the reference engine (viewer/engine.js) computes for each fixture, written as plain JSON.
// Any other implementation (the Rust engine) must reproduce these files exactly.
// usage: node scripts/golden.mjs            write fixtures/<name>/golden/*.json
//        node scripts/golden.mjs --check    recompute and compare; also checks fixtures/hash and fixtures/validate
import { readFileSync, writeFileSync, mkdirSync, readdirSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';
import { normalizeRust, bodyHash } from './lib/hash.mjs';
import { validateAtlas } from './validate.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const check = process.argv.includes('--check');
const ctx = {}; vm.createContext(ctx);
vm.runInContext(readFileSync(join(root, 'viewer/engine.js'), 'utf8'), ctx);
const ENG = ctx.AtlasEngine;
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
  if (check) { if (!existsSync(path) || readFileSync(path, 'utf8') !== text) problems.push('다름: ' + path.slice(root.length + 1)); }
  else { mkdirSync(dirname(path), { recursive: true }); writeFileSync(path, text); }
};

for (const name of readdirSync(join(root, 'fixtures'))) {
  const dataPath = join(root, 'fixtures', name, 'atlas-data.json');
  if (!existsSync(dataPath)) continue;
  const DATA = JSON.parse(readFileSync(dataPath, 'utf8'));
  const v = validateAtlas(DATA);
  if (v.errors.length) { problems.push(name + ': 데이터 오류 ' + v.errors.map(e => e.code).join(', ')); continue; }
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
  const vc = JSON.parse(readFileSync(join(root, 'fixtures/validate/cases.json'), 'utf8')).cases;
  for (const c of vc) {
    const r = validateAtlas(c.data), got = { errors: r.errors.map(e => e.code), warnings: r.warnings.map(w => w.code) };
    if (JSON.stringify(got) !== JSON.stringify(c.expect)) problems.push('validate ' + c.name + ': ' + JSON.stringify(got));
  }
  console.log('hash ' + cases.length + ', validate ' + vc.length);
}
for (const p of problems) console.error('FAIL ' + p);
if (check) console.log(problems.length ? 'FAIL (' + problems.length + ')' : 'PASS');
process.exit(problems.length ? 1 : 0);
