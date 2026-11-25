// One-off migration used once: turned the data hard-coded in legacy/index-inline-data.html into data/strata.atlas.json.
// Input was a dump of the old page's globals (BASE, COMMITS, TESTS, COUPLINGS, SAMPLES, CR, CRI) taken in a headless browser.
// Kept for provenance only; real data comes from the extraction pipeline.

import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { bodyHash } from '../scripts/lib/hash.mjs';
const [, , dumpPath, uiPath, outPath] = process.argv;
const O = JSON.parse(readFileSync(dumpPath, 'utf8')), U = JSON.parse(readFileSync(uiPath, 'utf8'));
const VERSION = '0.9.0';
function symbolOf(f) {
  const crate = O.CR[f.cr];
  let mod = f.file.replace(/^.*?\/src\//, '').replace(/\.rs$/, '').replace(/(^|\/)(mod|lib|main)$/, '');
  const segs = f.name.replace(/^<dyn (\w+)>/, '$1').split('::');
  const last = segs.pop();
  const typ = segs.length && /^[A-Z]/.test(segs[segs.length - 1]) ? segs[segs.length - 1] : null;
  return 'rust-analyzer cargo ' + crate + ' ' + VERSION + ' ' + (mod ? mod + '/' : '') + (typ ? typ + '#' : '') + last + '().';
}
function fnRec(f) {
  const r = { id: f.id, symbol: symbolOf(f), crate: f.cr, name: f.name, file: f.file, line: f.line, summary: f.sum, keywords: f.kw, code: f.code, hash: bodyHash(f.code) };
  if (f.hub) { const m = String(f.hub).match(/(\d+)/); r.hub = { callers: m ? +m[1] : 0 }; }
  if (f.note) r.note = f.note;
  return r;
}
const edgeRec = (from, e) => { const r = { from, to: e.to, kind: e.k }; if (e.cond) r.cond = e.cond; if (e.via) r.via = e.via; return r; };
const cmdRec = c => ({ id: c.id, group: c.g, verb: c.verb, label: c.label, root: c.root, desc: c.desc, reg: c.reg });
const trim = c => c.replace(/^\n/, '').replace(/\s+$/, '');
// replay history to turn partial modifications into full records
const snap = { F: structuredClone(O.BASE.F) };
const commits = O.COMMITS.slice(1).map(c => {
  const ch = c.ch || {}, d = { functions: { added: [], modified: [], removed: [] }, edges: { added: [], removed: [] }, commands: { added: [], removed: [] } };
  for (const f of ch.fnAdd || []) { const full = Object.assign({}, f, { code: trim(f.code) }); snap.F[f.id] = full; d.functions.added.push(fnRec(full)); }
  for (const [id, m] of Object.entries(ch.fnMod || {})) { const full = Object.assign({}, snap.F[id], m, m.code ? { code: trim(m.code) } : {}); snap.F[id] = full; d.functions.modified.push(fnRec(full)); }
  for (const id of ch.fnDel || []) { delete snap.F[id]; d.functions.removed.push(id); }
  for (const [a, b, k, cond, via] of ch.edgeAdd || []) d.edges.added.push(edgeRec(a, { to: b, k: k || 'call', cond, via }));
  for (const [a, b] of ch.edgeDel || []) d.edges.removed.push({ from: a, to: b });
  for (const cm of ch.cmdAdd || []) d.commands.added.push(cmdRec(cm));
  return { sha: c.sha, title: c.title, pr: c.pr, mergedAt: c.when, files: (c.files || []).map(([path, add, del]) => ({ path, add, del })), delta: d };
});
const b0 = O.COMMITS[0];
const data = {
  schema: 'repo-atlas/1',
  repo: { name: U.repo, example: true, badge: U.pill, version: VERSION },
  crates: Object.entries(O.CR).sort((a, b) => O.CRI[a[0]] - O.CRI[b[0]]).map(([id, name]) => ({ id, name })),
  base: {
    commit: { sha: b0.sha, title: b0.title, mergedAt: b0.when },
    functions: Object.values(O.BASE.F).map(fnRec),
    edges: Object.entries(O.BASE.E).flatMap(([from, es]) => es.map(e => edgeRec(from, e))),
    commands: O.BASE.CMDS.map(cmdRec),
  },
  commits,
  tests: O.TESTS.map(t => { const r = { name: t.name, crate: t.cr, kind: t.kind, entry: t.entry }; if (t.since) r.since = O.COMMITS[t.since].sha; return r; }),
  couplings: O.COUPLINGS.map(g => ({ id: g.id, label: g.label, functions: g.fns, note: g.note })),
  policy: { fullRunLabel: 'Cargo.lock, Cargo.toml, build.rs, .proto, migrations', fullRunPaths: ['(^|/)(Cargo\\.lock|Cargo\\.toml|build\\.rs)$', '\\.proto$', '(^|/)migrations/'] },
  ui: { start: { command: 'put', function: 'wal_append' }, samples: O.SAMPLES, searchPlaceholder: U.placeholder, catalogNote: U.scale },
};
writeFileSync(outPath, JSON.stringify(data, null, 1) + '\n');
console.log('functions', data.base.functions.length, 'edges', data.base.edges.length, 'commands', data.base.commands.length, 'commits', commits.length, 'tests', data.tests.length);
