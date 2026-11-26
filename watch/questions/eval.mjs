// Hit rates of the viewer's search on a question set (watch/questions/*.json).
// usage: node watch/questions/eval.mjs <questions.json> <atlas-data.json> [--engine <engine.js>] [--json <out.json>]
// A question counts as a top-1 (top-5) hit when one of its expected function ids is first (among
// the first five). The engine is viewer/dist/engine.js unless --engine names another build.
import { readFileSync, writeFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';

const root = join(dirname(fileURLToPath(import.meta.url)), '../..');
const args = process.argv.slice(2);
const opt = name => { const i = args.indexOf(name); if (i < 0) return null; const v = args[i + 1]; args.splice(i, 2); return v; };
const enginePath = opt('--engine') || join(root, 'viewer/dist/engine.js');
const jsonOut = opt('--json');
if (args.length !== 2) {
  console.error('usage: node watch/questions/eval.mjs <questions.json> <atlas-data.json> [--engine <engine.js>] [--json <out.json>]');
  process.exit(2);
}
const [qPath, dataPath] = args;
vm.runInThisContext(readFileSync(enginePath, 'utf8'), { filename: enginePath });
const ENG = globalThis.AtlasEngine;
if (typeof ENG.init === 'function') await ENG.init(readFileSync(join(dirname(enginePath), 'atlas.wasm')));
const set = JSON.parse(readFileSync(qPath, 'utf8'));
const A = ENG.load(JSON.parse(readFileSync(dataPath, 'utf8')));
const snap = A.snapshot(A.commits.length - 1);
const rows = [];
for (const { q, expect } of set.questions) {
  const t0 = performance.now();
  const got = ENG.search(snap, q).map(r => r.f.id);
  const ms = performance.now() - t0;
  const missing = expect.filter(id => !snap.F[id]);
  const rank = got.findIndex(id => expect.includes(id));
  rows.push({ q, expect, got, rank: rank < 0 ? null : rank + 1, ms: Math.round(ms * 10) / 10, missing });
}
const n = rows.length, top1 = rows.filter(r => r.rank === 1).length, top5 = rows.filter(r => r.rank && r.rank <= 5).length;
for (const r of rows) console.log((r.rank ? String(r.rank) : '-').padStart(2) + '  ' + r.q + (r.missing.length ? '  (데이터에 없음: ' + r.missing.join(', ') + ')' : ''));
console.log('질문 ' + n + ', 상위 1개 ' + top1 + ' (' + (100 * top1 / n).toFixed(1) + '%), 상위 5개 ' + top5 + ' (' + (100 * top5 / n).toFixed(1) + '%)');
if (jsonOut) writeFileSync(jsonOut, JSON.stringify({ questions: qPath, data: dataPath, engine: enginePath, n, top1, top5, rows }, null, 1) + '\n');
