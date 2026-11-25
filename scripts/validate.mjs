// Checks an atlas-data file (schema repo-atlas/1) before it goes into the viewer.
// usage: node scripts/validate.mjs <atlas-data.json>
// Errors make the data unusable (a broken reference, a wrong hash). Warnings are worth a look but do not stop pack.mjs.
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { bodyHash } from './lib/hash.mjs';

export const SCHEMA = 'repo-atlas/1';
export const EDGE_KINDS = ['call', 'mw', 'dyn', 'chan', 'spawn', 'net'];

export function validateAtlas(d) {
  const errors = [], warnings = [];
  const err = m => errors.push(m), warn = m => warnings.push(m);
  const isStr = v => typeof v === 'string' && v.length > 0;
  if (d.schema !== SCHEMA) err('schema가 ' + SCHEMA + '가 아님: ' + d.schema);
  if (!d.repo || !isStr(d.repo.name)) err('repo.name 없음');
  const crates = new Set();
  for (const c of d.crates || []) { if (crates.has(c.id)) err('crate id 중복: ' + c.id); crates.add(c.id); if (!isStr(c.name)) err('crate 이름 없음: ' + c.id); }
  if (!d.base || !d.base.commit || !isStr(d.base.commit.sha)) { err('base.commit.sha 없음'); return { errors, warnings, stats: {} }; }

  const checkFn = (f, where) => {
    for (const k of ['id', 'name', 'file', 'crate']) if (!isStr(f[k])) err(where + ': ' + k + ' 없음 (' + (f.id || '?') + ')');
    if (!Number.isInteger(f.line)) err(where + ': line이 정수가 아님 (' + f.id + ')');
    if (f.crate && !crates.has(f.crate)) err(where + ': 없는 crate ' + f.crate + ' (' + f.id + ')');
    if (typeof f.code !== 'string') err(where + ': code 없음 (' + f.id + ')');
    else if (f.hash !== bodyHash(f.code)) err(where + ': hash가 code와 맞지 않음 (' + f.id + ')');
    if (!isStr(f.symbol)) warn(where + ': symbol 없음 (' + f.id + '). 커밋 사이 diff는 symbol이 안정적이라는 전제로 동작함');
    if (!isStr(f.summary)) warn(where + ': summary 없음 (' + f.id + ')');
  };
  const checkEdge = (e, F, where) => {
    if (!F.has(e.from)) err(where + ': 엣지 출발 함수 없음 ' + e.from + ' → ' + e.to);
    if (!F.has(e.to)) err(where + ': 엣지 도착 함수 없음 ' + e.from + ' → ' + e.to);
    if (!EDGE_KINDS.includes(e.kind)) err(where + ': 엣지 종류 ' + e.kind + ' (허용: ' + EDGE_KINDS.join(', ') + ')');
    if (e.conf && e.conf !== 'inferred') err(where + ': conf는 inferred만 허용 (' + e.from + ' → ' + e.to + ')');
  };
  const checkCmd = (c, F, where) => {
    for (const k of ['id', 'group', 'verb', 'label', 'root']) if (!isStr(c[k])) err(where + ': 커맨드 ' + k + ' 없음 (' + (c.id || '?') + ')');
    if (c.root && !F.has(c.root)) err(where + ': 커맨드 ' + c.id + '의 핸들러 ' + c.root + ' 없음');
    if (!isStr(c.reg)) warn(where + ': 커맨드 ' + c.id + '의 등록 위치(reg) 없음');
  };

  const F = new Set(), ever = new Set();
  for (const f of d.base.functions || []) { if (F.has(f.id)) err('base: 함수 id 중복 ' + f.id); F.add(f.id); ever.add(f.id); checkFn(f, 'base'); }
  let edges = (d.base.edges || []).map(e => (checkEdge(e, F, 'base'), e));
  const cmds = new Map();
  for (const c of d.base.commands || []) { if (cmds.has(c.id)) err('base: 커맨드 id 중복 ' + c.id); cmds.set(c.id, c); checkCmd(c, F, 'base'); }
  if (!cmds.size) err('base: 외부 커맨드가 하나도 없음');

  // replay commits in order, the same way the viewer does
  const shas = new Set([d.base.commit.sha]);
  for (const c of d.commits || []) {
    const w = 'commit ' + c.sha;
    if (!isStr(c.sha) || shas.has(c.sha)) err(w + ': sha 없음 또는 중복');
    shas.add(c.sha);
    if (!isStr(c.title)) warn(w + ': title 없음');
    for (const f of c.files || []) if (!isStr(f.path) || !Number.isInteger(f.add) || !Number.isInteger(f.del)) err(w + ': files 항목 형식 (path, add, del)');
    const dl = c.delta || {}, fx = dl.functions || {}, ex = dl.edges || {}, cx = dl.commands || {};
    for (const f of fx.added || []) { if (F.has(f.id)) err(w + ': 이미 있는 함수를 added로 넣음 ' + f.id); F.add(f.id); ever.add(f.id); checkFn(f, w); }
    for (const f of fx.modified || []) { if (!F.has(f.id)) err(w + ': 없는 함수를 modified로 넣음 ' + f.id); checkFn(f, w); }
    for (const id of fx.removed || []) { if (!F.has(id)) err(w + ': 없는 함수를 removed로 넣음 ' + id); F.delete(id); }
    edges = edges.filter(e => F.has(e.from) && F.has(e.to));
    for (const e of ex.removed || []) { const n = edges.length; edges = edges.filter(x => !(x.from === e.from && x.to === e.to)); if (edges.length === n) err(w + ': 없는 엣지를 removed로 넣음 ' + e.from + ' → ' + e.to); }
    for (const e of ex.added || []) { checkEdge(e, F, w); edges.push(e); }
    for (const id of cx.removed || []) { if (!cmds.delete(id)) err(w + ': 없는 커맨드를 removed로 넣음 ' + id); }
    for (const cm of cx.added || []) { if (cmds.has(cm.id)) err(w + ': 이미 있는 커맨드를 added로 넣음 ' + cm.id); cmds.set(cm.id, cm); checkCmd(cm, F, w); }
    for (const cm of cmds.values()) if (!F.has(cm.root)) err(w + ': 커맨드 ' + cm.id + '의 핸들러 ' + cm.root + '가 사라짐');
  }

  for (const t of d.tests || []) {
    if (!isStr(t.name)) err('테스트 이름 없음');
    if (t.since && !shas.has(t.since)) err('테스트 ' + t.name + ': 없는 커밋 ' + t.since);
    for (const id of t.entry || []) if (!ever.has(id)) err('테스트 ' + t.name + ': 없는 함수 ' + id);
    if (!(t.entry || []).length) warn('테스트 ' + t.name + ': entry가 비어 있어 선택될 수 없음');
  }
  for (const g of d.couplings || []) for (const id of g.functions || []) if (!ever.has(id)) err('데이터 결합 ' + g.id + ': 없는 함수 ' + id);
  for (const s of (d.policy && d.policy.fullRunPaths) || []) { try { new RegExp(s); } catch (e) { err('policy.fullRunPaths 정규식 오류: ' + s); } }
  const st = (d.ui && d.ui.start) || {};
  if (st.command && !(d.base.commands || []).some(c => c.id === st.command)) err('ui.start.command가 base에 없음: ' + st.command);
  if (st.function && !(d.base.functions || []).some(f => f.id === st.function)) err('ui.start.function이 base에 없음: ' + st.function);

  // functions that no command reaches in the base snapshot
  const adj = {}; for (const e of d.base.edges || []) (adj[e.from] = adj[e.from] || []).push(e.to);
  const seen = new Set(), q = (d.base.commands || []).map(c => c.root);
  while (q.length) { const u = q.pop(); if (seen.has(u)) continue; seen.add(u); for (const v of adj[u] || []) q.push(v); }
  const orphan = (d.base.functions || []).filter(f => !seen.has(f.id)).map(f => f.id);
  if (orphan.length) warn('base: 어느 커맨드에서도 닿지 않는 함수 ' + orphan.length + '개 (' + orphan.slice(0, 8).join(', ') + (orphan.length > 8 ? ', …' : '') + ')');

  const stats = { functions: (d.base.functions || []).length, edges: (d.base.edges || []).length, commands: (d.base.commands || []).length,
    commits: (d.commits || []).length, tests: (d.tests || []).length, couplings: (d.couplings || []).length };
  return { errors, warnings, stats };
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const p = process.argv[2];
  if (!p) { console.error('usage: node scripts/validate.mjs <atlas-data.json>'); process.exit(2); }
  const { errors, warnings, stats } = validateAtlas(JSON.parse(readFileSync(p, 'utf8')));
  console.log(Object.entries(stats).map(([k, v]) => k + ' ' + v).join(', '));
  for (const w of warnings) console.log('WARN  ' + w);
  for (const e of errors) console.log('ERROR ' + e);
  console.log(errors.length ? 'FAIL (오류 ' + errors.length + ', 경고 ' + warnings.length + ')' : 'PASS (경고 ' + warnings.length + ')');
  process.exit(errors.length ? 1 : 0);
}
