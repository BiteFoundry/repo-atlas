// Checks an atlas-data file (schema repo-atlas/1) before it goes into the viewer.
// usage: node scripts/validate.mjs <atlas-data.json> [--format text|json]
// Every issue has a stable code (docs/DATA-SCHEMA.md 8장). The Rust validator must report the same codes
// for the same input; fixtures/validate holds one broken file per code.
// Errors make the data unusable. Warnings are worth a look but do not stop pack.mjs.
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { bodyHash } from './lib/hash.mjs';

export const SCHEMA = 'repo-atlas/1';
export const EDGE_KINDS = ['call', 'mw', 'dyn', 'chan', 'spawn', 'net'];
// JS and Rust regex engines agree on this subset only: no lookaround, backreferences or inline flags
const REGEX_UNSUPPORTED = /\(\?[=!<]|\\[1-9]|\\k<|\(\?[a-z]/;
// every field the schema knows, per record kind (docs/DATA-SCHEMA.md 2~7장). Anything else is field_unknown.
export const FIELDS = {
  root: ['schema', 'repo', 'crates', 'base', 'commits', 'tests', 'couplings', 'policy', 'ui'],
  repo: ['name', 'badge', 'example', 'version'], crate: ['id', 'name'], base: ['commit', 'functions', 'edges', 'commands'],
  baseCommit: ['sha', 'title', 'pr', 'mergedAt'],
  function: ['id', 'symbol', 'crate', 'name', 'file', 'line', 'summary', 'keywords', 'code', 'hash', 'hub', 'note'], hub: ['callers'],
  edge: ['from', 'to', 'kind', 'cond', 'via', 'conf'], command: ['id', 'group', 'verb', 'label', 'root', 'desc', 'reg'],
  commit: ['sha', 'title', 'pr', 'mergedAt', 'files', 'delta'], file: ['path', 'add', 'del'], delta: ['functions', 'edges', 'commands'],
  deltaFunctions: ['added', 'modified', 'removed'], deltaEdges: ['added', 'removed'], edgeRef: ['from', 'to'], deltaCommands: ['added', 'removed'],
  test: ['name', 'crate', 'kind', 'entry', 'since'], coupling: ['id', 'label', 'functions', 'note'], policy: ['fullRunPaths', 'fullRunLabel'],
  ui: ['start', 'samples', 'searchPlaceholder', 'catalogNote'], uiStart: ['command', 'function'],
};

export function validateAtlas(d) {
  const errors = [], warnings = [];
  const issue = (list, code, where, id, message) => list.push({ code, where, id: id ?? null, message });
  const err = (code, where, id, message) => issue(errors, code, where, id, message);
  const warn = (code, where, id, message) => issue(warnings, code, where, id, message);
  const isStr = v => typeof v === 'string' && v.length > 0;
  const numericId = v => typeof v === 'string' && /^(0|[1-9][0-9]*)$/.test(v);

  if (d.schema !== SCHEMA) err('schema_mismatch', 'root', null, 'schema가 ' + SCHEMA + '가 아님: ' + d.schema);
  if (!d.repo || !isStr(d.repo.name)) err('repo_name_missing', 'root', null, 'repo.name 없음');
  const crates = new Set();
  for (const c of d.crates || []) {
    if (crates.has(c.id)) err('crate_duplicate', 'root', c.id, 'crate id 중복: ' + c.id);
    crates.add(c.id);
    if (!isStr(c.name)) err('crate_name_missing', 'root', c.id, 'crate 이름 없음: ' + c.id);
  }
  if (!d.base || !d.base.commit || !isStr(d.base.commit.sha)) {
    err('base_commit_missing', 'base', null, 'base.commit.sha 없음');
    return { errors, warnings, stats: {} };
  }

  const checkFn = (f, where) => {
    for (const k of ['id', 'name', 'file', 'crate']) if (!isStr(f[k])) err('fn_field_missing', where, f.id, k + ' 없음 (' + (f.id || '?') + ')');
    if (numericId(f.id)) err('id_numeric', where, f.id, '숫자로만 된 id는 쓸 수 없음 (' + f.id + ')');
    if (!Number.isInteger(f.line)) err('fn_line_not_int', where, f.id, 'line이 정수가 아님 (' + f.id + ')');
    if (isStr(f.crate) && !crates.has(f.crate)) err('fn_crate_unknown', where, f.id, '없는 crate ' + f.crate + ' (' + f.id + ')');
    if (typeof f.code !== 'string') err('fn_code_missing', where, f.id, 'code 없음 (' + f.id + ')');
    else if (f.hash !== bodyHash(f.code)) err('fn_hash_mismatch', where, f.id, 'hash가 code와 맞지 않음 (' + f.id + ')');
    if (!isStr(f.symbol)) warn('fn_symbol_missing', where, f.id, 'symbol 없음 (' + f.id + '). 커밋 사이 diff는 symbol이 안정적이라는 전제로 동작함');
    if (!isStr(f.summary)) warn('fn_summary_missing', where, f.id, 'summary 없음 (' + f.id + ')');
  };
  const checkEdge = (e, F, where) => {
    const id = e.from + '>' + e.to;
    if (!F.has(e.from)) err('edge_from_unknown', where, id, '엣지 출발 함수 없음 ' + e.from + ' → ' + e.to);
    if (!F.has(e.to)) err('edge_to_unknown', where, id, '엣지 도착 함수 없음 ' + e.from + ' → ' + e.to);
    if (!EDGE_KINDS.includes(e.kind)) err('edge_kind_invalid', where, id, '엣지 종류 ' + e.kind + ' (허용: ' + EDGE_KINDS.join(', ') + ')');
    if (e.conf !== undefined && e.conf !== 'inferred') err('edge_conf_invalid', where, id, 'conf는 inferred만 허용 (' + e.from + ' → ' + e.to + ')');
  };
  const checkCmd = (c, F, where) => {
    for (const k of ['id', 'group', 'verb', 'label', 'root']) if (!isStr(c[k])) err('cmd_field_missing', where, c.id, '커맨드 ' + k + ' 없음 (' + (c.id || '?') + ')');
    if (numericId(c.id)) err('id_numeric', where, c.id, '숫자로만 된 id는 쓸 수 없음 (' + c.id + ')');
    if (isStr(c.root) && !F.has(c.root)) err('cmd_root_unknown', where, c.id, '커맨드 ' + c.id + '의 핸들러 ' + c.root + ' 없음');
    if (!isStr(c.reg)) warn('cmd_reg_missing', where, c.id, '커맨드 ' + c.id + '의 등록 위치(reg) 없음');
  };

  const F = new Set(), ever = new Set();
  for (const f of d.base.functions || []) {
    if (F.has(f.id)) err('fn_duplicate', 'base', f.id, '함수 id 중복 ' + f.id);
    F.add(f.id); ever.add(f.id); checkFn(f, 'base');
  }
  let edges = (d.base.edges || []).map(e => (checkEdge(e, F, 'base'), e));
  const cmds = new Map();
  for (const c of d.base.commands || []) {
    if (cmds.has(c.id)) err('cmd_duplicate', 'base', c.id, '커맨드 id 중복 ' + c.id);
    cmds.set(c.id, c); checkCmd(c, F, 'base');
  }
  if (!cmds.size) err('cmd_none', 'base', null, '외부 커맨드가 하나도 없음');

  // replay commits in order, the same way the engine does
  const shas = new Set([d.base.commit.sha]);
  for (const c of d.commits || []) {
    const w = 'commit ' + (c.sha || '?');
    if (!isStr(c.sha) || shas.has(c.sha)) err('commit_sha_invalid', w, c.sha, 'sha 없음 또는 중복');
    shas.add(c.sha);
    if (!isStr(c.title)) warn('commit_title_missing', w, c.sha, 'title 없음');
    for (const f of c.files || []) if (!isStr(f.path) || !Number.isInteger(f.add) || !Number.isInteger(f.del)) err('commit_files_invalid', w, f.path, 'files 항목 형식 (path, add, del)');
    const dl = c.delta || {}, fx = dl.functions || {}, ex = dl.edges || {}, cx = dl.commands || {};
    for (const f of fx.added || []) { if (F.has(f.id)) err('delta_fn_add_exists', w, f.id, '이미 있는 함수를 added로 넣음 ' + f.id); F.add(f.id); ever.add(f.id); checkFn(f, w); }
    for (const f of fx.modified || []) { if (!F.has(f.id)) err('delta_fn_mod_unknown', w, f.id, '없는 함수를 modified로 넣음 ' + f.id); checkFn(f, w); }
    for (const id of fx.removed || []) { if (!F.has(id)) err('delta_fn_del_unknown', w, id, '없는 함수를 removed로 넣음 ' + id); F.delete(id); }
    edges = edges.filter(e => F.has(e.from) && F.has(e.to));
    for (const e of ex.removed || []) {
      const n = edges.length; edges = edges.filter(x => !(x.from === e.from && x.to === e.to));
      if (edges.length === n) err('delta_edge_del_unknown', w, e.from + '>' + e.to, '없는 엣지를 removed로 넣음 ' + e.from + ' → ' + e.to);
    }
    for (const e of ex.added || []) { checkEdge(e, F, w); edges.push(e); }
    for (const id of cx.removed || []) if (!cmds.delete(id)) err('delta_cmd_del_unknown', w, id, '없는 커맨드를 removed로 넣음 ' + id);
    for (const cm of cx.added || []) { if (cmds.has(cm.id)) err('delta_cmd_add_exists', w, cm.id, '이미 있는 커맨드를 added로 넣음 ' + cm.id); cmds.set(cm.id, cm); checkCmd(cm, F, w); }
    for (const cm of cmds.values()) if (isStr(cm.root) && ever.has(cm.root) && !F.has(cm.root)) err('cmd_root_vanished', w, cm.id, '커맨드 ' + cm.id + '의 핸들러 ' + cm.root + '가 사라짐');
  }

  for (const t of d.tests || []) {
    if (!isStr(t.name)) err('test_name_missing', 'tests', null, '테스트 이름 없음');
    if (t.since && !shas.has(t.since)) err('test_since_unknown', 'tests', t.name, '테스트 ' + t.name + ': 없는 커밋 ' + t.since);
    for (const id of t.entry || []) if (!ever.has(id)) err('test_entry_unknown', 'tests', t.name, '테스트 ' + t.name + ': 없는 함수 ' + id);
    if (!(t.entry || []).length) warn('test_entry_empty', 'tests', t.name, '테스트 ' + t.name + ': entry가 비어 있어 선택될 수 없음');
  }
  for (const g of d.couplings || []) for (const id of g.functions || []) if (!ever.has(id)) err('coupling_fn_unknown', 'couplings', g.id, '데이터 결합 ' + g.id + ': 없는 함수 ' + id);
  for (const s of (d.policy && d.policy.fullRunPaths) || []) {
    let ok = typeof s === 'string' && !REGEX_UNSUPPORTED.test(s);
    if (ok) { try { new RegExp(s); } catch (e) { ok = false; } }
    if (!ok) err('policy_regex_invalid', 'policy', String(s), 'policy.fullRunPaths 정규식 오류 또는 허용 범위 밖: ' + s);
  }
  const st = (d.ui && d.ui.start) || {};
  if (st.command && !(d.base.commands || []).some(c => c.id === st.command)) err('ui_start_cmd_unknown', 'ui', st.command, 'ui.start.command가 base에 없음: ' + st.command);
  if (st.function && !(d.base.functions || []).some(f => f.id === st.function)) err('ui_start_fn_unknown', 'ui', st.function, 'ui.start.function이 base에 없음: ' + st.function);

  // unknown fields, walked in a fixed order: root, repo, crates, base, commits, tests, couplings, policy, ui
  const isObj = v => v !== null && typeof v === 'object' && !Array.isArray(v);
  const list = v => Array.isArray(v) ? v : [];
  const known = (o, kind, path, where) => {
    if (!isObj(o)) return;
    for (const k of Object.keys(o)) if (!FIELDS[kind].includes(k)) { const p = path ? path + '.' + k : k; err('field_unknown', where, p, '모르는 필드 ' + p); }
  };
  const knownFn = (f, path, where) => { known(f, 'function', path, where); if (isObj(f)) known(f.hub, 'hub', path + '.hub', where); };
  known(d, 'root', '', 'root');
  known(d.repo, 'repo', 'repo', 'root');
  list(d.crates).forEach((c, i) => known(c, 'crate', 'crates[' + i + ']', 'root'));
  known(d.base, 'base', 'base', 'base');
  known(d.base.commit, 'baseCommit', 'base.commit', 'base');
  list(d.base.functions).forEach((f, i) => knownFn(f, 'base.functions[' + i + ']', 'base'));
  list(d.base.edges).forEach((e, i) => known(e, 'edge', 'base.edges[' + i + ']', 'base'));
  list(d.base.commands).forEach((c, i) => known(c, 'command', 'base.commands[' + i + ']', 'base'));
  list(d.commits).forEach((c, i) => {
    const p = 'commits[' + i + ']', w = 'commit ' + ((isObj(c) && c.sha) || '?');
    known(c, 'commit', p, w);
    if (!isObj(c)) return;
    list(c.files).forEach((f, j) => known(f, 'file', p + '.files[' + j + ']', w));
    const dl = c.delta;
    known(dl, 'delta', p + '.delta', w);
    if (!isObj(dl)) return;
    known(dl.functions, 'deltaFunctions', p + '.delta.functions', w);
    if (isObj(dl.functions)) for (const k of ['added', 'modified']) list(dl.functions[k]).forEach((f, j) => knownFn(f, p + '.delta.functions.' + k + '[' + j + ']', w));
    known(dl.edges, 'deltaEdges', p + '.delta.edges', w);
    if (isObj(dl.edges)) {
      list(dl.edges.added).forEach((e, j) => known(e, 'edge', p + '.delta.edges.added[' + j + ']', w));
      list(dl.edges.removed).forEach((e, j) => known(e, 'edgeRef', p + '.delta.edges.removed[' + j + ']', w));
    }
    known(dl.commands, 'deltaCommands', p + '.delta.commands', w);
    if (isObj(dl.commands)) list(dl.commands.added).forEach((cm, j) => known(cm, 'command', p + '.delta.commands.added[' + j + ']', w));
  });
  list(d.tests).forEach((t, i) => known(t, 'test', 'tests[' + i + ']', 'tests'));
  list(d.couplings).forEach((g, i) => known(g, 'coupling', 'couplings[' + i + ']', 'couplings'));
  known(d.policy, 'policy', 'policy', 'policy');
  known(d.ui, 'ui', 'ui', 'ui');
  if (isObj(d.ui)) known(d.ui.start, 'uiStart', 'ui.start', 'ui');

  // functions that no command reaches in the base snapshot
  const adj = {}; for (const e of d.base.edges || []) (adj[e.from] = adj[e.from] || []).push(e.to);
  const seen = new Set(), q = (d.base.commands || []).map(c => c.root);
  while (q.length) { const u = q.pop(); if (seen.has(u)) continue; seen.add(u); for (const v of adj[u] || []) q.push(v); }
  const orphan = (d.base.functions || []).filter(f => !seen.has(f.id)).map(f => f.id);
  if (orphan.length) warn('fn_unreachable', 'base', null, '어느 커맨드에서도 닿지 않는 함수 ' + orphan.length + '개 (' + orphan.slice(0, 8).join(', ') + (orphan.length > 8 ? ', …' : '') + ')');

  const stats = { functions: (d.base.functions || []).length, edges: (d.base.edges || []).length, commands: (d.base.commands || []).length,
    commits: (d.commits || []).length, tests: (d.tests || []).length, couplings: (d.couplings || []).length };
  return { errors, warnings, stats };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = process.argv.slice(2), fi = args.indexOf('--format'), format = fi >= 0 ? args.splice(fi, 2)[1] : 'text';
  const p = args[0];
  if (!p || !['text', 'json'].includes(format)) { console.error('usage: node scripts/validate.mjs <atlas-data.json> [--format text|json]'); process.exit(2); }
  let data;
  try { data = JSON.parse(readFileSync(p, 'utf8')); } catch (e) { console.error('읽기 실패: ' + e.message); process.exit(2); }
  const r = validateAtlas(data);
  if (format === 'json') console.log(JSON.stringify(r, null, 1));
  else {
    console.log(Object.entries(r.stats).map(([k, v]) => k + ' ' + v).join(', '));
    for (const w of r.warnings) console.log('WARN  ' + w.code + '  ' + w.message);
    for (const e of r.errors) console.log('ERROR ' + e.code + '  ' + e.message);
    console.log(r.errors.length ? 'FAIL (오류 ' + r.errors.length + ', 경고 ' + r.warnings.length + ')' : 'PASS (경고 ' + r.warnings.length + ')');
  }
  process.exit(r.errors.length ? 1 : 0);
}
